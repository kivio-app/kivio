use super::content::{AgentToolCall, AgentToolStatus};
use super::error::AgentFailure;
use super::history::RuntimeMessage;
use super::host::ToolDispatchCheckpoint;
use crate::model::{FinishKind, MessagePart, ModelMessage, ModelRole};
use std::sync::Arc;

use crate::model::PendingToolCall;

use crate::tools::ToolDefinition;

use super::execute::{
    execute_tool_call, invalid_tool_arguments_record, match_tool_call, pending_tool_record,
    unknown_tool_record, ToolExecutionContext, ToolExecutor,
};
use super::finalize::cancelled_tool_round_run_result;
use super::loop_::{LoopEnv, RunState};
use super::planning::PlannedToolRound;
use super::types::AgentRunResult;

/// Maximum number of eligible tool calls executed concurrently in one batch.
pub(crate) const MAX_PARALLEL_TOOL_CALLS_PER_ROUND: usize = 12;

const DOOM_LOOP_WARN_STREAK: u32 = 3;
const DOOM_LOOP_HALT_STREAK: u32 = 4;
const EDIT_FAIL_WARN_STREAK: u32 = 3;
const EDIT_FAIL_HALT_STREAK: u32 = 5;

/// Tracks consecutive identical failing/no-op tool calls and same-file edit thrashing.
#[derive(Debug, Default, Clone)]
pub struct LoopDetector {
    last_signature: Option<(String, String)>,
    identical_error_streak: u32,
    identical_coding_streak: u32,
    last_failed_edit_path: Option<String>,
    failed_edit_streak: u32,
}

pub(crate) enum DoomCheck {
    Allow,
    CircuitBreak(String),
    Halt,
}

impl LoopDetector {
    fn canonical_signature(tool_name: &str, args: &serde_json::Value) -> (String, String) {
        (
            tool_name.to_string(),
            serde_json::to_string(args).unwrap_or_default(),
        )
    }

    fn is_coding_tool(name: &str) -> bool {
        matches!(
            name,
            "read"
                | "read_file"
                | "write"
                | "write_file"
                | "edit"
                | "edit_file"
                | "bash"
                | "run_command"
                | "grep"
                | "glob"
                | "web_fetch"
                | "web_search"
        )
    }

    fn normalize_path_token(raw: &str) -> String {
        let s = raw.trim().replace('\\', "/");
        let s = s.strip_prefix("./").unwrap_or(&s);
        if cfg!(windows) {
            s.to_ascii_lowercase()
        } else {
            s.to_string()
        }
    }

    fn target_paths(args: &serde_json::Value) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(p) = args
            .get("path")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            out.push(Self::normalize_path_token(p));
        }
        if let Some(arr) = args.get("paths").and_then(serde_json::Value::as_array) {
            for item in arr.iter().filter_map(serde_json::Value::as_str) {
                if !item.trim().is_empty() {
                    out.push(Self::normalize_path_token(item));
                }
            }
        }
        out
    }

    pub(crate) fn preflight(&self, tool_name: &str, args: &serde_json::Value) -> DoomCheck {
        let sig = Self::canonical_signature(tool_name, args);
        if self.last_signature.as_ref() == Some(&sig) {
            let streak = self
                .identical_error_streak
                .max(self.identical_coding_streak)
                + 1;
            if streak >= DOOM_LOOP_HALT_STREAK {
                return DoomCheck::Halt;
            }
            if streak == DOOM_LOOP_WARN_STREAK {
                return DoomCheck::CircuitBreak(format!(
                    "CIRCUIT BREAKER: Tool `{tool_name}` was called {streak} consecutive times with identical arguments. \
                     Stop repeating this identical call; inspect previous outputs/errors or try a different approach."
                ));
            }
        }
        if matches!(tool_name, "edit" | "edit_file") {
            if let Some(path) = args
                .get("path")
                .and_then(serde_json::Value::as_str)
                .map(Self::normalize_path_token)
            {
                if self.last_failed_edit_path.as_deref() == Some(path.as_str()) {
                    let next = self.failed_edit_streak + 1;
                    if next >= EDIT_FAIL_HALT_STREAK {
                        return DoomCheck::Halt;
                    }
                }
            }
        }
        DoomCheck::Allow
    }

    pub(crate) fn observe(
        &mut self,
        tool_name: &str,
        args: &serde_json::Value,
        succeeded: bool,
        error_text: Option<&str>,
    ) -> Option<String> {
        let sig = Self::canonical_signature(tool_name, args);
        if self.last_signature.as_ref() == Some(&sig) {
            if !succeeded {
                self.identical_error_streak = self.identical_error_streak.saturating_add(1);
            } else {
                self.identical_error_streak = 0;
            }
            if Self::is_coding_tool(tool_name) {
                self.identical_coding_streak = self.identical_coding_streak.saturating_add(1);
            } else {
                self.identical_coding_streak = 0;
            }
        } else {
            self.last_signature = Some(sig);
            self.identical_error_streak = u32::from(!succeeded);
            self.identical_coding_streak = u32::from(Self::is_coding_tool(tool_name));
        }

        if matches!(tool_name, "read" | "read_file") && succeeded {
            let read_paths = Self::target_paths(args);
            if self
                .last_failed_edit_path
                .as_ref()
                .is_some_and(|failed| read_paths.iter().any(|p| p == failed))
            {
                self.last_failed_edit_path = None;
                self.failed_edit_streak = 0;
            }
            return None;
        }
        if matches!(tool_name, "edit" | "edit_file") {
            let raw_path = args.get("path").and_then(serde_json::Value::as_str);
            let norm_path = raw_path.map(Self::normalize_path_token);
            if succeeded {
                if self.last_failed_edit_path == norm_path {
                    self.last_failed_edit_path = None;
                    self.failed_edit_streak = 0;
                }
            } else if let (Some(raw_p), Some(norm_p)) = (raw_path, norm_path) {
                if self.last_failed_edit_path.as_deref() == Some(norm_p.as_str()) {
                    self.failed_edit_streak = self.failed_edit_streak.saturating_add(1);
                } else {
                    self.last_failed_edit_path = Some(norm_p);
                    self.failed_edit_streak = 1;
                }
                if self.failed_edit_streak == EDIT_FAIL_WARN_STREAK
                    && !error_text.unwrap_or("").starts_with("CIRCUIT BREAKER:")
                {
                    return Some(format!(
                        "\n\nCIRCUIT BREAKER: {EDIT_FAIL_WARN_STREAK} consecutive failed edits on `{raw_p}`. \
                         Call `read` around the target lines of `{raw_p}` before attempting another `edit`."
                    ));
                }
            }
        }
        None
    }
}

pub(crate) enum ToolRoundOutcome {
    /// The round completed; the skeleton continues to the next planning round.
    Continue,
    Failed(AgentFailure),
    /// The round was cancelled mid-flight; done("cancelled") was emitted and a
    /// final result built. The skeleton returns it.
    Cancelled(AgentRunResult),
}

pub(crate) async fn run_tool_round(
    env: &LoopEnv<'_>,
    state: &mut RunState,
    round: u32,
    planned: PlannedToolRound,
) -> ToolRoundOutcome {
    let drafts = planned.drafts;
    let config = env.config;
    let host = env.host;
    let assistant_message = RuntimeMessage::model(planned.message);
    state.history.push(assistant_message.clone());
    state.runtime_len_at_last_call = state.history.context().len();
    state.generated_api_messages.push(assistant_message);
    let mut task_records = planned.tool_calls.iter().filter_map(|call| {
        let tool = match_tool_call(&state.tools, &call.function_name)?;
        if call.arguments_parse_error.is_some() {
            return None;
        }
        let (resolved_tool, resolved_call) =
            env.executor.resolve_tool_call(tool, call.clone()).ok()?;
        resolved_tool
            .checkpoint_before_dispatch
            .then(|| pending_tool_record(&resolved_tool, &resolved_call, round))
    });
    if let Some(first) = task_records
        .next()
        .filter(|_| planned.finish_kind != Some(FinishKind::Length))
    {
        let mut records = state.tool_records.clone();
        records.push(first);
        records.extend(task_records);
        let checkpoint = ToolDispatchCheckpoint {
            conversation_id: &config.conversation_id,
            message_id: &config.message_id,
            tool_records: &records,
            segments: state.segment_builder.segments(),
            completed_messages: &state.generated_api_messages
                [..state.generated_api_messages.len() - 1],
            history: &state.history,
        };
        if let Err(error) = host.checkpoint_tool_dispatch(checkpoint).await {
            drafts.disable_speculation();
            let message = format!("Could not save the tool dispatch checkpoint: {error}");
            for call in &planned.tool_calls {
                let record = match match_tool_call(&state.tools, &call.function_name) {
                    Some(tool) => invalid_tool_arguments_record(call, tool, round, message.clone()),
                    None => unknown_tool_record(call, round, message.clone()),
                };
                host.tool_updated(&record);
                state.tool_records.push(record);
                let result = RuntimeMessage::model(tool_error_message(call.id.clone(), &message));
                state.history.push(result.clone());
                state.generated_api_messages.push(result);
            }
            return ToolRoundOutcome::Failed(AgentFailure::host("checkpoint_tool_dispatch")(
                message,
            ));
        }
    }
    let round_result = execute_tool_round_with_detector(
        host,
        env.executor,
        ToolRoundContext {
            conversation_id: &config.conversation_id,
            run_id: &config.run_id,
            message_id: &config.message_id,
            generation: config.generation,
            round,
            finish_reason: planned.finish_kind,
        },
        &state.tools,
        &state.blocked_tool_calls,
        planned.tool_calls,
        Some(&mut state.loop_detector),
    )
    .await;
    let round_cancelled = round_result.cancelled;
    let responses = round_result
        .response_messages
        .into_iter()
        .map(|response| {
            let mut message = RuntimeMessage::model(response);
            if message.role() != Some(ModelRole::Tool) {
                message.source.insert("_tool_follow_up".into(), true.into());
            }
            message
        })
        .collect::<Vec<_>>();
    state.history.extend(responses.iter().cloned());
    state.generated_api_messages.extend(responses);
    state.tool_records.extend(round_result.tool_records);
    if let Some(failure) = round_result.failure {
        return ToolRoundOutcome::Failed(failure);
    }
    if round_cancelled {
        return ToolRoundOutcome::Cancelled(cancelled_tool_round_run_result(
            &state.planning_reasoning_parts,
            std::mem::take(&mut state.tool_records),
            std::mem::take(&mut state.segment_builder).all(),
            std::mem::take(&mut state.generated_api_messages),
        ));
    }
    ToolRoundOutcome::Continue
}

pub struct ToolRoundContext<'a> {
    pub conversation_id: &'a str,
    pub run_id: &'a str,
    pub message_id: &'a str,
    pub generation: u64,
    pub round: u32,
    pub finish_reason: Option<FinishKind>,
}

pub struct ToolRoundResult {
    pub response_messages: Vec<ModelMessage>,
    pub tool_records: Vec<AgentToolCall>,
    pub cancelled: bool,
    pub failure: Option<AgentFailure>,
}

struct ToolExecutionResult {
    response_message: ModelMessage,
    record: Option<AgentToolCall>,
    cancelled: bool,
    follow_up_messages: Vec<ModelMessage>,
    failure: Option<AgentFailure>,
}

#[derive(Default)]
struct ToolMessages {
    results: Vec<ModelMessage>,
    follow_ups: Vec<ModelMessage>,
    failure: Option<AgentFailure>,
}

impl ToolMessages {
    fn finish(mut self) -> Vec<ModelMessage> {
        self.results.append(&mut self.follow_ups);
        self.results
    }
}

struct ExecutableToolCall {
    call: PendingToolCall,
    tool: ToolDefinition,
}

pub fn visible_tool_segment_calls(
    executor: &Arc<dyn ToolExecutor>,
    tools: &[ToolDefinition],
    blocked_tool_calls: &[ToolDefinition],
    tool_calls: &[PendingToolCall],
) -> Vec<PendingToolCall> {
    tool_calls
        .iter()
        .filter(|call| {
            match_tool_call(tools, &call.function_name).is_some()
                || match_tool_call(blocked_tool_calls, &call.function_name).is_some()
                || executor.unknown_feedback(&call.function_name).is_none()
        })
        .cloned()
        .collect()
}

pub async fn execute_tool_round(
    host: &super::context::AgentContext<'_>,
    executor: &Arc<dyn ToolExecutor>,
    ctx: ToolRoundContext<'_>,
    tools: &[ToolDefinition],
    blocked_tool_calls: &[ToolDefinition],
    tool_calls: Vec<PendingToolCall>,
) -> ToolRoundResult {
    execute_tool_round_with_detector(
        host,
        executor,
        ctx,
        tools,
        blocked_tool_calls,
        tool_calls,
        None,
    )
    .await
}

pub(crate) async fn execute_tool_round_with_detector(
    host: &super::context::AgentContext<'_>,
    executor: &Arc<dyn ToolExecutor>,
    ctx: ToolRoundContext<'_>,
    tools: &[ToolDefinition],
    blocked_tool_calls: &[ToolDefinition],
    tool_calls: Vec<PendingToolCall>,
    mut loop_detector: Option<&mut LoopDetector>,
) -> ToolRoundResult {
    // 对齐 pi `failToolCallsFromTruncatedMessage`：finish_reason=="length" 说明整条响应
    // 在 max_output_tokens 处被拦腰截断——流式工具参数经 salvage 收尾后完全可能「JSON 合法
    // 但语义残缺」（写文件只写了半个 content、编辑少了半条 edit），逐个看解析是否成功不可靠。
    // 整批作废、一个都不执行，让模型带着完整参数重发。
    if ctx.finish_reason == Some(FinishKind::Length) && !tool_calls.is_empty() {
        let mut response_messages = ToolMessages::default();
        let mut tool_records = Vec::new();
        for tool_call in tool_calls {
            let result = truncated_tool_call_result(host, &ctx, tools, tool_call);
            push_tool_execution_result(result, &mut response_messages, &mut tool_records);
        }
        return ToolRoundResult {
            response_messages: response_messages.finish(),
            tool_records,
            cancelled: false,
            failure: None,
        };
    }

    let mut response_messages = ToolMessages::default();
    let mut tool_records = Vec::new();
    let mut parallel_batch: Vec<ExecutableToolCall> = Vec::new();
    let mut stopped = false;

    let mut tool_calls = tool_calls.into_iter();
    while let Some(tool_call) = tool_calls.next() {
        let Some(declared_tool) = match_tool_call(tools, &tool_call.function_name) else {
            if flush_parallel_batch(
                &mut parallel_batch,
                &mut response_messages,
                &mut tool_records,
                host,
                executor,
                &ctx,
                loop_detector.as_deref_mut(),
            )
            .await
            {
                stopped = true;
                push_cancelled_tool_call(
                    host,
                    &ctx,
                    tools,
                    tool_call,
                    &mut response_messages,
                    &mut tool_records,
                );
                push_cancelled_tool_calls(
                    host,
                    &ctx,
                    tools,
                    tool_calls,
                    &mut response_messages,
                    &mut tool_records,
                );
                break;
            }
            let result = unknown_or_disabled_tool_result(
                host,
                executor,
                &ctx,
                tools,
                blocked_tool_calls,
                tool_call,
            );
            push_tool_execution_result(result, &mut response_messages, &mut tool_records);
            continue;
        };

        if let Some(error) = tool_call.arguments_parse_error.clone() {
            if flush_parallel_batch(
                &mut parallel_batch,
                &mut response_messages,
                &mut tool_records,
                host,
                executor,
                &ctx,
                loop_detector.as_deref_mut(),
            )
            .await
            {
                stopped = true;
                push_cancelled_tool_call(
                    host,
                    &ctx,
                    tools,
                    tool_call,
                    &mut response_messages,
                    &mut tool_records,
                );
                push_cancelled_tool_calls(
                    host,
                    &ctx,
                    tools,
                    tool_calls,
                    &mut response_messages,
                    &mut tool_records,
                );
                break;
            }
            let result =
                invalid_tool_arguments_result(host, &ctx, &tool_call, declared_tool, error);
            push_tool_execution_result(result, &mut response_messages, &mut tool_records);
            continue;
        }

        // Resolve virtual tool protocols (e.g. `write tool://<name>`) before batching so
        // `parallel_safe` follows the target tool's metadata rather than the transport's.
        let (resolved_tool, resolved_call) =
            match executor.resolve_tool_call(declared_tool, tool_call.clone()) {
                Ok(pair) => pair,
                Err(_) => (declared_tool.clone(), tool_call),
            };

        // Flush pending parallel calls before running `preflight` if this coding call duplicates an
        // in-batch signature so duplicate parallel coding calls cannot bypass streak circuit breaking,
        // while preserving full batch concurrency for generic/custom parallel-safe tools.
        if LoopDetector::is_coding_tool(&resolved_tool.label.name) && !parallel_batch.is_empty() {
            let incoming_sig = LoopDetector::canonical_signature(
                &resolved_tool.label.name,
                &resolved_call.arguments,
            );
            let duplicates_in_flight = parallel_batch.iter().any(|queued| {
                LoopDetector::canonical_signature(&queued.tool.label.name, &queued.call.arguments)
                    == incoming_sig
            });
            if duplicates_in_flight
                && flush_parallel_batch(
                    &mut parallel_batch,
                    &mut response_messages,
                    &mut tool_records,
                    host,
                    executor,
                    &ctx,
                    loop_detector.as_deref_mut(),
                )
                .await
            {
                stopped = true;
                push_cancelled_tool_call(
                    host,
                    &ctx,
                    tools,
                    resolved_call,
                    &mut response_messages,
                    &mut tool_records,
                );
                push_cancelled_tool_calls(
                    host,
                    &ctx,
                    tools,
                    tool_calls,
                    &mut response_messages,
                    &mut tool_records,
                );
                break;
            }
        }

        let preflight = loop_detector
            .as_deref()
            .map(|detector| detector.preflight(&resolved_tool.label.name, &resolved_call.arguments))
            .unwrap_or(DoomCheck::Allow);
        match preflight {
            DoomCheck::Allow => {}
            DoomCheck::CircuitBreak(reason) => {
                if flush_parallel_batch(
                    &mut parallel_batch,
                    &mut response_messages,
                    &mut tool_records,
                    host,
                    executor,
                    &ctx,
                    loop_detector.as_deref_mut(),
                )
                .await
                {
                    stopped = true;
                    push_cancelled_tool_call(
                        host,
                        &ctx,
                        tools,
                        resolved_call,
                        &mut response_messages,
                        &mut tool_records,
                    );
                    push_cancelled_tool_calls(
                        host,
                        &ctx,
                        tools,
                        tool_calls,
                        &mut response_messages,
                        &mut tool_records,
                    );
                    break;
                }
                if let Some(detector) = loop_detector.as_deref_mut() {
                    detector.observe(
                        &resolved_tool.label.name,
                        &resolved_call.arguments,
                        false,
                        Some(&reason),
                    );
                }
                let record =
                    skipped_tool_record(&ctx, &resolved_call, &resolved_tool, reason.clone());
                host.tool_updated(&record);
                let result = ToolExecutionResult {
                    response_message: tool_error_message(resolved_call.id, &reason),
                    record: Some(record),
                    cancelled: false,
                    follow_up_messages: Vec::new(),
                    failure: None,
                };
                push_tool_execution_result(result, &mut response_messages, &mut tool_records);
                continue;
            }
            DoomCheck::Halt => {
                let _ = flush_parallel_batch(
                    &mut parallel_batch,
                    &mut response_messages,
                    &mut tool_records,
                    host,
                    executor,
                    &ctx,
                    loop_detector.as_deref_mut(),
                )
                .await;
                let failure = AgentFailure::LimitExceeded {
                    limit: super::error::RunLimit::DoomLoop,
                };
                response_messages.failure = Some(failure);
                let first = not_executed_tool_result(
                    host,
                    &ctx,
                    &resolved_call,
                    Some(&resolved_tool),
                    response_messages.failure.as_ref(),
                );
                push_tool_execution_result(first, &mut response_messages, &mut tool_records);
                for rest in tool_calls {
                    let rest_tool = match_tool_call(tools, &rest.function_name);
                    let item = not_executed_tool_result(
                        host,
                        &ctx,
                        &rest,
                        rest_tool,
                        response_messages.failure.as_ref(),
                    );
                    push_tool_execution_result(item, &mut response_messages, &mut tool_records);
                }
                stopped = true;
                break;
            }
        }

        if resolved_tool.parallel_safe {
            parallel_batch.push(ExecutableToolCall {
                call: resolved_call,
                tool: resolved_tool,
            });
            if parallel_batch.len() >= MAX_PARALLEL_TOOL_CALLS_PER_ROUND {
                if flush_parallel_batch(
                    &mut parallel_batch,
                    &mut response_messages,
                    &mut tool_records,
                    host,
                    executor,
                    &ctx,
                    loop_detector.as_deref_mut(),
                )
                .await
                {
                    stopped = true;
                    push_cancelled_tool_calls(
                        host,
                        &ctx,
                        tools,
                        tool_calls,
                        &mut response_messages,
                        &mut tool_records,
                    );
                    break;
                }
            }
            continue;
        }

        if flush_parallel_batch(
            &mut parallel_batch,
            &mut response_messages,
            &mut tool_records,
            host,
            executor,
            &ctx,
            loop_detector.as_deref_mut(),
        )
        .await
        {
            stopped = true;
            push_cancelled_tool_call(
                host,
                &ctx,
                tools,
                resolved_call,
                &mut response_messages,
                &mut tool_records,
            );
            push_cancelled_tool_calls(
                host,
                &ctx,
                tools,
                tool_calls,
                &mut response_messages,
                &mut tool_records,
            );
            break;
        }
        let call_args_snapshot = resolved_call.arguments.clone();
        let call_tool_name = resolved_tool.label.name.clone();
        let mut result =
            execute_serial_tool_call(host, executor, &ctx, &resolved_tool, resolved_call).await;
        if let Some(detector) = loop_detector.as_deref_mut() {
            let succeeded = result
                .record
                .as_ref()
                .is_some_and(|r| matches!(r.status, AgentToolStatus::Success));
            let err_ref = result.record.as_ref().and_then(|r| r.error.as_deref());
            if let Some(extra_notice) =
                detector.observe(&call_tool_name, &call_args_snapshot, succeeded, err_ref)
            {
                if let Some(MessagePart::ToolResult { content, .. }) =
                    result.response_message.content.first_mut()
                {
                    content.push_str(&extra_notice);
                }
            }
        }
        if push_tool_execution_result(result, &mut response_messages, &mut tool_records) {
            stopped = true;
            push_cancelled_tool_calls(
                host,
                &ctx,
                tools,
                tool_calls,
                &mut response_messages,
                &mut tool_records,
            );
            break;
        }
    }

    if !stopped {
        stopped = flush_parallel_batch(
            &mut parallel_batch,
            &mut response_messages,
            &mut tool_records,
            host,
            executor,
            &ctx,
            loop_detector.as_deref_mut(),
        )
        .await;
    }

    let failure = response_messages.failure.take();
    ToolRoundResult {
        response_messages: response_messages.finish(),
        tool_records,
        cancelled: stopped && failure.is_none(),
        failure,
    }
}

fn push_tool_execution_result(
    result: ToolExecutionResult,
    response_messages: &mut ToolMessages,
    tool_records: &mut Vec<AgentToolCall>,
) -> bool {
    let cancelled = result.cancelled;
    if response_messages.failure.is_none() {
        response_messages.failure = result.failure;
    }
    let stopped = cancelled || response_messages.failure.is_some();
    if let Some(record) = result.record {
        tool_records.push(record);
    }
    response_messages.results.push(result.response_message);
    response_messages
        .follow_ups
        .extend(result.follow_up_messages);
    stopped
}

async fn flush_parallel_batch(
    batch: &mut Vec<ExecutableToolCall>,
    response_messages: &mut ToolMessages,
    tool_records: &mut Vec<AgentToolCall>,
    host: &super::context::AgentContext<'_>,
    executor: &Arc<dyn ToolExecutor>,
    ctx: &ToolRoundContext<'_>,
    mut loop_detector: Option<&mut LoopDetector>,
) -> bool {
    if batch.is_empty() {
        return false;
    }

    let mut stopped = false;
    while !batch.is_empty() {
        let limit = batch.len().min(MAX_PARALLEL_TOOL_CALLS_PER_ROUND);
        let mut chunk = batch.drain(..limit).collect::<Vec<_>>();
        let results = execute_parallel_chunk(host, executor, ctx, &mut chunk).await;
        for (item, mut result) in chunk.iter().zip(results) {
            if let Some(detector) = loop_detector.as_deref_mut() {
                let succeeded = result
                    .record
                    .as_ref()
                    .is_some_and(|r| matches!(r.status, AgentToolStatus::Success));
                let err_ref = result.record.as_ref().and_then(|r| r.error.as_deref());
                if let Some(extra_notice) = detector.observe(
                    &item.tool.label.name,
                    &item.call.arguments,
                    succeeded,
                    err_ref,
                ) {
                    if let Some(MessagePart::ToolResult { content, .. }) =
                        result.response_message.content.first_mut()
                    {
                        content.push_str(&extra_notice);
                    }
                }
            }
            stopped |= push_tool_execution_result(result, response_messages, tool_records);
        }
        if stopped {
            for item in batch.drain(..) {
                let result = not_executed_tool_result(
                    host,
                    ctx,
                    &item.call,
                    Some(&item.tool),
                    response_messages.failure.as_ref(),
                );
                push_tool_execution_result(result, response_messages, tool_records);
            }
            break;
        }
    }
    stopped
}

async fn execute_parallel_chunk(
    host: &super::context::AgentContext<'_>,
    executor: &Arc<dyn ToolExecutor>,
    ctx: &ToolRoundContext<'_>,
    chunk: &mut [ExecutableToolCall],
) -> Vec<ToolExecutionResult> {
    // join_all preserves input order and drives the whole chunk concurrently,
    // so the batch width can be anything up to MAX_PARALLEL_TOOL_CALLS_PER_ROUND
    // without per-arity hand-wiring (and without silently dropping calls past 4).
    futures::future::join_all(
        chunk
            .iter()
            .map(|item| execute_parallel_tool_call(host, executor, ctx, item)),
    )
    .await
}

async fn execute_parallel_tool_call(
    host: &super::context::AgentContext<'_>,
    executor: &Arc<dyn ToolExecutor>,
    ctx: &ToolRoundContext<'_>,
    item: &ExecutableToolCall,
) -> ToolExecutionResult {
    execute_tool_call_result(host, executor, ctx, &item.tool, item.call.clone()).await
}

async fn execute_serial_tool_call(
    host: &super::context::AgentContext<'_>,
    executor: &Arc<dyn ToolExecutor>,
    ctx: &ToolRoundContext<'_>,
    tool: &ToolDefinition,
    tool_call: PendingToolCall,
) -> ToolExecutionResult {
    execute_tool_call_result(host, executor, ctx, tool, tool_call).await
}

async fn execute_tool_call_result(
    host: &super::context::AgentContext<'_>,
    executor: &Arc<dyn ToolExecutor>,
    round_ctx: &ToolRoundContext<'_>,
    tool: &ToolDefinition,
    tool_call: PendingToolCall,
) -> ToolExecutionResult {
    let tool_call_id = tool_call.id.clone();
    let execution_ctx = ToolExecutionContext {
        conversation_id: round_ctx.conversation_id.into(),
        run_id: round_ctx.run_id.into(),
        message_id: round_ctx.message_id.into(),
        generation: round_ctx.generation,
        round: round_ctx.round,
        tool_call_id: tool_call_id.clone().into(),
    };
    let result = execute_tool_call(host, executor, &execution_ctx, tool, tool_call).await;
    let record = result.record;
    let cancelled = matches!(record.status, AgentToolStatus::Cancelled) || !host.control.active();
    ToolExecutionResult {
        response_message: ModelMessage {
            role: ModelRole::Tool,
            content: vec![MessagePart::ToolResult {
                tool_call_id: tool_call_id.clone(),
                content: result.content,
                is_error: !matches!(record.status, AgentToolStatus::Success),
                artifacts: record.artifacts.clone(),
            }],
        },
        record: Some(record),
        cancelled,
        follow_up_messages: result.follow_up_messages,
        failure: result.failure,
    }
}

fn push_cancelled_tool_calls(
    host: &super::context::AgentContext<'_>,
    ctx: &ToolRoundContext<'_>,
    tools: &[ToolDefinition],
    tool_calls: impl IntoIterator<Item = PendingToolCall>,
    response_messages: &mut ToolMessages,
    tool_records: &mut Vec<AgentToolCall>,
) {
    for tool_call in tool_calls {
        push_cancelled_tool_call(host, ctx, tools, tool_call, response_messages, tool_records);
    }
}

fn push_cancelled_tool_call(
    host: &super::context::AgentContext<'_>,
    ctx: &ToolRoundContext<'_>,
    tools: &[ToolDefinition],
    tool_call: PendingToolCall,
    response_messages: &mut ToolMessages,
    tool_records: &mut Vec<AgentToolCall>,
) {
    let tool = match_tool_call(tools, &tool_call.function_name);
    let result = not_executed_tool_result(
        host,
        ctx,
        &tool_call,
        tool,
        response_messages.failure.as_ref(),
    );
    push_tool_execution_result(result, response_messages, tool_records);
}

fn not_executed_tool_result(
    host: &super::context::AgentContext<'_>,
    ctx: &ToolRoundContext<'_>,
    tool_call: &PendingToolCall,
    tool: Option<&ToolDefinition>,
    failure: Option<&AgentFailure>,
) -> ToolExecutionResult {
    let reason = if failure.is_some() {
        "Tool call skipped because a previous hook failed"
    } else {
        "Tool call cancelled"
    };
    let now = chrono::Local::now().timestamp();
    let record = AgentToolCall {
        id: tool_call.id.clone(),
        name: tool
            .map(|tool| tool.label.name.clone())
            .unwrap_or_else(|| tool_call.function_name.clone()),
        source: tool
            .map(|tool| tool.label.source.clone())
            .unwrap_or_else(|| "unknown".to_string()),
        server_id: tool.and_then(|tool| tool.label.server_id.clone()),
        arguments: tool_call.arguments_raw.clone(),
        status: if failure.is_some() {
            AgentToolStatus::Skipped
        } else {
            AgentToolStatus::Cancelled
        },
        output: None,
        output_limit: None,
        error: Some(reason.to_string()),
        duration_ms: Some(0),
        started_at: Some(now),
        completed_at: Some(now),
        round: ctx.round,
        sensitive: tool.map(|tool| tool.label.sensitive).unwrap_or(false),
        artifacts: Vec::new(),
        draft: None,
        structured_content: None,
    };
    host.tool_updated(&record);
    ToolExecutionResult {
        response_message: tool_error_message(tool_call.id.clone(), reason),
        record: Some(record),
        cancelled: failure.is_none(),
        follow_up_messages: Vec::new(),
        failure: None,
    }
}

fn unknown_or_disabled_tool_result(
    host: &super::context::AgentContext<'_>,
    executor: &Arc<dyn ToolExecutor>,
    ctx: &ToolRoundContext<'_>,
    tools: &[ToolDefinition],
    blocked_tool_calls: &[ToolDefinition],
    tool_call: PendingToolCall,
) -> ToolExecutionResult {
    if let Some(tool) = match_tool_call(blocked_tool_calls, &tool_call.function_name) {
        let error = executor.blocked_feedback(tool);
        let record = skipped_tool_record(ctx, &tool_call, tool, error.clone());
        host.tool_updated(&record);
        return ToolExecutionResult {
            response_message: tool_error_message(tool_call.id, error),
            record: Some(record),
            cancelled: false,
            follow_up_messages: Vec::new(),
            failure: None,
        };
    }

    let disabled = executor.unknown_feedback(&tool_call.function_name);
    let record = if disabled.is_none() {
        let error = format!("Unknown tool requested: {}", tool_call.function_name);
        let record = unknown_tool_record(&tool_call, ctx.round, error);
        host.tool_updated(&record);
        Some(record)
    } else {
        None
    };
    // 喂回自愈（对齐 opencode）：错误作为 tool result 返回时附上已声明工具清单，
    // 让模型下一轮自我纠正（Cursor 系模型会间歇性按训练时的工具名出牌，如大写 Grep）。
    let mut available: Vec<String> = tools.iter().map(|tool| tool.model.name.clone()).collect();
    available.sort();
    available.dedup();
    let reason = disabled.unwrap_or_else(|| format!("Unknown tool: {}.", tool_call.function_name));
    let content = if available.is_empty() {
        format!("{reason} Available tools: none in this request. Explain the limitation using the available context.")
    } else {
        format!("{reason} Available tools: {}. Use a declared tool with its exact name if it can perform the requested work.", available.join(", "))
    };
    ToolExecutionResult {
        response_message: tool_error_message(tool_call.id, content),
        record,
        cancelled: false,
        follow_up_messages: Vec::new(),
        failure: None,
    }
}

fn skipped_tool_record(
    ctx: &ToolRoundContext<'_>,
    call: &PendingToolCall,
    tool: &ToolDefinition,
    error: String,
) -> AgentToolCall {
    let now = chrono::Local::now().timestamp();
    AgentToolCall {
        id: call.id.clone(),
        name: tool.label.name.clone(),
        source: tool.label.source.clone(),
        server_id: tool.label.server_id.clone(),
        arguments: call.arguments_raw.clone(),
        status: AgentToolStatus::Skipped,
        output: None,
        output_limit: None,
        error: Some(error),
        duration_ms: Some(0),
        started_at: Some(now),
        completed_at: Some(now),
        round: ctx.round,
        sensitive: tool.label.sensitive,
        artifacts: Vec::new(),
        draft: None,
        structured_content: None,
    }
}

fn invalid_tool_arguments_result(
    host: &super::context::AgentContext<'_>,
    ctx: &ToolRoundContext<'_>,
    tool_call: &PendingToolCall,
    tool: &ToolDefinition,
    error: String,
) -> ToolExecutionResult {
    // finish_reason == "length" means the model hit max_output_tokens and the
    // tool-call JSON was cut off mid-stream — not malformed JSON. Telling the
    // model to "retry compact" is misleading; name the real cause so it (and
    // the user) can react: split a large write, or raise max output tokens.
    let truncated = ctx.finish_reason == Some(FinishKind::Length);
    let (record_error, model_hint) = if truncated {
        (
            format!(
                "Output truncated: hit the max output token limit (finish_reason=length), \
                 so the tool-call arguments are incomplete. Original error: {error}"
            ),
            "Your previous response was cut off at the max output token limit \
             (finish_reason=length), so this tool call's arguments are incomplete. \
             Don't retry the same oversized call — produce smaller output (e.g. write \
             the file in several smaller chunks via multiple calls), or ask the user to \
             raise the chat \"max output tokens\" setting for this model."
                .to_string(),
        )
    } else {
        (
            error,
            "Tool arguments JSON is invalid or incomplete. Retry this tool call with a \
             compact, valid JSON object for arguments."
                .to_string(),
        )
    };
    let record = invalid_tool_arguments_record(tool_call, tool, ctx.round, record_error);
    host.tool_updated(&record);
    ToolExecutionResult {
        response_message: tool_error_message(tool_call.id.clone(), model_hint),
        record: Some(record),
        cancelled: false,
        follow_up_messages: Vec::new(),
        failure: None,
    }
}

/// finish_reason=="length" 的整批作废结果：不执行，只给模型一条「参数可能被截断，
/// 请重发」的错误结果（每个 tool_call_id 都必须被应答，缺一条下一轮请求直接 400）。
fn truncated_tool_call_result(
    host: &super::context::AgentContext<'_>,
    ctx: &ToolRoundContext<'_>,
    tools: &[ToolDefinition],
    tool_call: PendingToolCall,
) -> ToolExecutionResult {
    let error = "Not executed: the response hit the max output token limit \
                 (finish_reason=length), so the tool-call arguments may be truncated."
        .to_string();
    let model_hint = format!(
        "Tool call \"{}\" was not executed: the response hit the output token limit, so its \
         arguments may be truncated. Re-issue the tool call with complete arguments — and if \
         the arguments themselves are large (e.g. a big file write), produce smaller output \
         by splitting the work across several calls.",
        tool_call.function_name
    );
    let record = match match_tool_call(tools, &tool_call.function_name) {
        Some(tool) => invalid_tool_arguments_record(&tool_call, tool, ctx.round, error),
        None => unknown_tool_record(&tool_call, ctx.round, error),
    };
    host.tool_updated(&record);
    ToolExecutionResult {
        response_message: tool_error_message(tool_call.id, model_hint),
        record: Some(record),
        cancelled: false,
        follow_up_messages: Vec::new(),
        failure: None,
    }
}

fn tool_error_message(tool_call_id: String, content: impl Into<String>) -> ModelMessage {
    ModelMessage {
        role: ModelRole::Tool,
        content: vec![MessagePart::ToolResult {
            tool_call_id,
            content: content.into(),
            is_error: true,
            artifacts: Vec::new(),
        }],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follow_up_messages_are_appended_after_tool_result() {
        // Mirrors `read` feeding an image to a vision model: the tool result is
        // text, the actual image rides as a follow-up user message that must
        // land right after the tool message so the tool_call_id is answered.
        let image_msg = ModelMessage {
            role: ModelRole::User,
            content: vec![MessagePart::Image {
                mime_type: "image/png".into(),
                data: "AAAA".into(),
                path: Some("x.png".into()),
                detail: Some("high".into()),
            }],
        };
        let result = ToolExecutionResult {
            response_message: tool_error_message(
                "call_1".to_string(),
                "已读取图片 x.png，见下方。",
            ),
            record: None,
            cancelled: false,
            follow_up_messages: vec![image_msg.clone()],
            failure: None,
        };
        let mut response_messages = ToolMessages::default();
        let mut tool_records = Vec::new();
        let cancelled =
            push_tool_execution_result(result, &mut response_messages, &mut tool_records);

        assert!(!cancelled);
        let response_messages = response_messages.finish();
        assert_eq!(response_messages.len(), 2);
        assert_eq!(response_messages[0].role, ModelRole::Tool);
        assert!(
            matches!(&response_messages[0].content[0], MessagePart::ToolResult { tool_call_id, .. } if tool_call_id == "call_1")
        );
        assert_eq!(response_messages[1], image_msg);
    }

    #[test]
    fn no_follow_up_leaves_single_tool_result() {
        let result = ToolExecutionResult {
            response_message: tool_error_message("call_2".to_string(), "plain text"),
            record: None,
            cancelled: false,
            follow_up_messages: Vec::new(),
            failure: None,
        };
        let mut response_messages = ToolMessages::default();
        let mut tool_records = Vec::new();
        push_tool_execution_result(result, &mut response_messages, &mut tool_records);

        let response_messages = response_messages.finish();
        assert_eq!(response_messages.len(), 1);
        assert_eq!(response_messages[0].role, ModelRole::Tool);
    }

    #[test]
    fn follow_up_role_does_not_change_round_order() {
        let follow_up = ModelMessage::text(ModelRole::Tool, "follow-up");
        let mut messages = ToolMessages::default();
        let mut records = Vec::new();
        for id in ["first", "second"] {
            push_tool_execution_result(
                ToolExecutionResult {
                    response_message: tool_error_message(id.into(), id),
                    record: None,
                    cancelled: false,
                    failure: None,
                    follow_up_messages: if id == "first" {
                        vec![follow_up.clone()]
                    } else {
                        vec![]
                    },
                },
                &mut messages,
                &mut records,
            );
        }
        let messages = messages.finish();
        assert_eq!(messages[0].text_content(), "first");
        assert_eq!(messages[1].text_content(), "second");
        assert_eq!(messages[2], follow_up);
    }

    #[test]
    fn loop_detector_warns_on_third_identical_call_and_halts_on_fourth() {
        let mut detector = LoopDetector::default();
        let args = serde_json::json!({"path": "src/lib.rs"});
        assert!(matches!(
            detector.preflight("read", &args),
            DoomCheck::Allow
        ));
        detector.observe("read", &args, true, None);
        assert!(matches!(
            detector.preflight("read", &args),
            DoomCheck::Allow
        ));
        detector.observe("read", &args, true, None);
        match detector.preflight("read", &args) {
            DoomCheck::CircuitBreak(msg) => assert!(msg.contains("CIRCUIT BREAKER")),
            _ => panic!("expected circuit breaker on 3rd identical coding call"),
        }
        detector.observe("read", &args, false, Some("CIRCUIT BREAKER:"));
        assert!(matches!(detector.preflight("read", &args), DoomCheck::Halt));
    }

    #[test]
    fn loop_detector_resets_edit_failure_streak_after_reading_target_file() {
        let mut detector = LoopDetector::default();
        let e1 =
            serde_json::json!({"path": "a.rs", "edits": [{"old_string": "x1", "new_string": "y"}]});
        let e2 =
            serde_json::json!({"path": "a.rs", "edits": [{"old_string": "x2", "new_string": "y"}]});
        let e3 =
            serde_json::json!({"path": "a.rs", "edits": [{"old_string": "x3", "new_string": "y"}]});
        assert!(detector
            .observe("edit", &e1, false, Some("not found"))
            .is_none());
        assert!(detector
            .observe("edit", &e2, false, Some("not found"))
            .is_none());
        let notice = detector
            .observe("edit", &e3, false, Some("not found"))
            .expect("3rd failed edit on same file emits remediation notice");
        assert!(notice.contains("3 consecutive failed edits"));

        // Reading the file resets the edit-failure streak.
        detector.observe("read", &serde_json::json!({"path": "a.rs"}), true, None);
        let e4 =
            serde_json::json!({"path": "a.rs", "edits": [{"old_string": "x4", "new_string": "y"}]});
        assert!(matches!(detector.preflight("edit", &e4), DoomCheck::Allow));
    }
}
