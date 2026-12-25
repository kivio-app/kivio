//! End-to-end deterministic Coding Agent vNext evaluation benchmark suite.
//!
//! Exercises the upgraded SDK coding loop across three core coding failure modes:
//! 1. Unread-edit safety rejection -> lazy subdirectory `AGENTS.md` discovery on `read_file`
//!    -> 4-stage indentation-flexible `edit_file` patching with automatic indentation shift.
//! 2. Doom-loop circuit breaker on repeated identical failing `edit_file` calls -> hard
//!    `RunLimit::DoomLoop` termination on 4th blind repeat.
//! 3. Cache-aware proportional batch tool-output pruning (`SessionEntryKind::ToolPrune`).

#![cfg(feature = "coding")]

use std::{
    collections::VecDeque,
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
};

use kivio_agent_sdk::{
    agent::{
        content::AgentToolCall,
        control::{AgentRunControl, AgentRunHandle, InputAdmission, StopAdmission},
        error::RunLimit,
        events::{AgentEvent, AgentEventSink, AgentRunIdentity, EventDelivery, InputKind},
        execute::{PreparedToolCall, ToolFuture, ToolPreparation, ToolProgress},
        history::RuntimeMessage,
        provider_runtime::{ModelCall, ModelOutputSink, ModelRuntime, ProviderFuture},
        run_agent_loop,
        session::{
            ContextPreparation, ContextReason, ContextSnapshot, ContextUpdate, NoSessionPolicy,
            PolicyFuture, PolicyProgress, SessionPolicy,
        },
        types::{AgentRunConfig, RunLimits},
        AgentFailure, AgentHost, AgentRunError, InjectionSources, SessionEntryKind, SessionHistory,
        SteeringMessage, ToolExecutionContext, ToolExecutor, ToolExecutorFuture, ToolInvocation,
    },
    coding::files::{edit_file, read_file, FileReadTracker, FileWorkspace},
    context::plan_batch_tool_prune,
    model::{
        GenerateOptions, GenerateOutput, ModelCapabilities, ModelError, ModelRole, ModelTool,
        PendingToolCall,
    },
    tools::{ToolDefinition, ToolOutput},
};
use serde_json::{json, Value};

#[derive(Clone)]
struct EvalWorkspace {
    root: PathBuf,
    tracker: Arc<FileReadTracker>,
}

impl FileWorkspace for EvalWorkspace {
    fn resolve_read(&self, path: &str) -> Result<PathBuf, String> {
        let candidate = Path::new(path);
        let joined = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            self.root.join(candidate)
        };
        let resolved = joined.canonicalize().map_err(|e| e.to_string())?;
        if !resolved.starts_with(&self.root) {
            return Err("Outside approved project".into());
        }
        Ok(resolved)
    }

    fn resolve_write(&self, path: &str) -> Result<PathBuf, String> {
        self.resolve_read(path)
    }

    fn display_path(&self, path: &Path) -> String {
        path.strip_prefix(&self.root)
            .unwrap_or(path)
            .display()
            .to_string()
    }

    fn excluded(&self, path: &Path) -> bool {
        !path.starts_with(&self.root)
    }

    fn record_read_content(&self, resolved: &Path, content: Option<&str>) {
        if let Some(text) = content {
            self.tracker.record_content(resolved, text);
        } else {
            self.tracker.record_disk_file(resolved);
        }
    }

    fn record_written_content(&self, resolved: &Path, content: &str) {
        self.tracker.record_content(resolved, content);
    }

    fn verify_existing_write(
        &self,
        resolved: &Path,
        current_disk_content: Option<&str>,
        display_path: &str,
    ) -> Result<(), String> {
        self.tracker
            .verify_existing_write(resolved, current_disk_content, display_path)
    }

    fn take_subdirectory_instructions(&self, resolved_file: &Path) -> Option<String> {
        self.tracker.take_subdirectory_instructions(resolved_file)
    }
}

struct EvalExecutor {
    workspace: EvalWorkspace,
}

impl ToolExecutor for EvalExecutor {
    fn before_tool_call<'a>(
        &'a self,
        _progress: &'a ToolProgress,
        _ctx: &'a ToolExecutionContext,
        _tool: &'a ToolDefinition,
        call: PendingToolCall,
        record: AgentToolCall,
    ) -> ToolFuture<'a, Result<ToolPreparation, String>> {
        Box::pin(async move {
            Ok(ToolPreparation::Ready(PreparedToolCall {
                record,
                arguments: call.arguments,
                timeout_ms: None,
                timeout_message: String::new(),
                output_limit: None,
                drain_on_cancel: false,
                feedback: Vec::new(),
            }))
        })
    }

    fn call(self: Arc<Self>, invocation: ToolInvocation) -> ToolExecutorFuture<'static> {
        Box::pin(async move {
            let text = match invocation.tool.model.name.as_str() {
                "read_file" => read_file(&self.workspace, &invocation.arguments)?.model_content(),
                "edit_file" => edit_file(&self.workspace, &invocation.arguments)?.model_content(),
                other => return Err(format!("unknown tool {other}")),
            };
            Ok(ToolOutput::text(text))
        })
    }
}

#[derive(Default)]
struct EvalControl;
impl AgentRunControl for EvalControl {
    fn active(&self) -> bool {
        true
    }
    fn stop(&self) -> StopAdmission {
        StopAdmission::Inactive
    }
    fn submit(&self, _: InputKind, _: SteeringMessage) -> InputAdmission {
        InputAdmission::Unsupported
    }
    fn take(&self, _: InputKind) -> Vec<SteeringMessage> {
        Vec::new()
    }
    fn wait_inactive(&self) -> kivio_agent_sdk::agent::AgentHostFuture<'_, ()> {
        Box::pin(std::future::pending())
    }
}

struct EvalHost;
impl AgentHost for EvalHost {}

struct EvalSink;
impl AgentEventSink for EvalSink {
    fn on_event(&self, _: &AgentEvent<'_>) -> EventDelivery {
        EventDelivery::Accepted
    }
}

struct ScriptedModel {
    steps: Mutex<VecDeque<Box<dyn Fn(&ModelCall) -> GenerateOutput + Send>>>,
    calls: AtomicUsize,
}

impl ScriptedModel {
    fn new(steps: Vec<Box<dyn Fn(&ModelCall) -> GenerateOutput + Send>>) -> Self {
        Self {
            steps: Mutex::new(steps.into()),
            calls: AtomicUsize::new(0),
        }
    }
}

impl ModelRuntime for ScriptedModel {
    fn generate<'a>(
        &'a self,
        call: ModelCall,
        sink: &'a mut dyn ModelOutputSink,
    ) -> ProviderFuture<'a, Result<GenerateOutput, ModelError>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            sink.request_started(&call);
            let step = self
                .steps
                .lock()
                .unwrap()
                .pop_front()
                .expect("scripted model ran out of steps");
            Ok(step(&call))
        })
    }
}

fn tool_call_output(id: &str, name: &str, args: Value) -> GenerateOutput {
    let raw = args.to_string();
    let mut out = GenerateOutput::text(String::new(), None);
    out.tool_calls.push(PendingToolCall {
        id: id.to_string(),
        function_name: name.to_string(),
        arguments: args,
        arguments_raw: raw,
        arguments_parse_error: None,
        signature: None,
    });
    out
}

fn build_eval_executor(root: &Path) -> (Arc<EvalExecutor>, Vec<ToolDefinition>) {
    let canon = root.canonicalize().unwrap();
    let tracker = FileReadTracker::new(Some(canon.clone()));
    let workspace = EvalWorkspace {
        root: canon,
        tracker,
    };
    let mut read_def = ToolDefinition::new(ModelTool {
        name: "read_file".into(),
        description: "Read a file".into(),
        input_schema: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
    });
    read_def.parallel_safe = true;
    let edit_def = ToolDefinition::new(ModelTool {
        name: "edit_file".into(),
        description: "Edit a file".into(),
        input_schema: json!({"type": "object", "properties": {"path": {"type": "string"}, "old_string": {"type": "string"}, "new_string": {"type": "string"}}}),
    });
    (
        Arc::new(EvalExecutor { workspace }),
        vec![read_def, edit_def],
    )
}

#[tokio::test]
async fn eval_scenario_1_read_before_edit_subdir_instructions_and_indentation_shift() {
    let temp = tempfile::tempdir().unwrap();
    let sub_dir = temp.path().join("crates").join("engine");
    std::fs::create_dir_all(&sub_dir).unwrap();
    std::fs::write(
        sub_dir.join("AGENTS.md"),
        "Always preserve 4-space Rust block indentation in engine.",
    )
    .unwrap();
    let target = sub_dir.join("lib.rs");
    std::fs::write(
        &target,
        "pub mod calc {\n    pub fn compute(x: i32) -> i32 {\n        let base = x + 1;\n        base * 2\n    }\n}\n",
    )
    .unwrap();

    let (executor, tools) = build_eval_executor(temp.path());
    let rel_target = "crates/engine/lib.rs".to_string();
    let t1 = rel_target.clone();
    let t2 = rel_target.clone();
    let t3 = rel_target.clone();

    let model = ScriptedModel::new(vec![
        // Step 1: Model tries to edit without reading first -> blocked by FileReadTracker!
        Box::new(move |_| {
            tool_call_output(
                "c1",
                "edit_file",
                json!({
                    "path": t1,
                    "edits": [{
                        "old_string": "let base = x + 1;\nbase * 2",
                        "new_string": "let base = x + 10;\nbase * 3"
                    }]
                }),
            )
        }),
        // Step 2: Model sees safety guard error and reads the file -> also discovers crates/engine/AGENTS.md!
        Box::new(move |call| {
            let last_tool_text = call.history.last().unwrap().text_content();
            assert!(
                last_tool_text.contains("has not been read in this session"),
                "expected read-before-edit guard, got: {last_tool_text}"
            );
            tool_call_output("c2", "read_file", json!({ "path": t2 }))
        }),
        // Step 3: Model sends unindented `old_string` / `new_string` -> Stage 3 IndentationFlexible shifts by +8 spaces!
        Box::new(move |call| {
            let read_output = call.history.last().unwrap().text_content();
            assert!(
                read_output.contains("<subdirectory_instructions>"),
                "expected lazy subdirectory AGENTS.md injection, got: {read_output}"
            );
            assert!(read_output.contains("preserve 4-space Rust block indentation"));
            tool_call_output(
                "c3",
                "edit_file",
                json!({
                    "path": t3,
                    "edits": [{
                        "old_string": "let base = x + 1;\nbase * 2",
                        "new_string": "let base = x + 10;\nif base > 0 {\n    base * 3\n} else {\n    0\n}"
                    }]
                }),
            )
        }),
        // Step 4: Final answer
        Box::new(|call| {
            let edit_output = call.history.last().unwrap().text_content();
            assert!(
                edit_output.contains("Updated"),
                "edit failed: {edit_output}"
            );
            GenerateOutput::text("Updated compute() cleanly.".into(), None)
        }),
    ]);

    let history = SessionHistory::from(vec![
        RuntimeMessage::system("You are a coding assistant."),
        RuntimeMessage::text(ModelRole::User, "Update compute in crates/engine/lib.rs"),
    ]);
    let cfg = AgentRunConfig {
        provider_runtime: &model,
        conversation_id: "eval-1".into(),
        run_id: "run-1".into(),
        message_id: "msg-1".into(),
        generation: 1,
        provider_id: "eval".into(),
        provider_label: "Eval".into(),
        api_format: "chat_completions".into(),
        model: "eval-model".into(),
        history,
        tools,
        blocked_tool_calls: Vec::new(),
        options: GenerateOptions::default(),
        capabilities: ModelCapabilities::default(),
        initial_cache_usage: None,
        report_context: false,
        limits: RunLimits {
            max_model_steps: NonZeroU32::new(20),
            timeout: None,
        },
    };
    let control = Arc::new(EvalControl);
    let handle = AgentRunHandle::new(
        AgentRunIdentity {
            conversation_id: "eval-1",
            run_id: "run-1",
            message_id: "msg-1",
            generation: 1,
        },
        control,
    );
    let res = run_agent_loop(
        cfg,
        &EvalHost,
        executor,
        &mut NoSessionPolicy,
        &mut InjectionSources::new(),
        &EvalSink,
        handle,
    )
    .await
    .expect("eval scenario 1 succeeded");

    assert_eq!(res.content, "Updated compute() cleanly.");
    let final_disk = std::fs::read_to_string(&target).unwrap();
    assert_eq!(
        final_disk,
        "pub mod calc {\n    pub fn compute(x: i32) -> i32 {\n        let base = x + 10;\n        if base > 0 {\n            base * 3\n        } else {\n            0\n        }\n    }\n}\n"
    );
}

#[tokio::test]
async fn eval_scenario_2_doom_loop_circuit_breaker_halts_fourth_blind_repeat() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("app.rs");
    std::fs::write(&target, "fn main() {}\n").unwrap();
    let (executor, tools) = build_eval_executor(temp.path());

    // Model reads file once, then repeats the exact same failing edit 4 times in a row.
    let mut steps: Vec<Box<dyn Fn(&ModelCall) -> GenerateOutput + Send>> = Vec::new();
    steps.push(Box::new(|_| {
        tool_call_output("r0", "read_file", json!({ "path": "app.rs" }))
    }));
    for idx in 1..=4 {
        let id = format!("bad_{idx}");
        steps.push(Box::new(move |call| {
            if idx == 4 {
                let prev = call.history.last().unwrap().text_content();
                assert!(
                    prev.contains("CIRCUIT BREAKER"),
                    "3rd identical failure must return circuit breaker warning, got: {prev}"
                );
            }
            tool_call_output(
                &id,
                "edit_file",
                json!({
                    "path": "app.rs",
                    "old_string": "fn nonexistent_symbol() {}",
                    "new_string": "fn replaced() {}"
                }),
            )
        }));
    }

    let model = ScriptedModel::new(steps);
    let history = SessionHistory::from(vec![
        RuntimeMessage::system("system"),
        RuntimeMessage::text(ModelRole::User, "edit app.rs"),
    ]);
    let cfg = AgentRunConfig {
        provider_runtime: &model,
        conversation_id: "eval-2".into(),
        run_id: "run-2".into(),
        message_id: "msg-2".into(),
        generation: 1,
        provider_id: "eval".into(),
        provider_label: "Eval".into(),
        api_format: "chat_completions".into(),
        model: "eval-model".into(),
        history,
        tools,
        blocked_tool_calls: Vec::new(),
        options: GenerateOptions::default(),
        capabilities: ModelCapabilities::default(),
        initial_cache_usage: None,
        report_context: false,
        limits: RunLimits {
            max_model_steps: NonZeroU32::new(20),
            timeout: None,
        },
    };
    let control = Arc::new(EvalControl);
    let handle = AgentRunHandle::new(
        AgentRunIdentity {
            conversation_id: "eval-2",
            run_id: "run-2",
            message_id: "msg-2",
            generation: 1,
        },
        control,
    );
    let err = run_agent_loop(
        cfg,
        &EvalHost,
        executor,
        &mut NoSessionPolicy,
        &mut InjectionSources::new(),
        &EvalSink,
        handle,
    )
    .await
    .expect_err("4th identical failing repeat must terminate with DoomLoop");

    match err {
        AgentRunError::Failed { cause, .. } => {
            assert_eq!(
                cause,
                AgentFailure::LimitExceeded {
                    limit: RunLimit::DoomLoop
                }
            );
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

struct PruneTestPolicy {
    window: usize,
    simulated_tokens: usize,
}

impl SessionPolicy for PruneTestPolicy {
    fn prepare_context<'a>(
        &'a mut self,
        reason: ContextReason,
        run: ContextSnapshot<'a>,
        _control: AgentRunHandle,
        _progress: &'a dyn PolicyProgress,
    ) -> PolicyFuture<'a, Result<ContextPreparation, String>> {
        Box::pin(async move {
            let mut prep = ContextPreparation::default();
            if matches!(reason, ContextReason::BeforeRequest) {
                if let Some(pruned) =
                    plan_batch_tool_prune(run.history, self.window, self.simulated_tokens)
                {
                    prep.update = Some(ContextUpdate::ToolPruned(pruned));
                }
            }
            Ok(prep)
        })
    }
}

#[tokio::test]
async fn eval_scenario_3_cache_aware_tool_prune_commits_frozen_entry_once() {
    let temp = tempfile::tempdir().unwrap();
    let big_a1 = temp.path().join("big_a1.rs");
    let big_a2 = temp.path().join("big_a2.rs");
    let big_a3 = temp.path().join("big_a3.rs");
    let recent_b1 = temp.path().join("recent_b1.rs");
    let recent_b2 = temp.path().join("recent_b2.rs");
    let recent_b3 = temp.path().join("recent_b3.rs");
    let chunk = "pub const OLD_DATA_ENTRY_VALUE: usize = 100_000;\n".repeat(1_200);
    let tail_chunk = "pub const RECENT_TAIL_ENTRY_VALUE: usize = 200_000;\n".repeat(1_900);
    std::fs::write(&big_a1, &chunk).unwrap();
    std::fs::write(&big_a2, &chunk).unwrap();
    std::fs::write(&big_a3, &chunk).unwrap();
    std::fs::write(&recent_b1, &tail_chunk).unwrap();
    std::fs::write(&recent_b2, &tail_chunk).unwrap();
    std::fs::write(&recent_b3, &tail_chunk).unwrap();

    let (executor, tools) = build_eval_executor(temp.path());

    let model = ScriptedModel::new(vec![
        Box::new(|_| tool_call_output("read_old_1", "read_file", json!({ "path": "big_a1.rs" }))),
        Box::new(|_| tool_call_output("read_old_2", "read_file", json!({ "path": "big_a2.rs" }))),
        Box::new(|_| tool_call_output("read_old_3", "read_file", json!({ "path": "big_a3.rs" }))),
        Box::new(|_| {
            tool_call_output(
                "read_recent_1",
                "read_file",
                json!({ "path": "recent_b1.rs" }),
            )
        }),
        Box::new(|_| {
            tool_call_output(
                "read_recent_2",
                "read_file",
                json!({ "path": "recent_b2.rs" }),
            )
        }),
        Box::new(|_| {
            tool_call_output(
                "read_recent_3",
                "read_file",
                json!({ "path": "recent_b3.rs" }),
            )
        }),
        Box::new(|call| {
            let joined: String = call
                .history
                .iter()
                .map(|m| m.text_content())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                joined.contains("pruned for context space."),
                "expected old read outputs to be pruned"
            );
            assert!(
                joined.contains("RECENT_TAIL_ENTRY_VALUE"),
                "expected protected recent tail to remain intact"
            );
            GenerateOutput::text("Completed with pruned context.".into(), None)
        }),
    ]);

    let history = SessionHistory::from(vec![
        RuntimeMessage::system("system"),
        RuntimeMessage::text(ModelRole::User, "inspect both files"),
    ]);
    let cfg = AgentRunConfig {
        provider_runtime: &model,
        conversation_id: "eval-3".into(),
        run_id: "run-3".into(),
        message_id: "msg-3".into(),
        generation: 1,
        provider_id: "eval".into(),
        provider_label: "Eval".into(),
        api_format: "chat_completions".into(),
        model: "eval-model".into(),
        history,
        tools,
        blocked_tool_calls: Vec::new(),
        options: GenerateOptions::default(),
        capabilities: ModelCapabilities::default(),
        initial_cache_usage: None,
        report_context: false,
        limits: RunLimits {
            max_model_steps: NonZeroU32::new(20),
            timeout: None,
        },
    };
    let control = Arc::new(EvalControl);
    let handle = AgentRunHandle::new(
        AgentRunIdentity {
            conversation_id: "eval-3",
            run_id: "run-3",
            message_id: "msg-3",
            generation: 1,
        },
        control,
    );
    let mut policy = PruneTestPolicy {
        window: 200_000,
        simulated_tokens: 145_000,
    };
    let res = run_agent_loop(
        cfg,
        &EvalHost,
        executor,
        &mut policy,
        &mut InjectionSources::new(),
        &EvalSink,
        handle,
    )
    .await
    .expect("eval scenario 3 succeeded");

    assert_eq!(res.content, "Completed with pruned context.");
    let prune_entries = res
        .history
        .entries()
        .iter()
        .filter(|e| matches!(e.kind, SessionEntryKind::ToolPrune { .. }))
        .count();
    assert_eq!(
        prune_entries, 1,
        "must append exactly one frozen ToolPrune entry"
    );
}
