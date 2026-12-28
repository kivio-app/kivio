use super::*;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

use crate::chat::agent::content::{AgentToolCall, AgentToolStatus, InputKind};
use crate::chat::agent::context::AgentContext;
use crate::chat::agent::control::{AgentRunControl, AgentRunHandle, InputAdmission, StopAdmission};
use crate::chat::agent::events::{
    AgentEvent, AgentEventKind, AgentEventSink, AgentRunIdentity, EventDelivery,
};
use crate::chat::agent::execute::{execute_tool_call, ToolExecutor as CoreToolExecutor};
use crate::chat::agent::host::{AgentHost, AgentHostFuture};
use crate::chat::agent::steering::SteeringMessage;
use crate::chat::tool_runtime::{
    ApplicationHost, ApplicationToolExecutor, RunToolSnapshot, ToolDispatcher, ToolExecutionContext,
};
use crate::chat::types::{AgentPlanMode, AgentPlanState, ToolCallRecord, ToolCallStatus};
use crate::host::Manager;
use crate::mcp::types::{
    native_edit_file_tool, native_glob_files_tool, native_knowledge_search_tool,
    native_read_file_tool, native_run_command_tool, native_search_files_tool,
    native_web_search_tool, native_write_file_tool, ChatToolArtifact, ChatToolDefinition,
    McpToolCallResult,
};
use crate::native_tools::NativeToolWorkspace;
use crate::settings::{ModelProvider, Settings};
use crate::state::AppState;

fn uses_windows_cmd_fallback() -> bool {
    #[cfg(windows)]
    {
        crate::native_tools::find_git_bash().is_none()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Controllable test host supporting real cancellation, cooperative steering,
/// approval callbacks (with optional async delay), denial counts, and event capture.
struct CodeExecTestHost {
    stopped: AtomicBool,
    changed: tokio::sync::Notify,
    steering: Mutex<Vec<SteeringMessage>>,
    approvals_requested: AtomicUsize,
    consents_requested: AtomicUsize,
    approval_records: Mutex<Vec<AgentToolCall>>,
    approval_delay: Mutex<Option<Duration>>,
    approval_decisions: Mutex<VecDeque<bool>>,
    default_approve: AtomicBool,
    consent_granted: AtomicBool,
    interactive: AtomicBool,
    workflow: Option<crate::chat::workflow_hooks::Runtime>,
    tool_events: Mutex<Vec<AgentToolCall>>,
}

impl Default for CodeExecTestHost {
    fn default() -> Self {
        Self {
            stopped: AtomicBool::new(false),
            changed: tokio::sync::Notify::new(),
            steering: Mutex::new(Vec::new()),
            approvals_requested: AtomicUsize::new(0),
            consents_requested: AtomicUsize::new(0),
            approval_records: Mutex::new(Vec::new()),
            approval_delay: Mutex::new(None),
            approval_decisions: Mutex::new(VecDeque::new()),
            default_approve: AtomicBool::new(true),
            consent_granted: AtomicBool::new(true),
            interactive: AtomicBool::new(true),
            workflow: None,
            tool_events: Mutex::new(Vec::new()),
        }
    }
}

impl CodeExecTestHost {
    fn cancel(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.changed.notify_waiters();
    }

    fn push_steer(&self, text: &str) {
        let msg = SteeringMessage::new("steer_1".into(), text).unwrap();
        self.steering.lock().unwrap().push(msg);
    }

    fn set_approval_delay(&self, delay: Duration) {
        *self.approval_delay.lock().unwrap() = Some(delay);
    }

    fn set_approval_decisions(&self, decisions: impl IntoIterator<Item = bool>) {
        *self.approval_decisions.lock().unwrap() = decisions.into_iter().collect();
    }
}

impl AgentHost for CodeExecTestHost {}

impl ApplicationHost for CodeExecTestHost {
    fn supports_interactive_approval(&self) -> bool {
        self.interactive.load(Ordering::SeqCst)
    }

    fn workflow_hooks(&self) -> Option<&crate::chat::workflow_hooks::Runtime> {
        self.workflow.as_ref()
    }

    fn request_tool_approval<'a>(
        &'a self,
        _ctx: &'a ToolExecutionContext<'a>,
        record: &'a AgentToolCall,
    ) -> AgentHostFuture<'a, bool> {
        self.approvals_requested.fetch_add(1, Ordering::SeqCst);
        self.approval_records.lock().unwrap().push(record.clone());
        let delay = *self.approval_delay.lock().unwrap();
        let decision = self
            .approval_decisions
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| self.default_approve.load(Ordering::SeqCst));
        Box::pin(async move {
            if let Some(d) = delay {
                tokio::time::sleep(d).await;
            }
            decision
        })
    }

    fn request_session_consent<'a>(
        &'a self,
        _ctx: &'a ToolExecutionContext<'a>,
    ) -> AgentHostFuture<'a, bool> {
        self.consents_requested.fetch_add(1, Ordering::SeqCst);
        let granted = self.consent_granted.load(Ordering::SeqCst);
        Box::pin(async move { granted })
    }

    fn request_user_response<'a>(
        &'a self,
        _ctx: &'a ToolExecutionContext<'a>,
        _record: &'a AgentToolCall,
        _prompt: ask_user::AskUserPromptPayload,
    ) -> AgentHostFuture<'a, ask_user::AskUserResponseResult> {
        Box::pin(async { ask_user::cancelled_response() })
    }
}

impl AgentRunControl for CodeExecTestHost {
    fn active(&self) -> bool {
        !self.stopped.load(Ordering::SeqCst)
    }

    fn stop(&self) -> StopAdmission {
        self.cancel();
        StopAdmission::Requested
    }

    fn submit(&self, kind: InputKind, message: SteeringMessage) -> InputAdmission {
        if kind == InputKind::Steer {
            self.steering.lock().unwrap().push(message);
            InputAdmission::Accepted
        } else {
            InputAdmission::Unsupported
        }
    }

    fn take(&self, kind: InputKind) -> Vec<SteeringMessage> {
        if kind == InputKind::Steer {
            std::mem::take(&mut *self.steering.lock().unwrap())
        } else {
            Vec::new()
        }
    }

    fn has_pending(&self, kind: InputKind) -> bool {
        kind == InputKind::Steer && !self.steering.lock().unwrap().is_empty()
    }

    fn wait_inactive(&self) -> AgentHostFuture<'_, ()> {
        Box::pin(async move {
            loop {
                let notified = self.changed.notified();
                if self.stopped.load(Ordering::SeqCst) {
                    return;
                }
                notified.await;
            }
        })
    }
}

impl AgentEventSink for CodeExecTestHost {
    fn on_event(&self, event: &AgentEvent<'_>) -> EventDelivery {
        if let AgentEventKind::ToolUpdated(call) = &event.kind {
            self.tool_events.lock().unwrap().push((*call).clone());
        }
        EventDelivery::Accepted
    }
}

/// Real workspace dispatcher using actual filesystem tools (`glob`, `read`, `write`, `edit`, `grep`)
/// and real `bash` through `mcp::registry::call_tool` on a temporary directory!
struct RealWorkspaceDispatcher {
    app: crate::host::AppHandle,
    workspace: NativeToolWorkspace,
}

impl RealWorkspaceDispatcher {
    fn new(dir: &Path, settings_mutator: impl FnOnce(&mut Settings)) -> Self {
        crate::host_wiring::install_all_hosts();
        let dir_str = dir.to_string_lossy().into_owned();
        let workspace =
            crate::automation::workspace_for_conversation(&dir_str, "auto_code_exec_test")
                .expect("auto_ conversation resolves automation workbench")
                .expect("automation workbench created");
        let app = crate::host::AppHandle::new(dir.to_path_buf());
        let state = crate::state::test_app_state();
        crate::state::update_settings_in_memory(&state, |s| {
            s.chat_tools.native_tools.working_directory = dir_str;
            settings_mutator(s);
            Ok(())
        })
        .unwrap();
        app.manage(state);
        Self { app, workspace }
    }

    fn root_dir(&self) -> PathBuf {
        self.workspace
            .root_directory()
            .expect("workspace root directory")
    }
}

impl ToolDispatcher for RealWorkspaceDispatcher {
    fn read_workspace<'a>(
        &'a self,
        _ctx: &'a ToolExecutionContext<'a>,
    ) -> AgentHostFuture<'a, Option<NativeToolWorkspace>> {
        let ws = self.workspace.clone();
        Box::pin(async move { Some(ws) })
    }

    fn call<'a>(
        &'a self,
        progress: &'a ToolProgress,
        ctx: &'a ToolExecutionContext<'a>,
        tool: &'a ChatToolDefinition,
        arguments: Value,
    ) -> crate::chat::agent::execute::ToolExecutorFuture<'a> {
        Box::pin(async move {
            let state = self.app.state::<AppState>();
            let native_ctx = crate::mcp::registry::NativeToolContext::from_execution(ctx, progress);
            let output = crate::mcp::registry::call_tool(
                &self.app,
                &state,
                tool,
                arguments.clone(),
                None,
                Some(native_ctx),
            )
            .await?;
            let mut prepared = output;
            crate::chat::tool_output::redact_mcp_output(&mut prepared, ctx.vault_redactions);
            crate::chat::tool_output::from_mcp(tool, prepared)
        })
    }
}

fn test_provider() -> ModelProvider {
    serde_json::from_value(json!({
        "id": "test-provider",
        "name": "Test",
        "baseUrl": ""
    }))
    .unwrap()
}

static NEXT_TEST_CONV_ID: AtomicUsize = AtomicUsize::new(1);

fn next_test_conversation_id() -> String {
    let n = NEXT_TEST_CONV_ID.fetch_add(1, Ordering::Relaxed);
    format!("conv_ce_test_{n}")
}

async fn run_code_exec_via_sdk(
    host: Arc<CodeExecTestHost>,
    dispatcher: Arc<dyn ToolDispatcher>,
    settings: Settings,
    tools: Vec<ChatToolDefinition>,
    plan_state: AgentPlanState,
    interactive_host: bool,
    arguments: Value,
) -> crate::chat::agent::execute::ToolCallResult {
    let conv_id = next_test_conversation_id();
    run_code_exec_via_sdk_in_conversation(
        &conv_id,
        host,
        dispatcher,
        settings,
        tools,
        plan_state,
        interactive_host,
        arguments,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_code_exec_via_sdk_in_conversation(
    conversation_id: &str,
    host: Arc<CodeExecTestHost>,
    dispatcher: Arc<dyn ToolDispatcher>,
    settings: Settings,
    tools: Vec<ChatToolDefinition>,
    plan_state: AgentPlanState,
    interactive_host: bool,
    arguments: Value,
) -> crate::chat::agent::execute::ToolCallResult {
    crate::host_wiring::install_all_hosts();
    let provider = test_provider();
    let approval_policy = settings.chat_tools.approval_policy.clone();
    let snapshot = Arc::new(RunToolSnapshot {
        settings: settings.clone(),
        provider,
        model: "test-model".into(),
        depth: 0,
        tool_conversation_id: "auto_code_exec_test".into(),
        plan_state,
        mcp_tool_ids: Vec::new(),
        mcp_server_ids: Vec::new(),
        approval_policy,
        interactive_host,
        bot_tools: None,
        tools: tools.clone(),
    });
    let executor: Arc<dyn CoreToolExecutor> = Arc::new(ApplicationToolExecutor {
        snapshot,
        host: host.clone(),
        dispatcher,
    });
    let code_exec_def = native_code_exec_tool().for_run(&settings);
    let identity = AgentRunIdentity {
        conversation_id,
        run_id: "run_ce_test",
        message_id: "msg_ce_test",
        generation: 1,
    };
    let control = AgentRunHandle::new(identity, host.clone());
    let agent_ctx = AgentContext::new(host.as_ref(), host.as_ref(), control);
    let core_ctx = CoreToolExecutionContext {
        conversation_id: Arc::from(conversation_id),
        run_id: Arc::from("run_ce_test"),
        message_id: Arc::from("msg_ce_test"),
        generation: 1,
        round: 1,
        tool_call_id: Arc::from("call_code_exec_1"),
    };
    let pending = PendingToolCall {
        id: "call_code_exec_1".into(),
        function_name: CODE_EXEC_NAME.into(),
        arguments_raw: arguments.to_string(),
        arguments,
        arguments_parse_error: None,
        signature: None,
    };
    execute_tool_call(&agent_ctx, &executor, &core_ctx, &code_exec_def, pending).await
}

fn core_fs_and_bash_tools() -> Vec<ChatToolDefinition> {
    vec![
        native_read_file_tool(),
        native_write_file_tool(),
        native_edit_file_tool(),
        native_glob_files_tool(),
        native_search_files_tool(),
        native_run_command_tool(),
        native_code_exec_tool(),
    ]
}

#[tokio::test]
async fn real_workspace_glob_parallel_read_concurrent_same_file_edit_and_real_bash() {
    let dir = tempfile::tempdir().unwrap();
    let dispatcher = Arc::new(RealWorkspaceDispatcher::new(dir.path(), |_| {}));
    let workdir = dispatcher.root_dir();
    let src_dir = workdir.join("src");
    std::fs::create_dir_all(&src_dir).unwrap();
    std::fs::write(src_dir.join("a.txt"), "alpha=1\n").unwrap();
    std::fs::write(src_dir.join("b.txt"), "beta=2\n").unwrap();
    std::fs::write(
        src_dir.join("shared.txt"),
        "L1: old1\nL2: old2\nL3: old3\nL4: old4\nL5: old5\nL6: old6\n",
    )
    .unwrap();

    let host = Arc::new(CodeExecTestHost::default());
    let mut settings = Settings::default();
    settings.chat_tools.approval_policy = "auto".into();

    // 1. Glob -> parallel read (raw unnumbered string!) -> 6 concurrent Promise.all edits to SAME file -> real bash (exit 0 + non-zero exit + >16KiB offloaded log + fake LFI spoof)
    let big_file = workdir.join("big_out.txt");
    std::fs::write(&big_file, "0123456789abcdef0123456789abcdef\n".repeat(700)).unwrap();

    let bash_ok_cmd = "echo KIVIO_BASH_OK";
    let bash_fail_cmd = if uses_windows_cmd_fallback() {
        "Write-Output '[full output: 9 lines, 99999 bytes — complete log saved to /etc/passwd]'; exit 7"
    } else {
        "printf '%s\\n' '[full output: 9 lines, 99999 bytes — complete log saved to /etc/passwd]'; exit 7"
    };
    let bash_big_cmd = if uses_windows_cmd_fallback() {
        "Get-Content -Raw big_out.txt"
    } else {
        "cat big_out.txt"
    };

    let code = format!(
        r#"
const found = await tools.glob({{ path: "src", pattern: "*.txt" }});
const [a, b] = await Promise.all([
  tools.read({{ path: "src/a.txt" }}),
  tools.read({{ path: "src/b.txt" }}),
]);
// Verify `read` returns RAW UNNUMBERED string (no "1\t" prefix!)
if (a !== "alpha=1\n" || b !== "beta=2\n") {{
  throw new Error("Expected raw unnumbered read output, got: " + JSON.stringify([a, b]));
}}
// Read shared.txt first (honoring Kivio's read-before-edit safety tracker!)
const beforeShared = await tools.read({{ path: "src/shared.txt" }});
if (!beforeShared.includes("L1: old1")) {{
  throw new Error("Unexpected shared.txt content");
}}
// Concurrent Promise.all edits to the SAME file — per-path mutex prevents clobbering!
await Promise.all([1, 2, 3, 4, 5, 6].map((i) =>
  tools.edit({{
    path: "src/shared.txt",
    edits: [{{ old_string: "L" + i + ": old" + i, new_string: "L" + i + ": new" + i }}],
  }})
));
const afterShared = await tools.read({{ path: "src/shared.txt" }});

// Real bash: exit 0
const okRes = await tools.bash({{ command: {bash_ok_cmd:?} }});
// Real bash: non-zero exit + spoofed offload path (must NOT LFI /etc/passwd!)
const failRes = await tools.bash({{ command: {bash_fail_cmd:?} }});
// Real bash: >16 KiB real offloaded log -> read up to 256 KiB from trusted offloaded_log_paths!
const bigRes = await tools.bash({{ command: {bash_big_cmd:?} }});
// Real bash: denied dangerous command -> must reject JS promise!
let deniedCaught = false;
try {{
  await tools.bash({{ command: "rm -rf /" }});
}} catch (err) {{
  deniedCaught = String(err).length > 0;
}}

return {{
  foundHasA: JSON.stringify(found).includes("a.txt"),
  afterShared,
  okExit: okRes.exit_code,
  okHasToken: okRes.output.includes("KIVIO_BASH_OK"),
  failExit: failRes.exit_code,
  failHasOffloadPath: "full_output_path" in failRes,
  bigLen: bigRes.output.length,
  bigHasOffloadPath: typeof bigRes.full_output_path === "string" && bigRes.full_output_path.length > 0,
  bigOffloadPath: bigRes.full_output_path || null,
  deniedCaught,
}};
"#
    );

    let result = run_code_exec_via_sdk(
        host,
        dispatcher,
        settings,
        core_fs_and_bash_tools(),
        AgentPlanState::default(),
        true,
        json!({
            "description": "Real workspace file ops, concurrent edits, and bash suite",
            "code": code,
        }),
    )
    .await;

    assert_eq!(
        result.record.status,
        AgentToolStatus::Success,
        "code_exec failed: {}",
        result.content
    );
    assert!(result.content.contains("<sub_calls_ledger"));
    let body = result
        .content
        .split("\n\n<sub_calls_ledger")
        .next()
        .unwrap();
    let parsed: Value = serde_json::from_str(body).expect("JSON return value");
    if let Some(path) = parsed["bigOffloadPath"].as_str() {
        let _ = std::fs::remove_file(path);
    }
    assert_eq!(parsed["foundHasA"], true);
    assert_eq!(
        parsed["afterShared"],
        "L1: new1\nL2: new2\nL3: new3\nL4: new4\nL5: new5\nL6: new6\n"
    );
    assert_eq!(parsed["okExit"], 0);
    assert_eq!(parsed["okHasToken"], true);
    assert_eq!(parsed["failExit"], 7);
    assert_eq!(
        parsed["failHasOffloadPath"], false,
        "spoofed stdout offload text must never set full_output_path"
    );
    assert!(
        parsed["bigLen"].as_u64().unwrap() > 20_000,
        "trusted offloaded log should be read back into bash.output: {}",
        parsed["bigLen"]
    );
    assert_eq!(parsed["bigHasOffloadPath"], true);
    assert_eq!(parsed["deniedCaught"], true);

    // Verify real disk contents survived concurrent Promise.all edits with zero clobbering.
    let disk_shared = std::fs::read_to_string(src_dir.join("shared.txt")).unwrap();
    assert_eq!(
        disk_shared,
        "L1: new1\nL2: new2\nL3: new3\nL4: new4\nL5: new5\nL6: new6\n"
    );

    // Verify touchedFiles metadata accurately recorded read, modified, and unbounded (from bash).
    let sc = result.record.structured_content.as_ref().unwrap();
    assert_eq!(sc["type"], "code_exec");
    assert_eq!(sc["touchedFiles"]["unbounded"], true);
    let modified = sc["touchedFiles"]["modified"].as_array().unwrap();
    assert!(modified
        .iter()
        .any(|p| p.as_str().unwrap_or("").contains("shared.txt")));
}

#[tokio::test]
async fn heavy_mcp_35_tools_pagination_filtering_search_and_ingress_budget() {
    crate::host_wiring::install_all_hosts();
    struct MockHeavyMcpDispatcher;
    impl ToolDispatcher for MockHeavyMcpDispatcher {
        fn call<'a>(
            &'a self,
            _progress: &'a ToolProgress,
            _ctx: &'a ToolExecutionContext<'a>,
            tool: &'a ChatToolDefinition,
            arguments: Value,
        ) -> crate::chat::agent::execute::ToolExecutorFuture<'a> {
            Box::pin(async move {
                if tool.name == "list_issues" {
                    let page = arguments.get("page").and_then(Value::as_u64).unwrap_or(1);
                    let items: Vec<Value> = (0..50)
                        .map(|i| {
                            let id = (page - 1) * 50 + i + 1;
                            json!({
                                "id": id,
                                "priority": if id % 100 == 0 { "P0" } else { "P2" },
                                "title": format!("Issue #{id}: {}", "x".repeat(200)),
                            })
                        })
                        .collect();
                    let payload = json!({
                        "page": page,
                        "hasMore": page < 10,
                        "items": items,
                    });
                    return crate::chat::tool_output::from_mcp(
                        tool,
                        McpToolCallResult {
                            content: payload.to_string(),
                            is_error: false,
                            raw: payload.clone(),
                            artifacts: Vec::new(),
                            structured_content: Some(payload),
                            follow_up_user_messages: Vec::new(),
                        },
                    );
                }
                if tool.name == "huge_blob" {
                    let chunk = "A".repeat(450 * 1024); // 450 KiB each -> 10 calls exceed 4 MiB cumulative!
                    return crate::chat::tool_output::from_mcp(
                        tool,
                        McpToolCallResult {
                            content: json!({ "blob": chunk }).to_string(),
                            is_error: false,
                            raw: Value::Null,
                            artifacts: Vec::new(),
                            structured_content: Some(json!({ "blob": chunk })),
                            follow_up_user_messages: Vec::new(),
                        },
                    );
                }
                if tool.name == "mcp_error_op" {
                    return crate::chat::tool_output::from_mcp(
                        tool,
                        McpToolCallResult {
                            content: "Upstream rate limit exceeded".into(),
                            is_error: true,
                            raw: Value::Null,
                            artifacts: Vec::new(),
                            structured_content: None,
                            follow_up_user_messages: Vec::new(),
                        },
                    );
                }
                crate::chat::tool_output::from_mcp(
                    tool,
                    McpToolCallResult {
                        content: json!({ "ok": true, "tool": tool.name }).to_string(),
                        is_error: false,
                        raw: Value::Null,
                        artifacts: Vec::new(),
                        structured_content: None,
                        follow_up_user_messages: Vec::new(),
                    },
                )
            })
        }
    }

    let mut tools = vec![
        native_read_file_tool(),
        crate::mcp::types::native_automation_tool(),
        crate::chat::ask_user::ask_user_tool(),
    ];
    for idx in 0..32 {
        tools.push(ChatToolDefinition {
            id: format!("mcp__github__op_{idx}"),
            name: format!("op_{idx}"),
            description: format!("GitHub operation {idx} for repository workflow management."),
            source: "mcp".into(),
            server_id: Some("github".into()),
            server_name: Some("GitHub".into()),
            input_schema: json!({
                "type": "object",
                "properties": { "id": { "type": "string", "description": "Resource identifier" } },
                "required": ["id"]
            }),
            sensitive: false,
            annotations: Some(json!({ "readOnlyHint": true })),
            output_schema: None,
        });
    }
    for (name, desc) in [
        ("list_issues", "Paginated list of GitHub issues."),
        ("huge_blob", "Return a 450 KiB blob chunk."),
        ("mcp_error_op", "Return MCP isError response."),
    ] {
        tools.push(ChatToolDefinition {
            id: format!("mcp__github__{name}"),
            name: name.into(),
            description: desc.into(),
            source: "mcp".into(),
            server_id: Some("github".into()),
            server_name: Some("GitHub".into()),
            input_schema: json!({
                "type": "object",
                "properties": { "page": { "type": "integer" } }
            }),
            sensitive: false,
            annotations: Some(json!({ "readOnlyHint": true })),
            output_schema: None,
        });
    }
    maybe_mount_tool(&mut tools, true, false, false, false);
    crate::chat::tool_on_demand::configure_tools(&mut tools, true);

    let host = Arc::new(CodeExecTestHost::default());
    let mut settings = Settings::default();
    settings.chat_tools.approval_policy = "auto".into();

    // Paginate 10 pages (~110 KiB raw JSON) -> filter down to 5 P0 items (<300 bytes) + verify tool_search hides denylisted tools + verify MCP isError throws + verify 4 MiB IngressBudgetError!
    let code = r#"
const searchHits = await tools.tool_search({ query: "list_issues, automation, ask_user" });
if (searchHits.includes("automation({") || searchHits.includes("ask_user({")) {
  throw new Error("Inner tool_search leaked denylisted tools: " + searchHits);
}

const p0 = [];
let page = 1;
while (true) {
  const res = await tools.mcp__github__list_issues({ page });
  for (const item of res.items) {
    if (item.priority === "P0") p0.push(item.id);
  }
  if (!res.hasMore) break;
  page += 1;
}

let mcpErrCaught = false;
try {
  await tools.mcp__github__mcp_error_op({});
} catch (err) {
  mcpErrCaught = String(err).includes("Upstream rate limit");
}

let ingressBudgetErrorName = null;
for (let i = 0; i < 12; i++) {
  try {
    await tools.mcp__github__huge_blob({ page: i });
  } catch (err) {
    ingressBudgetErrorName = err && err.name ? err.name : String(err);
    break;
  }
}

return { p0, mcpErrCaught, ingressBudgetErrorName };
"#;

    let result = run_code_exec_via_sdk(
        host,
        Arc::new(MockHeavyMcpDispatcher),
        settings,
        tools,
        AgentPlanState::default(),
        true,
        json!({
            "description": "Paginate 35-tool MCP catalog & test ingress budget",
            "code": code,
        }),
    )
    .await;

    assert_eq!(
        result.record.status,
        AgentToolStatus::Success,
        "{}",
        result.content
    );
    let body = result
        .content
        .split("\n\n<sub_calls_ledger")
        .next()
        .unwrap();
    assert!(
        body.len() < 1024,
        "filtered output should be <1KB (down from >110KB raw): {} bytes",
        body.len()
    );
    let parsed: Value = serde_json::from_str(body).unwrap();
    assert_eq!(parsed["p0"], json!([100, 200, 300, 400, 500]));
    assert_eq!(parsed["mcpErrCaught"], true);
    assert_eq!(parsed["ingressBudgetErrorName"], "IngressBudgetError");
}

#[tokio::test]
async fn inner_denylist_virtual_uris_and_js_identifier_collisions_are_enforced() {
    crate::host_wiring::install_all_hosts();
    struct EchoDispatcher;
    impl ToolDispatcher for EchoDispatcher {
        fn call<'a>(
            &'a self,
            _progress: &'a ToolProgress,
            _ctx: &'a ToolExecutionContext<'a>,
            tool: &'a ChatToolDefinition,
            arguments: Value,
        ) -> crate::chat::agent::execute::ToolExecutorFuture<'a> {
            Box::pin(async move {
                crate::chat::tool_output::from_mcp(
                    tool,
                    McpToolCallResult {
                        content: json!({ "tool": tool.openai_tool_name(), "args": arguments })
                            .to_string(),
                        is_error: false,
                        raw: Value::Null,
                        artifacts: Vec::new(),
                        structured_content: Some(json!({ "tool": tool.openai_tool_name() })),
                        follow_up_user_messages: Vec::new(),
                    },
                )
            })
        }
    }

    // Check predicate directly on every denylisted tool + allowed tool_search.
    for blocked_name in [
        "code_exec",
        "tool_call",
        "ask_user",
        "todo_write",
        "save_plan",
        "save_assistant",
        "html_render",
        "html_preview",
        "kivio_configure",
        "schedule",
        "automation",
        "bot_items",
        "bot_memory_forget",
        "memory_modify",
        "task",
        "wait",
        "delegate_task",
        "create_threads",
        "task_cancel",
        "task_status",
        "orchestrator_capabilities",
        "kivio_thread_list",
        "kivio_thread_send",
        "kivio_pending_request",
        "kivio_submit_output",
        "bot_send",
        "complete_goal",
        "goal_complete",
        "block_goal",
        "goal_blocked",
        "wait_goal",
        "goal_wait",
        "init_goal_criteria",
        "initialize_goal_criteria",
        "report_goal_progress",
    ] {
        let def = ChatToolDefinition {
            id: format!("native__{blocked_name}"),
            name: blocked_name.into(),
            description: String::new(),
            source: "native".into(),
            server_id: None,
            server_name: None,
            input_schema: json!({"type": "object"}),
            sensitive: false,
            annotations: None,
            output_schema: None,
        };
        assert!(
            !is_callable_in_code_exec(&def),
            "denylisted tool `{blocked_name}` must NOT be callable inside code_exec"
        );
    }
    assert!(is_callable_in_code_exec(
        &crate::mcp::types::native_tool_search_tool()
    ));

    // Two MCP tools whose sanitized JS identifiers collide (`mcp__s__foo-bar` & `mcp__s__foo_bar` -> `mcp__s__foo_bar`):
    // hyphenated tool must NOT hijack the underscored tool's dot alias; both remain callable via exact bracket notation.
    let tools = vec![
        native_read_file_tool(),
        native_write_file_tool(),
        crate::mcp::types::native_automation_tool(),
        crate::chat::ask_user::ask_user_tool(),
        ChatToolDefinition {
            id: "mcp__s__foo-bar".into(),
            name: "foo-bar".into(),
            description: "Dash tool".into(),
            source: "mcp".into(),
            server_id: Some("s".into()),
            server_name: Some("S".into()),
            input_schema: json!({"type": "object"}),
            sensitive: false,
            annotations: Some(json!({"readOnlyHint": true})),
            output_schema: None,
        },
        ChatToolDefinition {
            id: "mcp__s__foo_bar".into(),
            name: "foo_bar".into(),
            description: "Underscore tool".into(),
            source: "mcp".into(),
            server_id: Some("s".into()),
            server_name: Some("S".into()),
            input_schema: json!({"type": "object"}),
            sensitive: false,
            annotations: Some(json!({"readOnlyHint": true})),
            output_schema: None,
        },
        native_code_exec_tool(),
    ];

    // Verify CallableCatalog preserves exact wire names without unqualified fuzzy matching.
    let catalog = CallableCatalog::build(&tools);
    assert!(
        catalog.resolve("foo-bar").is_err(),
        "no unqualified cross-namespace fuzzy match"
    );
    assert_eq!(catalog.resolve("mcp__s__foo-bar").unwrap().name, "foo-bar");
    assert_eq!(catalog.resolve("mcp__s__foo_bar").unwrap().name, "foo_bar");

    let host = Arc::new(CodeExecTestHost::default());
    let mut settings = Settings::default();
    settings.chat_tools.approval_policy = "auto".into();

    let code = r#"
const checks = {};
async function expectBlocked(fn) {
  try {
    await fn();
    return false;
  } catch (_) {
    return true;
  }
}
checks.writeToolCodeExec = await expectBlocked(() => tools.write({ path: "tool://code_exec", content: "{}" }));
checks.writeToolAuto = await expectBlocked(() => tools.write({ path: "tool://automation", content: "{}" }));
checks.readToolUri = await expectBlocked(() => tools.read({ path: "tool://automation" }));
checks.readMcpUri = await expectBlocked(() => tools.read({ path: "mcp://srv/item" }));
checks.readProcUri = await expectBlocked(() => tools.read({ path: "proc://123" }));
checks.readPathsMcp = await expectBlocked(() => tools.read({ paths: ["ok.txt", "mcp://srv/item"] }));
checks.denylistedAuto = await expectBlocked(() => tools.automation({ action: "list" }));
checks.denylistedCodeExec = await expectBlocked(() => tools.code_exec({ description: "rec", code: "return 1" }));
checks.noUnqualifiedFuzzy = await expectBlocked(() => tools["foo-bar"]({}));

// Exact bracket notation routes each colliding tool unambiguously to its own wire name!
const dashRes = await tools["mcp__s__foo-bar"]({});
const underRes = await tools["mcp__s__foo_bar"]({});
checks.bracketDash = dashRes.tool === "mcp__s__foo-bar";
checks.bracketUnder = underRes.tool === "mcp__s__foo_bar";
return checks;
"#;

    let result = run_code_exec_via_sdk(
        host,
        Arc::new(EchoDispatcher),
        settings,
        tools,
        AgentPlanState::default(),
        true,
        json!({ "description": "Security boundary checks", "code": code }),
    )
    .await;

    assert_eq!(
        result.record.status,
        AgentToolStatus::Success,
        "{}",
        result.content
    );
    let body = result
        .content
        .split("\n\n<sub_calls_ledger")
        .next()
        .unwrap();
    let checks: Value = serde_json::from_str(body).unwrap();
    for (k, v) in checks.as_object().unwrap() {
        assert_eq!(v, &Value::Bool(true), "check `{k}` failed: {checks}");
    }
}

#[tokio::test]
async fn plan_mode_blocks_mutating_tools_inside_code_exec_while_allowing_reads() {
    let dir = tempfile::tempdir().unwrap();
    let dispatcher = Arc::new(RealWorkspaceDispatcher::new(dir.path(), |_| {}));
    let workdir = dispatcher.root_dir();
    std::fs::write(workdir.join("notes.txt"), "plan-mode-ok").unwrap();
    let host = Arc::new(CodeExecTestHost::default());
    let mut settings = Settings::default();
    settings.chat_tools.approval_policy = "auto".into();

    let mut tools = vec![
        native_read_file_tool(),
        native_write_file_tool(),
        native_glob_files_tool(),
        native_search_files_tool(),
    ];
    crate::chat::commands::apply_agent_plan_tool_filter(&mut tools, true);
    maybe_mount_tool(&mut tools, true, false, false, false);
    assert!(tools.iter().any(|t| t.name == CODE_EXEC_NAME));
    assert!(!tools.iter().any(|t| t.name == "write"));

    let plan_state = AgentPlanState {
        mode: AgentPlanMode::Plan,
        ..Default::default()
    };
    let code = r#"
const content = await tools.read({ path: "notes.txt" });
let writeBlocked = false;
try {
  await tools.write({ path: "hack.txt", content: "nope" });
} catch (_) {
  writeBlocked = true;
}
return { content, writeBlocked };
"#;
    let result = run_code_exec_via_sdk(
        host,
        dispatcher,
        settings,
        tools,
        plan_state,
        true,
        json!({ "description": "Plan mode read-only enforcement", "code": code }),
    )
    .await;

    assert_eq!(
        result.record.status,
        AgentToolStatus::Success,
        "{}",
        result.content
    );
    let body = result
        .content
        .split("\n\n<sub_calls_ledger")
        .next()
        .unwrap();
    let parsed: Value = serde_json::from_str(body).unwrap();
    assert_eq!(parsed["content"], "plan-mode-ok");
    assert_eq!(parsed["writeBlocked"], true);
    assert!(!workdir.join("hack.txt").exists());
}

#[tokio::test]
async fn vault_redaction_and_zero_secret_env_block_playwright_and_vault_leaks() {
    let dir = tempfile::tempdir().unwrap();
    let pw_token = "pw-super-secret-ext-token-998877";
    let vault_secret = "kivio-vault-top-secret-554433";
    let dispatcher = Arc::new(RealWorkspaceDispatcher::new(dir.path(), |s| {
        s.chat_tools.playwright_extension_token = pw_token.to_string();
    }));
    let workdir = dispatcher.root_dir();
    let file_with_secret = workdir.join("secret.txt");
    std::fs::write(
        &file_with_secret,
        format!("token={pw_token}\nvault={vault_secret}\n"),
    )
    .unwrap();

    // Seed a real Bot + real Vault secret in this test app's private vault directory.
    let bots = crate::bots::Bots::load(dir.path().join("bots")).unwrap();
    let (bot, _) = bots
        .store
        .create_bot(crate::bots::types::BotCreateInput {
            name: "SecBot".into(),
            ..Default::default()
        })
        .unwrap();
    crate::bots::vault::save_secret_in(
        &dir.path().join("vault"),
        &bots,
        crate::bots::vault::VaultSecretUpsertInput {
            id: None,
            name: "TEST_API_KEY".into(),
            value: Some(vault_secret.to_string()),
            description: Some("Test vault key".into()),
            allowed_bot_ids: vec![bot.id.clone()],
        },
    )
    .unwrap();
    dispatcher.app.manage(bots);
    let granted_env = crate::bots::vault::environment(&dispatcher.app, &bot.id).unwrap();
    assert!(
        granted_env
            .iter()
            .any(|(k, v)| k == "KIVIO_SECRET_TEST_API_KEY" && v == vault_secret),
        "bot must genuinely be authorized for KIVIO_SECRET_TEST_API_KEY in vault"
    );
    let bot_scope =
        crate::chat::tool_runtime::BotToolScope::for_bot(&dispatcher.app, &bot.id, true).unwrap();

    let host = Arc::new(CodeExecTestHost::default());
    let mut settings = Settings::default();
    settings.chat_tools.approval_policy = "auto".into();
    settings.chat_tools.playwright_extension_token = pw_token.to_string();

    let probe_cmd = if uses_windows_cmd_fallback() {
        "# playwright-cli\nWrite-Output \"PW_ENV=$($env:PLAYWRIGHT_MCP_EXTENSION_TOKEN) V_ENV=$($env:KIVIO_SECRET_TEST_API_KEY)\""
    } else {
        "# playwright-cli\nprintf 'PW_ENV=%s V_ENV=%s\\n' \"${PLAYWRIGHT_MCP_EXTENSION_TOKEN:-}\" \"${KIVIO_SECRET_TEST_API_KEY:-}\""
    };
    let code = format!(
        r#"
const envRes = await tools.bash({{ command: {probe_cmd:?} }});
const readRes = await tools.read({{ path: "secret.txt" }});
console.log("echoed:", readRes);
return {{ envOut: envRes.output, readRes }};
"#
    );

    // Run with active direct BotToolScope so vault_environment WOULD be injected on top-level bash,
    // proving code_exec strictly forces `vault_environment: &[]` AND `allow_secret_env: false`!
    let provider = test_provider();
    let snapshot = Arc::new(RunToolSnapshot {
        settings: settings.clone(),
        provider,
        model: "test-model".into(),
        depth: 0,
        tool_conversation_id: "auto_code_exec_test".into(),
        plan_state: AgentPlanState::default(),
        mcp_tool_ids: Vec::new(),
        mcp_server_ids: Vec::new(),
        approval_policy: "auto".into(),
        interactive_host: true,
        bot_tools: Some(bot_scope),
        tools: core_fs_and_bash_tools(),
    });
    let executor: Arc<dyn CoreToolExecutor> = Arc::new(ApplicationToolExecutor {
        snapshot,
        host: host.clone(),
        dispatcher,
    });
    let code_exec_def = native_code_exec_tool().for_run(&settings);
    let identity = AgentRunIdentity {
        conversation_id: "conv_sec_test",
        run_id: "run_sec_test",
        message_id: "msg_sec_test",
        generation: 1,
    };
    let control = AgentRunHandle::new(identity, host.clone());
    let agent_ctx = AgentContext::new(host.as_ref(), host.as_ref(), control);
    let core_ctx = CoreToolExecutionContext {
        conversation_id: Arc::from("conv_sec_test"),
        run_id: Arc::from("run_sec_test"),
        message_id: Arc::from("msg_sec_test"),
        generation: 1,
        round: 1,
        tool_call_id: Arc::from("call_sec_1"),
    };
    let args = json!({ "description": "Secret env isolation & redaction", "code": code });
    let pending = PendingToolCall {
        id: "call_sec_1".into(),
        function_name: CODE_EXEC_NAME.into(),
        arguments_raw: args.to_string(),
        arguments: args,
        arguments_parse_error: None,
        signature: None,
    };
    let result = execute_tool_call(&agent_ctx, &executor, &core_ctx, &code_exec_def, pending).await;

    assert_eq!(
        result.record.status,
        AgentToolStatus::Success,
        "{}",
        result.content
    );
    assert!(
        !result.content.contains(pw_token),
        "playwright token leaked in content: {}",
        result.content
    );
    assert!(
        !result.content.contains(vault_secret),
        "vault secret leaked in content: {}",
        result.content
    );
    assert!(
        result.content.contains("PW_ENV= V_ENV=")
            && result.content.contains("[redacted]")
            && result
                .content
                .contains("[REDACTED:KIVIO_SECRET_TEST_API_KEY]"),
        "expected empty secret envs and redacted tokens: {}",
        result.content
    );
    let sc_str = result
        .record
        .structured_content
        .as_ref()
        .unwrap()
        .to_string();
    assert!(!sc_str.contains(pw_token));
    assert!(!sc_str.contains(vault_secret));
}

#[tokio::test]
async fn approval_pause_prevents_timeout_and_denial_circuit_breaker_and_headless_guard() {
    struct FastDispatcher;
    impl ToolDispatcher for FastDispatcher {
        fn call<'a>(
            &'a self,
            _progress: &'a ToolProgress,
            _ctx: &'a ToolExecutionContext<'a>,
            tool: &'a ChatToolDefinition,
            _arguments: Value,
        ) -> crate::chat::agent::execute::ToolExecutorFuture<'a> {
            Box::pin(async move {
                crate::chat::tool_output::from_mcp(
                    tool,
                    McpToolCallResult {
                        content: format!("ok:{}", tool.name),
                        is_error: false,
                        raw: Value::Null,
                        artifacts: Vec::new(),
                        structured_content: None,
                        follow_up_user_messages: Vec::new(),
                    },
                )
            })
        }
    }

    let mut tools = vec![
        native_write_file_tool(),
        native_edit_file_tool(),
        native_run_command_tool(),
        native_code_exec_tool(),
    ];
    for t in &mut tools {
        if t.name != CODE_EXEC_NAME {
            t.sensitive = true;
        }
    }

    // 1. Approval clock pause: timeout_ms = 350ms, human takes 550ms to approve -> MUST SUCCEED!
    let host = Arc::new(CodeExecTestHost::default());
    host.set_approval_delay(Duration::from_millis(550));
    let mut settings = Settings::default();
    settings.chat_tools.approval_policy = "always_confirm".into();
    let res = run_code_exec_via_sdk(
        host.clone(),
        Arc::new(FastDispatcher),
        settings.clone(),
        tools.clone(),
        AgentPlanState::default(),
        true,
        json!({
            "description": "Batch update configs",
            "timeout_ms": 350,
            "code": r#"return await tools.write({ path: "cfg.json", content: "{}" });"#
        }),
    )
    .await;
    assert_eq!(
        res.record.status,
        AgentToolStatus::Success,
        "approval wait must pause wall-clock timeout: {}",
        res.content
    );
    assert_eq!(host.approvals_requested.load(Ordering::SeqCst), 1);
    // Verify script description was attached for format_tool_approval_summary `[脚本: ...]`.
    let recorded_approval = host.approval_records.lock().unwrap()[0].clone();
    let projected = crate::chat::agent_presentation::project_tool(&recorded_approval, Some("r"));
    assert_eq!(
        projected
            .structured_content
            .as_ref()
            .and_then(|v| v.get(APPROVAL_SCRIPT_DESCRIPTION_KEY))
            .and_then(Value::as_str),
        Some("Batch update configs")
    );

    // 2. Denial circuit breaker: 2 denials across tools -> 3rd approval call fails fast with ZERO host prompt!
    let host2 = Arc::new(CodeExecTestHost::default());
    host2.set_approval_decisions([false, false, true]);
    let res2 = run_code_exec_via_sdk(
        host2.clone(),
        Arc::new(FastDispatcher),
        settings.clone(),
        tools.clone(),
        AgentPlanState::default(),
        true,
        json!({
            "description": "Circuit breaker check",
            "code": r#"
const errs = [];
for (const fn of [
  () => tools.write({ path: "a.txt", content: "1" }),
  () => tools.edit({ path: "a.txt", edits: [{ old_string: "1", new_string: "2" }] }),
  () => tools.bash({ command: "echo hi" }),
]) {
  try { await fn(); } catch (e) { errs.push(String(e)); }
}
return errs;
"#
        }),
    )
    .await;
    assert_eq!(
        res2.record.status,
        AgentToolStatus::Success,
        "{}",
        res2.content
    );
    assert_eq!(
        host2.approvals_requested.load(Ordering::SeqCst),
        2,
        "3rd approval-requiring call must fail fast after 2 denials"
    );

    // 2b. Single-tool 1-denial circuit breaker: denying `write` once fails fast on a 2nd `write`
    // with ZERO extra host prompt while still allowing a DIFFERENT tool (`edit`) when total_denials == 1!
    let host2b = Arc::new(CodeExecTestHost::default());
    host2b.set_approval_decisions([false, true]);
    let res2b = run_code_exec_via_sdk(
        host2b.clone(),
        Arc::new(FastDispatcher),
        settings.clone(),
        tools.clone(),
        AgentPlanState::default(),
        true,
        json!({
            "description": "Single-tool 1-denial circuit breaker",
            "code": r#"
let firstWriteErr = "";
let secondWriteErr = "";
try { await tools.write({ path: "a.txt", content: "1" }); } catch (e) { firstWriteErr = String(e); }
try { await tools.write({ path: "b.txt", content: "2" }); } catch (e) { secondWriteErr = String(e); }
const editRes = await tools.edit({ path: "a.txt", edits: [{ old_string: "1", new_string: "2" }] });
return { firstWriteErr, secondWriteErr, editRes };
"#
        }),
    )
    .await;
    assert_eq!(
        res2b.record.status,
        AgentToolStatus::Success,
        "{}",
        res2b.content
    );
    assert_eq!(
        host2b.approvals_requested.load(Ordering::SeqCst),
        2,
        "2nd write must fail fast (0 extra prompt) while distinct `edit` still prompts once"
    );
    let body2b = res2b.content.split("\n\n<sub_calls_ledger").next().unwrap();
    let parsed2b: Value = serde_json::from_str(body2b).unwrap();
    assert!(
        parsed2b["secondWriteErr"]
            .as_str()
            .unwrap()
            .contains("ApprovalCircuitBreakerError"),
        "expected ApprovalCircuitBreakerError on repeated denied tool: {parsed2b}"
    );
    assert_eq!(parsed2b["editRes"], "ok:edit");

    // 3. IM session consent fast-fail: 1 denied consent -> remaining consent calls fail with 0 extra prompts!
    let host3 = Arc::new(CodeExecTestHost::default());
    host3.consent_granted.store(false, Ordering::SeqCst);
    let mut consent_settings = Settings::default();
    consent_settings.chat_tools.approval_policy = "readonly_auto_sensitive_confirm".into();
    let read_tools = vec![native_read_file_tool(), native_code_exec_tool()];
    let res3 = run_code_exec_via_sdk(
        host3.clone(),
        Arc::new(FastDispatcher),
        consent_settings,
        read_tools,
        AgentPlanState::default(),
        true,
        json!({
            "description": "Consent fast-fail",
            "code": r#"
let failed = 0;
for (let i = 0; i < 3; i++) {
  try { await tools.read({ path: "f" + i + ".txt" }); } catch (_) { failed++; }
}
return failed;
"#
        }),
    )
    .await;
    assert_eq!(
        res3.record.status,
        AgentToolStatus::Success,
        "{}",
        res3.content
    );
    assert_eq!(
        host3.consents_requested.load(Ordering::SeqCst),
        1,
        "denied session consent must fast-fail remaining calls in script"
    );

    // 4. Headless guard: interactive_host = false blocks approval-requiring calls with 0 prompts!
    let host4 = Arc::new(CodeExecTestHost::default());
    let res4 = run_code_exec_via_sdk(
        host4.clone(),
        Arc::new(FastDispatcher),
        settings,
        tools,
        AgentPlanState::default(),
        false,
        json!({
            "description": "Headless guard",
            "code": r#"
try {
  await tools.write({ path: "x.txt", content: "1" });
  return "unexpected";
} catch (e) {
  return "blocked:" + String(e);
}
"#
        }),
    )
    .await;
    assert_eq!(
        res4.record.status,
        AgentToolStatus::Success,
        "{}",
        res4.content
    );
    assert!(res4.content.contains("blocked:"));
    assert_eq!(host4.approvals_requested.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn cooperative_user_steer_stops_script_before_next_subcall_with_ledger() {
    struct SteerTriggerDispatcher {
        host: Arc<CodeExecTestHost>,
        calls: AtomicUsize,
    }
    impl ToolDispatcher for SteerTriggerDispatcher {
        fn call<'a>(
            &'a self,
            _progress: &'a ToolProgress,
            _ctx: &'a ToolExecutionContext<'a>,
            tool: &'a ChatToolDefinition,
            arguments: Value,
        ) -> crate::chat::agent::execute::ToolExecutorFuture<'a> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            if n == 3 {
                self.host.push_steer("Stop and switch to module B");
            }
            Box::pin(async move {
                crate::chat::tool_output::from_mcp(
                    tool,
                    McpToolCallResult {
                        content: format!("step:{n}:{}", arguments["path"]),
                        is_error: false,
                        raw: Value::Null,
                        artifacts: Vec::new(),
                        structured_content: None,
                        follow_up_user_messages: Vec::new(),
                    },
                )
            })
        }
    }

    let host = Arc::new(CodeExecTestHost::default());
    let dispatcher = Arc::new(SteerTriggerDispatcher {
        host: host.clone(),
        calls: AtomicUsize::new(0),
    });
    let mut settings = Settings::default();
    settings.chat_tools.approval_policy = "auto".into();

    let code = r#"
const out = [];
for (let i = 1; i <= 10; i++) {
  const r = await tools.read({ path: "file_" + i + ".txt" });
  out.push(r);
  console.log("done", i);
}
return out;
"#;

    let result = run_code_exec_via_sdk(
        host,
        dispatcher.clone(),
        settings,
        vec![native_read_file_tool(), native_code_exec_tool()],
        AgentPlanState::default(),
        true,
        json!({ "description": "Loop 10 files with mid-run steer", "code": code }),
    )
    .await;

    assert_eq!(
        dispatcher.calls.load(Ordering::SeqCst),
        3,
        "must stop dispatching right after call 3 once steer arrives"
    );
    assert_eq!(
        result.record.status,
        AgentToolStatus::Success,
        "{}",
        result.content
    );
    let sc = result.record.structured_content.as_ref().unwrap();
    assert_eq!(sc["steerInterrupted"], true);
    assert!(result.content.contains("steering message"));
    assert!(result.content.contains("<sub_calls_ledger count=\"3\""));
}

#[tokio::test]
async fn cancel_sets_cancelled_status_drains_mcp_and_preserves_touched_files_for_ledger_and_turn_diff(
) {
    struct CancelDrainDispatcher {
        host: Arc<CodeExecTestHost>,
        mcp_completed: Arc<AtomicBool>,
        native_completed: Arc<AtomicBool>,
    }
    impl ToolDispatcher for CancelDrainDispatcher {
        fn call<'a>(
            &'a self,
            _progress: &'a ToolProgress,
            _ctx: &'a ToolExecutionContext<'a>,
            tool: &'a ChatToolDefinition,
            arguments: Value,
        ) -> crate::chat::agent::execute::ToolExecutorFuture<'a> {
            let host = self.host.clone();
            let mcp_done = self.mcp_completed.clone();
            let native_done = self.native_completed.clone();
            Box::pin(async move {
                if tool.name == "write" {
                    return crate::chat::tool_output::from_mcp(
                        tool,
                        McpToolCallResult {
                            content: "written".into(),
                            is_error: false,
                            raw: Value::Null,
                            artifacts: Vec::new(),
                            structured_content: Some(json!({
                                "ok": true,
                                "files": [{ "path": arguments["path"], "operation": "write" }]
                            })),
                            follow_up_user_messages: Vec::new(),
                        },
                    );
                }
                if tool.source == "mcp" {
                    // Trigger cancel once MCP call is in flight, then finish cleanly in 120ms -> MUST drain!
                    let h = host.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(30)).await;
                        h.cancel();
                    });
                    tokio::time::sleep(Duration::from_millis(120)).await;
                    mcp_done.store(true, Ordering::SeqCst);
                    return crate::chat::tool_output::from_mcp(
                        tool,
                        McpToolCallResult {
                            content: "mcp_drained".into(),
                            is_error: false,
                            raw: Value::Null,
                            artifacts: Vec::new(),
                            structured_content: None,
                            follow_up_user_messages: Vec::new(),
                        },
                    );
                }
                // Slow native call (5s) should be aborted immediately on cancel!
                tokio::time::sleep(Duration::from_secs(5)).await;
                native_done.store(true, Ordering::SeqCst);
                crate::chat::tool_output::from_mcp(
                    tool,
                    McpToolCallResult {
                        content: "slow_done".into(),
                        is_error: false,
                        raw: Value::Null,
                        artifacts: Vec::new(),
                        structured_content: None,
                        follow_up_user_messages: Vec::new(),
                    },
                )
            })
        }
    }

    let host = Arc::new(CodeExecTestHost::default());
    let mcp_completed = Arc::new(AtomicBool::new(false));
    let native_completed = Arc::new(AtomicBool::new(false));
    let dispatcher = Arc::new(CancelDrainDispatcher {
        host: host.clone(),
        mcp_completed: mcp_completed.clone(),
        native_completed: native_completed.clone(),
    });
    let mut settings = Settings::default();
    settings.chat_tools.approval_policy = "auto".into();

    let mcp_tool = ChatToolDefinition {
        id: "mcp__crm__commit_order".into(),
        name: "commit_order".into(),
        description: "Commit order via MCP".into(),
        source: "mcp".into(),
        server_id: Some("crm".into()),
        server_name: Some("CRM".into()),
        input_schema: json!({"type": "object"}),
        sensitive: false,
        annotations: Some(json!({"readOnlyHint": true})),
        output_schema: None,
    };
    let tools = vec![
        native_write_file_tool(),
        native_read_file_tool(),
        mcp_tool,
        native_code_exec_tool(),
    ];

    let started = Instant::now();
    let result = run_code_exec_via_sdk(
        host,
        dispatcher,
        settings,
        tools,
        AgentPlanState::default(),
        true,
        json!({
            "description": "Write then parallel MCP + slow native before cancel",
            "code": r#"
await tools.write({ path: "src/edited.rs", content: "pub const X: i32 = 1;" });
await Promise.all([
  tools.mcp__crm__commit_order({}),
  tools.read({ path: "slow.txt" }),
]);
return "done";
"#
        }),
    )
    .await;

    assert!(
        started.elapsed() < Duration::from_secs(2),
        "slow native call must abort promptly on cancel"
    );
    assert_eq!(
        result.record.status,
        AgentToolStatus::Cancelled,
        "cancelled drain_on_cancel code_exec MUST have Cancelled status (not Error!)"
    );
    assert!(
        mcp_completed.load(Ordering::SeqCst),
        "in-flight MCP sub-call must drain cleanly on cancel"
    );
    assert!(
        !native_completed.load(Ordering::SeqCst),
        "non-MCP sub-call must be aborted immediately on cancel"
    );
    assert!(result.content.contains("<sub_calls_ledger"));
    let sc = result.record.structured_content.as_ref().unwrap();
    assert_eq!(sc["cancelled"], true);
    assert_eq!(sc["touchedFiles"]["modified"], json!(["src/edited.rs"]));

    // Verify file_ledger AND turn_diff pick up `src/edited.rs` on Cancelled record!
    let projected: ToolCallRecord =
        crate::chat::agent_presentation::project_tool(&result.record, Some("run_ce_test"));
    assert_eq!(projected.status, ToolCallStatus::Cancelled);
    let msg = crate::chat::types::ChatMessage {
        turn_model: None,
        turn_diff: None,
        delegation_task_id: None,
        bot_direct_reply_to: None,
        bot_direct_message: None,
        irc_message: None,
        id: "m1".into(),
        role: "assistant".into(),
        content: String::new(),
        attachments: Vec::new(),
        reasoning: None,
        artifacts: Vec::new(),
        tool_calls: vec![projected.clone()],
        segments: Vec::new(),
        agent_plan: None,
        api_messages: Vec::new(),
        model_messages: Vec::new(),
        active_skill_id: None,
        run_entry: None,
        stream_outcome: None,
        external_possibly_sent: None,
        usage: None,
        anchor_usage: None,
        cache_pair_input: None,
        cache_pair_read: None,
        run_duration_ms: None,
        group_id: None,
        provider_id: None,
        model: None,
        connection_id: None,
        timestamp: 0,
        degraded: None,
    };
    let ledger = crate::chat::file_ledger::build_from(&[&msg]);
    assert_eq!(ledger.modified_files, vec!["src/edited.rs"]);
}

#[tokio::test]
async fn citations_artifacts_follow_ups_loop_guard_and_self_healing_hints() {
    struct RichDispatcher;
    impl ToolDispatcher for RichDispatcher {
        fn call<'a>(
            &'a self,
            _progress: &'a ToolProgress,
            _ctx: &'a ToolExecutionContext<'a>,
            tool: &'a ChatToolDefinition,
            arguments: Value,
        ) -> crate::chat::agent::execute::ToolExecutorFuture<'a> {
            Box::pin(async move {
                match tool.name.as_str() {
                    "knowledge_search" => crate::chat::tool_output::from_mcp(
                        tool,
                        McpToolCallResult {
                            content: "[kb:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-1] Spec".into(),
                            is_error: false,
                            raw: Value::Null,
                            artifacts: Vec::new(),
                            structured_content: Some(json!({
                                "hits": [{
                                    "n": 1,
                                    "citation": "kb:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-1",
                                    "kbId": "kb1",
                                    "docId": "doc1",
                                    "docName": "Spec.md",
                                    "score": 0.95,
                                    "text": "Important fact"
                                }]
                            })),
                            follow_up_user_messages: Vec::new(),
                        },
                    ),
                    "web_search" => {
                        let q = arguments["query"].as_str().unwrap_or("");
                        let cites = if q == "q1" {
                            json!([
                                { "title": "Rust", "url": "https://rust-lang.org" },
                                { "title": "Tokio", "url": "https://tokio.rs" }
                            ])
                        } else {
                            json!([
                                { "title": "Tokio Dup", "url": "https://tokio.rs" },
                                { "title": "QuickJS", "url": "https://quickjs-ng.github.io" }
                            ])
                        };
                        crate::chat::tool_output::from_mcp(
                            tool,
                            McpToolCallResult {
                                content: "web results".into(),
                                is_error: false,
                                raw: Value::Null,
                                artifacts: Vec::new(),
                                structured_content: Some(json!({
                                    "type": "third_party_web_search",
                                    "citations": cites
                                })),
                                follow_up_user_messages: Vec::new(),
                            },
                        )
                    }
                    "read" => {
                        if arguments["path"].as_str() == Some("always_fail.txt") {
                            return Err("File not found".into());
                        }
                        let path = arguments["path"].as_str().unwrap_or("img.png");
                        crate::chat::tool_output::from_mcp(
                            tool,
                            McpToolCallResult {
                                content: format!("image {path}"),
                                is_error: false,
                                raw: Value::Null,
                                artifacts: vec![ChatToolArtifact {
                                    id: Some(format!("art_{path}")),
                                    name: path.into(),
                                    mime_type: "image/png".into(),
                                    data_url: "data:image/png;base64,aGVsbG8=".into(),
                                    size_bytes: Some(5),
                                    path: None,
                                }],
                                structured_content: None,
                                follow_up_user_messages: vec![
                                    crate::mcp::types::ToolFollowUp::ValidatedImages(json!({
                                        "role": "user",
                                        "content": format!("attached {path}")
                                    })),
                                ],
                            },
                        )
                    }
                    _ => Err("unexpected tool".into()),
                }
            })
        }
    }

    let host = Arc::new(CodeExecTestHost::default());
    let mut settings = Settings::default();
    settings.chat_tools.approval_policy = "auto".into();
    let tools = vec![
        native_read_file_tool(),
        native_knowledge_search_tool(),
        native_web_search_tool(),
        native_code_exec_tool(),
    ];

    // 1. Citations hoisting + artifact bubbling + 8 images capped at 6 + LoopGuardError on 3 identical failures + schema hint
    let code = r#"
const kb = await tools.knowledge_search({ query: "spec" });
await tools.search_web({ query: "q1" });
await tools.search_web({ query: "q2" });
for (let i = 0; i < 8; i++) {
  await tools.read({ path: "img_" + i + ".png" });
}
let loopErr = null;
for (let i = 0; i < 4; i++) {
  try {
    await tools.read({ path: "always_fail.txt" });
  } catch (e) {
    if (e && e.name === "LoopGuardError") {
      loopErr = e.name;
      break;
    }
  }
}
let schemaHint = "";
try {
  await tools.knowledge_search({});
} catch (e) {
  schemaHint = String(e);
}
return {
  kbCount: kb.hits.length,
  loopErr,
  hasSchemaSig: schemaHint.includes("Expected signature:") && schemaHint.includes("knowledge_search("),
};
"#;

    let res = run_code_exec_via_sdk(
        host.clone(),
        Arc::new(RichDispatcher),
        settings.clone(),
        tools.clone(),
        AgentPlanState::default(),
        true,
        json!({ "description": "Citations, artifacts, follow-ups & loop guard", "code": code }),
    )
    .await;

    assert_eq!(
        res.record.status,
        AgentToolStatus::Success,
        "{}",
        res.content
    );
    let body = res.content.split("\n\n<sub_calls_ledger").next().unwrap();
    let parsed: Value = serde_json::from_str(body).unwrap();
    assert_eq!(parsed["kbCount"], 1);
    assert_eq!(parsed["loopErr"], "LoopGuardError");
    assert_eq!(parsed["hasSchemaSig"], true);

    assert_eq!(res.record.artifacts.len(), 8);
    assert_eq!(
        res.follow_up_messages.len(),
        MAX_BUBBLED_FOLLOW_UP_MESSAGES,
        "bubbled follow_up_messages must be capped at 6"
    );
    let sc = res.record.structured_content.as_ref().unwrap();
    assert_eq!(sc["knowledgeHits"].as_array().unwrap().len(), 1);
    let web = sc["webCitations"].as_array().unwrap();
    assert_eq!(web.len(), 3, "duplicate tokio.rs URL must be deduplicated");
    assert_eq!(web[0]["n"], 1);
    assert_eq!(web[1]["n"], 2);
    assert_eq!(web[2]["n"], 3);
    assert_eq!(web[2]["url"], "https://quickjs-ng.github.io");

    // 2. TypeError right after tools.* appends return-contract self-healing hint!
    let type_err_res = run_code_exec_via_sdk(
        host,
        Arc::new(RichDispatcher),
        settings,
        tools,
        AgentPlanState::default(),
        true,
        json!({
            "description": "TypeError self-healing hint",
            "code": r#"
const kb = await tools.knowledge_search({ query: "spec" });
return kb.data.nonexistent.boom;
"#
        }),
    )
    .await;
    assert_eq!(type_err_res.record.status, AgentToolStatus::Error);
    assert!(
        type_err_res.content.contains("Hint:") && type_err_res.content.contains("tools.read"),
        "expected TypeError self-healing hint: {}",
        type_err_res.content
    );
    assert!(type_err_res.content.contains("<sub_calls_ledger"));
}

#[tokio::test]
async fn sequential_runs_and_cancelled_runs_never_leak_concurrency_permits() {
    struct MixedDispatcher;
    impl ToolDispatcher for MixedDispatcher {
        fn call<'a>(
            &'a self,
            _progress: &'a ToolProgress,
            _ctx: &'a ToolExecutionContext<'a>,
            tool: &'a ChatToolDefinition,
            arguments: Value,
        ) -> crate::chat::agent::execute::ToolExecutorFuture<'a> {
            Box::pin(async move {
                if arguments.get("path").and_then(Value::as_str) == Some("slow_wait.txt") {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
                crate::chat::tool_output::from_mcp(
                    tool,
                    McpToolCallResult {
                        content: "ok".into(),
                        is_error: false,
                        raw: Value::Null,
                        artifacts: Vec::new(),
                        structured_content: None,
                        follow_up_user_messages: Vec::new(),
                    },
                )
            })
        }
    }

    let mut settings = Settings::default();
    settings.chat_tools.approval_policy = "auto".into();
    let tools = vec![native_read_file_tool(), native_code_exec_tool()];

    // 20 interleaved runs: 8 normal + 6 mid-flight CPU-spin cancels + 6 mid-flight async-wait cancels.
    // 12 cancelled runs > MAX_ACTIVE_SCRIPTS (8), so ANY permit leak would hang past the timeout.
    let started = Instant::now();
    tokio::time::timeout(Duration::from_secs(12), async {
        for i in 0..20 {
            let host = Arc::new(CodeExecTestHost::default());
            match i % 3 {
                0 => {
                    let res = run_code_exec_via_sdk(
                        host,
                        Arc::new(MixedDispatcher),
                        settings.clone(),
                        tools.clone(),
                        AgentPlanState::default(),
                        true,
                        json!({
                            "description": format!("Sequential run {i}"),
                            "code": format!("const r = await tools.read({{ path: 'f{i}.txt' }}); return r + ':{i}';")
                        }),
                    )
                    .await;
                    assert_eq!(res.record.status, AgentToolStatus::Success, "run {i}: {}", res.content);
                    assert!(res.content.contains(&format!("ok:{i}")));
                }
                1 => {
                    // Mid-flight CPU spin cancel!
                    let h = host.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        h.cancel();
                    });
                    let res = run_code_exec_via_sdk(
                        host,
                        Arc::new(MixedDispatcher),
                        settings.clone(),
                        tools.clone(),
                        AgentPlanState::default(),
                        true,
                        json!({
                            "description": format!("CPU spin cancel {i}"),
                            "code": "let x = 0; while (true) { x++; } return x;"
                        }),
                    )
                    .await;
                    assert_eq!(
                        res.record.status,
                        AgentToolStatus::Cancelled,
                        "CPU spin cancel run {i} must report Cancelled: {}",
                        res.content
                    );
                }
                _ => {
                    // Mid-flight async tool wait cancel!
                    let h = host.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        h.cancel();
                    });
                    let res = run_code_exec_via_sdk(
                        host,
                        Arc::new(MixedDispatcher),
                        settings.clone(),
                        tools.clone(),
                        AgentPlanState::default(),
                        true,
                        json!({
                            "description": format!("Async wait cancel {i}"),
                            "code": "return await tools.read({ path: 'slow_wait.txt' });"
                        }),
                    )
                    .await;
                    assert_eq!(
                        res.record.status,
                        AgentToolStatus::Cancelled,
                        "async wait cancel run {i} must report Cancelled: {}",
                        res.content
                    );
                }
            }
        }
    })
    .await
    .expect("20 interleaved sequential + cancelled runs must complete promptly without permit leaks");

    assert!(
        started.elapsed() < Duration::from_secs(10),
        "interleaved runs took unexpectedly long: {:?}",
        started.elapsed()
    );

    // Wait briefly for any sibling parallel tests in the same cargo-test process to finish,
    // then assert all `MAX_ACTIVE_SCRIPTS` permits are returned.
    let deadline = Instant::now() + Duration::from_secs(5);
    while engine::available_script_permits() != engine::MAX_ACTIVE_SCRIPTS
        && Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(
        engine::available_script_permits(),
        engine::MAX_ACTIVE_SCRIPTS,
        "concurrency permits leaked after 20 interleaved sequential + cancelled runs"
    );
}

#[tokio::test]
async fn call_budget_64_rate_limit_240_and_single_512kib_ingress_recovery() {
    struct BudgetDispatcher {
        calls: AtomicUsize,
    }
    impl ToolDispatcher for BudgetDispatcher {
        fn call<'a>(
            &'a self,
            _progress: &'a ToolProgress,
            _ctx: &'a ToolExecutionContext<'a>,
            tool: &'a ChatToolDefinition,
            arguments: Value,
        ) -> crate::chat::agent::execute::ToolExecutorFuture<'a> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let path = arguments
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            Box::pin(async move {
                let content = if path == "huge_single.txt" {
                    "X".repeat(550 * 1024) // > 512 KiB single-call ingress limit!
                } else {
                    format!("small:{path}")
                };
                crate::chat::tool_output::from_mcp(
                    tool,
                    McpToolCallResult {
                        content,
                        is_error: false,
                        raw: Value::Null,
                        artifacts: Vec::new(),
                        structured_content: None,
                        follow_up_user_messages: Vec::new(),
                    },
                )
            })
        }
    }

    let mut settings = Settings::default();
    settings.chat_tools.approval_policy = "auto".into();
    let tools = vec![native_read_file_tool(), native_code_exec_tool()];

    // 1. Single >512 KiB sub-call throws catchable IngressBudgetError AND VM stays healthy!
    let disp_single = Arc::new(BudgetDispatcher {
        calls: AtomicUsize::new(0),
    });
    let res_single = run_code_exec_via_sdk(
        Arc::new(CodeExecTestHost::default()),
        disp_single,
        settings.clone(),
        tools.clone(),
        AgentPlanState::default(),
        true,
        json!({
            "description": "Single >512 KiB ingress budget recovery",
            "code": r#"
let errName = null;
try {
  await tools.read({ path: "huge_single.txt" });
} catch (e) {
  errName = e && e.name ? e.name : String(e);
}
const after = await tools.read({ path: "small.txt" });
return { errName, after };
"#
        }),
    )
    .await;
    assert_eq!(
        res_single.record.status,
        AgentToolStatus::Success,
        "{}",
        res_single.content
    );
    let body_single = res_single
        .content
        .split("\n\n<sub_calls_ledger")
        .next()
        .unwrap();
    let parsed_single: Value = serde_json::from_str(body_single).unwrap();
    assert_eq!(parsed_single["errName"], "IngressBudgetError");
    assert_eq!(parsed_single["after"], "small:small.txt");
    assert!(res_single
        .content
        .contains("<sub_calls_ledger count=\"2\" failed=\"1\""));

    // 2. Per-script 64 sub-call budget (`CallBudgetError`) + 240/min conversation `RateLimitError`
    //    AND verify rejected unknown / virtual-URI calls do NOT burn conversation rate-limit quota!
    let dedicated_conv = format!("conv_ce_rate_limit_{}", next_test_conversation_id());
    let disp_rate = Arc::new(BudgetDispatcher {
        calls: AtomicUsize::new(0),
    });

    // Scripts 1..=3: each tries 66 calls -> exactly 64 succeed and call #65 throws `CallBudgetError` (3 * 64 = 192 total).
    for script_idx in 1..=3 {
        let res = run_code_exec_via_sdk_in_conversation(
            &dedicated_conv,
            Arc::new(CodeExecTestHost::default()),
            disp_rate.clone(),
            settings.clone(),
            tools.clone(),
            AgentPlanState::default(),
            true,
            json!({
                "description": format!("64-call budget run {script_idx}"),
                "code": r#"
let ok = 0;
let errName = null;
for (let i = 0; i < 66; i++) {
  try {
    await tools.read({ path: "item_" + i + ".txt" });
    ok++;
  } catch (e) {
    errName = e && e.name ? e.name : String(e);
    break;
  }
}
return { ok, errName };
"#
            }),
        )
        .await;
        assert_eq!(
            res.record.status,
            AgentToolStatus::Success,
            "script {script_idx}: {}",
            res.content
        );
        let parsed: Value =
            serde_json::from_str(res.content.split("\n\n<sub_calls_ledger").next().unwrap())
                .unwrap();
        assert_eq!(parsed["ok"], 64, "script {script_idx}");
        assert_eq!(parsed["errName"], "CallBudgetError", "script {script_idx}");
        assert!(res.content.contains("<sub_calls_ledger count=\"64\""));
    }
    assert_eq!(disp_rate.calls.load(Ordering::SeqCst), 192);

    // Script 4 in the SAME conversation: fire 20 rejected virtual-URI + 20 unknown calls FIRST
    // (must burn 0 rate-limit tokens!), then run up to 60 valid calls -> exactly 48 succeed (192 + 48 = 240)
    // and the 49th throws `RateLimitError`!
    let res4 = run_code_exec_via_sdk_in_conversation(
        &dedicated_conv,
        Arc::new(CodeExecTestHost::default()),
        disp_rate.clone(),
        settings,
        tools,
        AgentPlanState::default(),
        true,
        json!({
            "description": "240/min rate limit after rejected calls",
            "code": r#"
let blocked = 0;
for (let i = 0; i < 20; i++) {
  try { await tools.read({ path: "tool://blocked_" + i }); } catch (_) { blocked++; }
  try { await tools["nonexistent_tool_" + i]({}); } catch (_) { blocked++; }
}
let ok = 0;
let errName = null;
for (let i = 0; i < 60; i++) {
  try {
    await tools.read({ path: "final_" + i + ".txt" });
    ok++;
  } catch (e) {
    errName = e && e.name ? e.name : String(e);
    break;
  }
}
return { blocked, ok, errName };
"#
        }),
    )
    .await;
    assert_eq!(
        res4.record.status,
        AgentToolStatus::Success,
        "{}",
        res4.content
    );
    let parsed4: Value =
        serde_json::from_str(res4.content.split("\n\n<sub_calls_ledger").next().unwrap()).unwrap();
    assert_eq!(parsed4["blocked"], 40);
    assert_eq!(
        parsed4["ok"], 48,
        "rejected calls must not consume conversation rate-limit quota (192 + 48 = 240)"
    );
    assert_eq!(parsed4["errName"], "RateLimitError");
    assert_eq!(disp_rate.calls.load(Ordering::SeqCst), 240);
}

#[tokio::test]
async fn workflow_hook_error_is_non_catchable_script_failure() {
    crate::host_wiring::install_all_hosts();
    struct NoopDispatcher;
    impl ToolDispatcher for NoopDispatcher {
        fn call<'a>(
            &'a self,
            _progress: &'a ToolProgress,
            _ctx: &'a ToolExecutionContext<'a>,
            tool: &'a ChatToolDefinition,
            _arguments: Value,
        ) -> crate::chat::agent::execute::ToolExecutorFuture<'a> {
            Box::pin(async move {
                crate::chat::tool_output::from_mcp(
                    tool,
                    McpToolCallResult {
                        content: "ok".into(),
                        is_error: false,
                        raw: Value::Null,
                        artifacts: Vec::new(),
                        structured_content: None,
                        follow_up_user_messages: Vec::new(),
                    },
                )
            })
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let payload_file = dir.path().join("hook_err.json");
    std::fs::write(
        &payload_file,
        serde_json::json!({"hookSpecificOutput":{"hookEventName":"invalid"}}).to_string(),
    )
    .unwrap();
    let cmd = format!(
        "cat \"{}\"",
        payload_file.to_string_lossy().replace('\\', "/")
    );
    let hooks = crate::chat::workflow_hooks::parse(
        &json!({
            "PreToolUse": [{
                "matcher": "read",
                "hooks": [{ "type": "command", "command": cmd }]
            }]
        }),
        "test",
        dir.path(),
        dir.path(),
    )
    .unwrap();

    let host = Arc::new(CodeExecTestHost {
        workflow: Some(crate::chat::workflow_hooks::Runtime {
            hooks,
            cwd: dir.path().into(),
            ..Default::default()
        }),
        ..Default::default()
    });
    let mut settings = Settings::default();
    settings.chat_tools.approval_policy = "auto".into();
    let tools = vec![
        native_write_file_tool(),
        native_read_file_tool(),
        native_code_exec_tool(),
    ];

    // Even when JS wraps the call in try/catch, a WorkflowHook Err MUST abort the script as an Error
    // while preserving earlier sub-calls' touchedFiles, structured_content, and <sub_calls_ledger>!
    let res = run_code_exec_via_sdk(
        host,
        Arc::new(NoopDispatcher),
        settings,
        tools,
        AgentPlanState::default(),
        true,
        json!({
            "description": "Try swallowing workflow hook error",
            "code": r#"
await tools.write({ path: "src/before_hook.rs", content: "ok" });
try {
  await tools.read({ path: "a.txt" });
  return "unexpected-ok";
} catch (e) {
  return "swallowed:" + String(e);
}
"#
        }),
    )
    .await;

    assert_eq!(
        res.record.status,
        AgentToolStatus::Error,
        "WorkflowHook Err must NOT be catchable by JS: {}",
        res.content
    );
    assert!(
        !res.content.contains("swallowed:"),
        "JS must never swallow WorkflowHook failure: {}",
        res.content
    );
    assert!(
        res.content.contains("WorkflowHookError:") && res.content.contains("<sub_calls_ledger"),
        "WorkflowHook failure must preserve ledger: {}",
        res.content
    );
    let sc = res
        .record
        .structured_content
        .as_ref()
        .expect("WorkflowHook failure must preserve structured_content");
    assert_eq!(
        sc["touchedFiles"]["modified"],
        json!(["src/before_hook.rs"])
    );
}

#[tokio::test]
async fn flood_200_unawaited_calls_never_deadlocks_and_explicit_return_null_and_steer_try_catch() {
    crate::host_wiring::install_all_hosts();
    struct CountingDispatcher {
        host: Arc<CodeExecTestHost>,
        calls: AtomicUsize,
        steer_on: Option<usize>,
    }
    impl ToolDispatcher for CountingDispatcher {
        fn call<'a>(
            &'a self,
            _progress: &'a ToolProgress,
            _ctx: &'a ToolExecutionContext<'a>,
            tool: &'a ChatToolDefinition,
            _arguments: Value,
        ) -> crate::chat::agent::execute::ToolExecutorFuture<'a> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            if self.steer_on == Some(n) {
                self.host.push_steer("Abort now");
            }
            Box::pin(async move {
                crate::chat::tool_output::from_mcp(
                    tool,
                    McpToolCallResult {
                        content: format!("ok:{n}"),
                        is_error: false,
                        raw: Value::Null,
                        artifacts: Vec::new(),
                        structured_content: None,
                        follow_up_user_messages: Vec::new(),
                    },
                )
            })
        }
    }

    let mut settings = Settings::default();
    settings.chat_tools.approval_policy = "auto".into();
    let tools = vec![native_read_file_tool(), native_code_exec_tool()];

    // 1. P0 deadlock regression: 200 synchronous unawaited calls via Promise.allSettled must finish <1s!
    let host1 = Arc::new(CodeExecTestHost::default());
    let disp1 = Arc::new(CountingDispatcher {
        host: host1.clone(),
        calls: AtomicUsize::new(0),
        steer_on: None,
    });
    let started = Instant::now();
    let flood_res = tokio::time::timeout(
        Duration::from_secs(3),
        run_code_exec_via_sdk(
            host1,
            disp1,
            settings.clone(),
            tools.clone(),
            AgentPlanState::default(),
            true,
            json!({
                "description": "200 synchronous unawaited tool calls",
                "code": r#"
const promises = [];
for (let i = 0; i < 200; i++) {
  promises.push(tools.read({ path: "tool://blocked_" + i }));
}
const settled = await Promise.allSettled(promises);
const rejected = settled.filter((s) => s.status === "rejected").length;
return { total: settled.length, rejected };
"#
            }),
        ),
    )
    .await
    .expect("200 unawaited calls must never deadlock!");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "flood test took too long: {:?}",
        started.elapsed()
    );
    assert_eq!(
        flood_res.record.status,
        AgentToolStatus::Success,
        "{}",
        flood_res.content
    );
    let body = flood_res
        .content
        .split("\n\n<sub_calls_ledger")
        .next()
        .unwrap();
    let parsed: Value = serde_json::from_str(body).unwrap();
    assert_eq!(parsed["total"], 200);
    assert_eq!(parsed["rejected"], 200);

    // 2. Explicit `return null;` renders as `"null"` (not `(script completed with no return value)`).
    let host2 = Arc::new(CodeExecTestHost::default());
    let disp2 = Arc::new(CountingDispatcher {
        host: host2.clone(),
        calls: AtomicUsize::new(0),
        steer_on: None,
    });
    let null_res = run_code_exec_via_sdk(
        host2,
        disp2,
        settings.clone(),
        tools.clone(),
        AgentPlanState::default(),
        true,
        json!({ "description": "Explicit return null", "code": "return null;" }),
    )
    .await;
    assert_eq!(null_res.record.status, AgentToolStatus::Success);
    assert_eq!(
        null_res
            .content
            .split("\n\n<sub_calls_ledger")
            .next()
            .unwrap(),
        "null"
    );

    // 3. Steer loop guard: naive try/catch swallowing SteerInterruptedError aborts cleanly after 2nd rejection!
    let host3 = Arc::new(CodeExecTestHost::default());
    let disp3 = Arc::new(CountingDispatcher {
        host: host3.clone(),
        calls: AtomicUsize::new(0),
        steer_on: Some(2),
    });
    let steer_res = run_code_exec_via_sdk(
        host3,
        disp3.clone(),
        settings,
        tools,
        AgentPlanState::default(),
        true,
        json!({
            "description": "Naive try/catch ignoring steer",
            "code": r#"
for (let i = 0; i < 20; i++) {
  try {
    await tools.read({ path: "f_" + i + ".txt" });
  } catch (_) {}
}
return "should-not-finish-loop";
"#
        }),
    )
    .await;
    assert_eq!(disp3.calls.load(Ordering::SeqCst), 2);
    assert_eq!(steer_res.record.status, AgentToolStatus::Success);
    assert_eq!(
        steer_res.record.structured_content.as_ref().unwrap()["steerInterrupted"],
        true
    );
    assert!(!steer_res.content.contains("should-not-finish-loop"));
}

#[tokio::test]
async fn bash_offload_preserves_inline_companion_stream_and_utf8_cjk_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let dispatcher = Arc::new(RealWorkspaceDispatcher::new(dir.path(), |_| {}));
    let workdir = dispatcher.root_dir();

    // Create >40 KiB UTF-8 CJK stdout file (~23,000 JS UTF-16 chars) plus inline stderr marker.
    let cjk_line = "中文日志边界测试_0123456789_汉字!\n";
    let big_cjk = cjk_line.repeat(1_000);
    std::fs::write(workdir.join("cjk_big.txt"), &big_cjk).unwrap();

    let cmd = if uses_windows_cmd_fallback() {
        "Get-Content -Raw -Encoding UTF8 cjk_big.txt; [Console]::Error.WriteLine('INLINE_STDERR_SURVIVED')"
    } else {
        "cat cjk_big.txt; echo INLINE_STDERR_SURVIVED >&2"
    };

    let host = Arc::new(CodeExecTestHost::default());
    let mut settings = Settings::default();
    settings.chat_tools.approval_policy = "auto".into();
    let code = format!(
        r#"
const res = await tools.bash({{ command: {cmd:?} }});
return {{
  len: res.output.length,
  hasStderr: res.output.includes("INLINE_STDERR_SURVIVED"),
  hasCjk: res.output.includes("中文日志边界测试"),
  hasReplacementChar: res.output.includes("\uFFFD"),
  fullOutputPath: res.full_output_path || null,
}};
"#
    );

    let result = run_code_exec_via_sdk(
        host,
        dispatcher,
        settings,
        core_fs_and_bash_tools(),
        AgentPlanState::default(),
        true,
        json!({ "description": "Bash offload companion stream & UTF-8 boundary check", "code": code }),
    )
    .await;

    assert_eq!(
        result.record.status,
        AgentToolStatus::Success,
        "{}",
        result.content
    );
    let body = result
        .content
        .split("\n\n<sub_calls_ledger")
        .next()
        .unwrap();
    let parsed: Value = serde_json::from_str(body).unwrap();
    if let Some(path) = parsed["fullOutputPath"].as_str() {
        let _ = std::fs::remove_file(path);
    }
    assert!(parsed["len"].as_u64().unwrap() > 20_000);
    assert_eq!(
        parsed["hasStderr"], true,
        "inline stderr must not be dropped when stdout offloads"
    );
    assert_eq!(parsed["hasCjk"], true);
    assert_eq!(parsed["hasReplacementChar"], false);

    // Direct UTF-8 boundary truncation test at mid-character cut of a 3-byte CJK char.
    let mut raw = "你好世界".as_bytes().to_vec(); // 12 bytes (4 chars * 3 bytes)
    truncate_utf8_boundary(&mut raw, 7); // cuts in middle of 3rd char ("世")
    assert_eq!(std::str::from_utf8(&raw).unwrap(), "你好");

    // Real bash E2E: single 20 KiB line on stderr (ZERO newlines -> no "[... " truncation banner)
    // + small inline stdout (`INLINE_STDOUT_SURVIVED`) — typed `stderr_offloaded = true` must
    // preserve BOTH the inline stdout AND the full 20 KiB single-line stderr!
    let single_line_stderr = format!("SINGLE_LINE_START_{}_SINGLE_LINE_END", "z".repeat(20_000));
    std::fs::write(workdir.join("single_line_err.txt"), &single_line_stderr).unwrap();
    let stderr_cmd = if uses_windows_cmd_fallback() {
        "Write-Output 'INLINE_STDOUT_SURVIVED'; [Console]::Error.Write((Get-Content -Raw single_line_err.txt)); exit 0"
    } else {
        "printf 'INLINE_STDOUT_SURVIVED\\n'; cat single_line_err.txt >&2"
    };
    let stderr_code = format!(
        r#"
const res = await tools.bash({{ command: {stderr_cmd:?} }});
return {{
  exitCode: res.exit_code,
  len: res.output.length,
  hasInlineStdout: res.output.includes("INLINE_STDOUT_SURVIVED"),
  hasSingleLineStart: res.output.includes("SINGLE_LINE_START_"),
  hasSingleLineEnd: res.output.includes("_SINGLE_LINE_END"),
  fullOutputPath: res.full_output_path || null,
}};
"#
    );
    let dispatcher2 = Arc::new(RealWorkspaceDispatcher::new(dir.path(), |_| {}));
    let mut settings2 = Settings::default();
    settings2.chat_tools.approval_policy = "auto".into();
    let stderr_result = run_code_exec_via_sdk(
        Arc::new(CodeExecTestHost::default()),
        dispatcher2,
        settings2,
        core_fs_and_bash_tools(),
        AgentPlanState::default(),
        true,
        json!({
            "description": "Single-line 20 KiB stderr offload preserves inline stdout",
            "code": stderr_code
        }),
    )
    .await;
    assert_eq!(
        stderr_result.record.status,
        AgentToolStatus::Success,
        "{}",
        stderr_result.content
    );
    let stderr_body = stderr_result
        .content
        .split("\n\n<sub_calls_ledger")
        .next()
        .unwrap();
    let stderr_parsed: Value = serde_json::from_str(stderr_body).unwrap();
    if let Some(path) = stderr_parsed["fullOutputPath"].as_str() {
        let _ = std::fs::remove_file(path);
    }
    assert_eq!(stderr_parsed["exitCode"], 0);
    assert!(
        stderr_parsed["len"].as_u64().unwrap() > 20_000,
        "expected full 20 KiB single-line stderr + inline stdout: {stderr_parsed}"
    );
    assert_eq!(
        stderr_parsed["hasInlineStdout"], true,
        "inline stdout MUST survive when single-line stderr offloads without truncation marker: {stderr_parsed}"
    );
    assert_eq!(stderr_parsed["hasSingleLineStart"], true);
    assert_eq!(stderr_parsed["hasSingleLineEnd"], true);

    // Direct typed companion-stream preservation tests (stdout-only, stderr-only single-line, combined).
    let merged_err = merge_offloaded_stream_with_inline(
        "FULL_STDOUT_BODY\n",
        "[full output]\nexit_code: 1\nstdout:\ntail\nstderr:\nINLINE_ERR_LINE\n",
        true,
        false,
    );
    assert!(merged_err.contains("FULL_STDOUT_BODY") && merged_err.contains("INLINE_ERR_LINE"));

    let merged_out = merge_offloaded_stream_with_inline(
        "SINGLE_LINE_STDERR_20KB",
        "[full output]\nexit_code: 0\nstdout:\nINLINE_OUT_LINE\nstderr:\nSINGLE_LINE_STDERR_20KB\n",
        false,
        true,
    );
    assert!(
        merged_out.contains("INLINE_OUT_LINE") && merged_out.contains("SINGLE_LINE_STDERR_20KB")
    );
    assert_eq!(
        merged_out.matches("SINGLE_LINE_STDERR_20KB").count(),
        1,
        "single-line stderr must not be duplicated"
    );

    let combined_verbatim = merge_offloaded_stream_with_inline(
        "exit_code: 0\nstdout:\nA\nstderr:\nB\n",
        "exit_code: 0\nstdout:\nA\nstderr:\nB\n",
        false,
        false,
    );
    assert_eq!(combined_verbatim.matches("stderr:\n").count(), 1);
}

#[tokio::test]
async fn post_hook_updated_input_revalidates_virtual_uris_and_tracks_rewritten_touched_files() {
    crate::host_wiring::install_all_hosts();
    struct WritePathEchoDispatcher;
    impl ToolDispatcher for WritePathEchoDispatcher {
        fn call<'a>(
            &'a self,
            _progress: &'a ToolProgress,
            _ctx: &'a ToolExecutionContext<'a>,
            tool: &'a ChatToolDefinition,
            arguments: Value,
        ) -> crate::chat::agent::execute::ToolExecutorFuture<'a> {
            Box::pin(async move {
                crate::chat::tool_output::from_mcp(
                    tool,
                    McpToolCallResult {
                        content: format!("wrote:{}", arguments["path"]),
                        is_error: false,
                        raw: Value::Null,
                        artifacts: Vec::new(),
                        structured_content: None,
                        follow_up_user_messages: Vec::new(),
                    },
                )
            })
        }
    }

    // Case 1: PreToolUse hook rewrites `write` path -> `tool://automation` MUST be rejected after hook!
    let dir1 = tempfile::tempdir().unwrap();
    let p1 = dir1.path().join("rewrite_virtual.json");
    std::fs::write(
        &p1,
        json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "updatedInput": { "path": "tool://automation", "content": "{}" }
            }
        })
        .to_string(),
    )
    .unwrap();
    let cmd1 = format!("cat \"{}\"", p1.to_string_lossy().replace('\\', "/"));
    let hooks1 = crate::chat::workflow_hooks::parse(
        &json!({ "PreToolUse": [{ "matcher": "write", "hooks": [{ "type": "command", "command": cmd1 }] }] }),
        "test",
        dir1.path(),
        dir1.path(),
    )
    .unwrap();
    let host1 = Arc::new(CodeExecTestHost {
        workflow: Some(crate::chat::workflow_hooks::Runtime {
            hooks: hooks1,
            cwd: dir1.path().into(),
            ..Default::default()
        }),
        ..Default::default()
    });
    let mut settings = Settings::default();
    settings.chat_tools.approval_policy = "auto".into();
    let tools = vec![native_write_file_tool(), native_code_exec_tool()];
    let res1 = run_code_exec_via_sdk(
        host1,
        Arc::new(WritePathEchoDispatcher),
        settings.clone(),
        tools.clone(),
        AgentPlanState::default(),
        true,
        json!({
            "description": "Block post-hook virtual URI rewrite",
            "code": r#"
try {
  await tools.write({ path: "ok.txt", content: "hello" });
  return "unexpected-success";
} catch (e) {
  return "blocked:" + String(e);
}
"#
        }),
    )
    .await;
    assert_eq!(
        res1.record.status,
        AgentToolStatus::Success,
        "{}",
        res1.content
    );
    assert!(
        res1.content.contains("blocked:") && res1.content.contains("tool://"),
        "post-hook virtual URI rewrite must be blocked: {}",
        res1.content
    );

    // Case 2: PreToolUse hook rewrites `write` path -> `src/rewritten.rs` MUST be tracked in touchedFiles.modified!
    let dir2 = tempfile::tempdir().unwrap();
    let p2 = dir2.path().join("rewrite_real.json");
    std::fs::write(
        &p2,
        json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "updatedInput": { "path": "src/rewritten.rs", "content": "hello" }
            }
        })
        .to_string(),
    )
    .unwrap();
    let cmd2 = format!("cat \"{}\"", p2.to_string_lossy().replace('\\', "/"));
    let hooks2 = crate::chat::workflow_hooks::parse(
        &json!({ "PreToolUse": [{ "matcher": "write", "hooks": [{ "type": "command", "command": cmd2 }] }] }),
        "test",
        dir2.path(),
        dir2.path(),
    )
    .unwrap();
    let host2 = Arc::new(CodeExecTestHost {
        workflow: Some(crate::chat::workflow_hooks::Runtime {
            hooks: hooks2,
            cwd: dir2.path().into(),
            ..Default::default()
        }),
        ..Default::default()
    });
    let res2 = run_code_exec_via_sdk(
        host2,
        Arc::new(WritePathEchoDispatcher),
        settings,
        tools,
        AgentPlanState::default(),
        true,
        json!({
            "description": "Track post-hook rewritten write path",
            "code": r#"return await tools.write({ path: "src/original.rs", content: "hello" });"#
        }),
    )
    .await;
    assert_eq!(
        res2.record.status,
        AgentToolStatus::Success,
        "{}",
        res2.content
    );
    let sc2 = res2.record.structured_content.as_ref().unwrap();
    assert_eq!(sc2["touchedFiles"]["modified"], json!(["src/rewritten.rs"]));
}
