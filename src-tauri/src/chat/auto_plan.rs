//! A run-local progress check for the interactive Agent. A long task with
//! fresh tool results does not need a model-call allowance or a checklist quota.

use super::agent::content::{
    AgentToolCall, AgentToolStatus, ContentBlock, ContentKind, ContentPhase,
};
use super::todo::TODO_WRITE_TOOL_NAME;
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};

/// Only explicit, leading requests select this mode. Do not infer it from
/// quoted text, skill content, earlier messages, or a model's effort setting.
fn persistent_command(content: &str) -> Option<(&str, &str)> {
    let text = content.trim_start();
    let (command, task) = text.split_at(text.find(char::is_whitespace).unwrap_or(text.len()));
    (command.eq_ignore_ascii_case("/persistent") || command.eq_ignore_ascii_case("/goal"))
        .then(|| (command, task.trim()))
}

/// Retries can refer to a /goal message saved by an earlier version.
pub(super) fn persistent_task(content: &str) -> Option<&str> {
    persistent_command(content)
        .map(|(_, task)| task)
        .filter(|task| !task.is_empty())
}

pub(super) fn normalize_request(
    runtime: super::types::AgentRuntimeKind,
    content: String,
) -> Result<(String, bool), ()> {
    if runtime != super::types::AgentRuntimeKind::Builtin {
        return Ok((content, false));
    }
    match persistent_command(&content) {
        None => Ok((content, false)),
        Some((_, "")) => Err(()),
        Some((command, task)) if command.eq_ignore_ascii_case("/goal") => {
            Ok((format!("/persistent {task}"), true))
        }
        Some(_) => Ok((content, true)),
    }
}

pub(super) const PERSISTENT: &str = "<persistent_mode>For this request only, keep working through the user's task, including their latest steering. Plan, execute, verify the actual outcome and fix gaps before ending. After answering a side question, resume unfinished work unless the user changed direction. Stay within the original scope, budget and permissions. Never repeat a side effect just to check it. Stop for a user stop request, a necessary approval or missing input, an actual blocker, or verified completion. Clearly report any remaining work.</persistent_mode>";
pub(super) const VERIFY: &str = "<system-reminder>Review the proposed final answer against the full request, latest guidance, outstanding todos and actual tool results. Continue only if a concrete gap remains and you can address it within scope. Otherwise give the final answer or explain the specific blocker. Do not repeat actions or add new scope.</system-reminder>";

const REVIEW_AFTER: u8 = 6;
const PAUSE_AFTER: u8 = 12;

pub(super) const INSTRUCTIONS: &str = "Answer simple questions directly. For complex, multi-step work, use todo_write to plan short, verifiable outcomes in the user's language. Start executing within the user's scope without asking them to manage steps. Update the plan after verification and when new input changes the goal. Preserve completed work. Keep finite commands in the foreground. For an existing background job, wait with bash_output and its job_id. A polling timeout or quiet log does not mean the job failed. Check the same job before restarting anything. Respect approvals and stop requests. If blocked, report what remains instead of repeating the same actions.";
pub(super) const REVIEW: &str = "<system-reminder>Recent tools yielded no new evidence. Check prior results and try a different approach within scope. If blocked or done, summarize what is known. Do not repeat actions or invent tasks.</system-reminder>";

/// Read only host-owned structured metadata. A log saying "running" or a
/// model-supplied argument is not proof that a process exists.
fn observed_job(call: &AgentToolCall) -> Option<&str> {
    if call.source != "native"
        || call.server_id.is_some()
        || call.status != AgentToolStatus::Success
    {
        return None;
    }
    let result = call.structured_content.as_ref()?;
    let id = match call.name.as_str() {
        "bash_output" if result.get("status")?.as_str()? == "running" => {
            result.get("job_id")?.as_str()?
        }
        "read" => result.get("path")?.as_str()?.strip_prefix("proc://")?,
        _ => return None,
    };
    (!id.is_empty()).then_some(id)
}

#[derive(Default)]
pub(super) struct AutoPlan {
    // Retain only local fingerprints, not another copy of tool output.
    seen: HashSet<u64>,
    processed: usize,
    idle: u8,
    waits: u8,
    persistent: bool,
    reviewed_at: Option<usize>,
    review_pending: bool,
    reviewed: bool,
}

impl AutoPlan {
    pub(super) fn persistent() -> Self {
        Self {
            persistent: true,
            ..Self::default()
        }
    }

    pub(super) fn is_persistent(&self) -> bool {
        self.persistent
    }

    /// One review per evidence change or user steer. A text-only reply,
    /// a checklist rewrite or an identical receipt cannot keep us running.
    pub(super) fn request_review(&mut self) -> bool {
        if !self.persistent || self.stalled() || self.reviewed_at == Some(self.seen.len()) {
            return false;
        }
        self.reviewed_at = Some(self.seen.len());
        self.review_pending = true;
        self.reviewed = true;
        true
    }

    /// The SDK keeps every proposed final in its history for the next model
    /// call. The UI also joins plain text blocks, so on success keep just the
    /// accepted answer to this input. Preserve the user's intervening messages,
    /// tool commentary, and the replies to earlier inputs in the same run.
    pub(super) fn settle_review(&self, blocks: &mut Vec<ContentBlock>, answer: &str) {
        if !self.reviewed || answer.trim().is_empty() {
            return;
        }
        let candidate = |block: &ContentBlock| {
            block.kind == ContentKind::Text
                && matches!(block.phase, ContentPhase::Plain | ContentPhase::Synthesis)
        };
        let Some(last) = blocks.iter().filter(|b| candidate(b)).max_by_key(|b| b.id) else {
            return;
        };
        if last.text.as_deref().map(str::trim) != Some(answer.trim()) {
            return;
        }
        let final_id = last.id;
        let last_input = blocks
            .iter()
            .filter(|b| matches!(b.kind, ContentKind::Input { .. }))
            .map(|b| b.id)
            .max();
        blocks.retain(|b| {
            !candidate(b) || b.id == final_id || last_input.is_some_and(|id| b.id < id)
        });
    }

    pub(super) fn take_review(&mut self) -> bool {
        std::mem::take(&mut self.review_pending)
    }

    pub(super) fn on_input(&mut self) {
        self.reviewed_at = None;
        self.review_pending = false;
        self.idle = 0;
        self.waits = 0;
    }

    /// Called after a complete tool round. Multiple parallel calls count once.
    /// A final text answer has no new receipts and is never a stalled round.
    pub(super) fn observe<'a>(
        &mut self,
        records: &'a [AgentToolCall],
        live: impl Fn(&str) -> bool,
    ) -> Vec<&'a str> {
        if records.len() <= self.processed {
            return Vec::new();
        }
        let batch = &records[self.processed..];
        self.processed = records.len();
        let mut waiting = Vec::new();
        let mut progress = false;
        for call in batch {
            if matches!(
                call.status,
                AgentToolStatus::Cancelled | AgentToolStatus::Skipped
            ) {
                self.persistent = false;
                self.review_pending = false;
            }
            if let Some(id) = observed_job(call).filter(|id| live(id)) {
                waiting.push(id);
                continue;
            }
            if call.status != AgentToolStatus::Success
                || matches!(call.name.as_str(), TODO_WRITE_TOOL_NAME | "ask_user")
            {
                continue;
            }
            let mut fingerprint = DefaultHasher::new();
            (&call.source, &call.server_id, &call.name).hash(&mut fingerprint);
            match serde_json::from_str::<serde_json::Value>(&call.arguments) {
                Ok(args) => args.hash(&mut fingerprint),
                Err(_) => call.arguments.trim().hash(&mut fingerprint),
            }
            call.output.as_deref().map(str::trim).hash(&mut fingerprint);
            call.structured_content.hash(&mut fingerprint);
            progress |= self.seen.insert(fingerprint.finish());
        }
        // Neither advance nor erase the idle count while only waiting. In a
        // mixed round, judge the other operations on their own merits.
        if waiting.len() == batch.len() {
            self.waits = self.waits.saturating_add(1);
            return waiting;
        }
        self.waits = 0;
        self.idle = if progress {
            0
        } else {
            self.idle.saturating_add(1)
        };
        Vec::new()
    }

    pub(super) fn waiting(&self) -> bool {
        self.waits > 0
    }

    /// Leave the first observation immediate. Slow down repeated short polls
    /// without waiting twice when the native tool already blocked.
    pub(super) fn poll_interval_ms(&self) -> u64 {
        match self.waits {
            0 | 1 => 0,
            2 => 5_000,
            3 => 10_000,
            4 => 20_000,
            _ => 30_000,
        }
    }

    pub(super) fn review_due(&self) -> bool {
        !self.waiting() && self.idle == REVIEW_AFTER
    }

    pub(super) fn stalled(&self) -> bool {
        self.idle >= PAUSE_AFTER
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tool(path: &str) -> AgentToolCall {
        AgentToolCall {
            id: path.into(),
            name: "read_file".into(),
            source: "native".into(),
            server_id: None,
            arguments: json!({"path": path}).to_string(),
            status: AgentToolStatus::Success,
            output: Some("ok".into()),
            output_limit: None,
            error: None,
            duration_ms: None,
            started_at: None,
            completed_at: None,
            round: 1,
            sensitive: false,
            artifacts: vec![],
            structured_content: None,
            draft: None,
        }
    }

    fn checklist(done: &str) -> AgentToolCall {
        AgentToolCall {
            name: TODO_WRITE_TOOL_NAME.into(),
            structured_content: Some(json!({"todoState": {"items": [
                {"id": "1", "content": done, "status": "completed"},
                {"id": "2", "content": "Check", "status": "in_progress"}
            ]}})),
            ..tool("todo")
        }
    }

    #[test]
    fn goal_is_only_a_leading_alias_and_never_steals_a_cli_command() {
        use crate::chat::types::AgentRuntimeKind::{Builtin, Chat, External};
        for text in [" /GOAL  检查\n并复查", "/persistent 检查\n并复查"] {
            assert_eq!(
                normalize_request(Builtin, text.into()).unwrap(),
                ("/persistent 检查\n并复查".to_string(), true)
            );
            assert_eq!(persistent_task(text), Some("检查\n并复查"));
            for other in [Chat, External] {
                assert_eq!(
                    normalize_request(other, text.into()).unwrap(),
                    (text.to_string(), false)
                );
            }
        }
        for text in [
            "explain /goal test",
            "/goal/example",
            "/goals x",
            "> /goal x",
            "https://host/goal",
        ] {
            assert_eq!(
                normalize_request(Builtin, text.into()).unwrap(),
                (text.to_string(), false)
            );
            assert_eq!(persistent_task(text), None);
        }
        for text in ["/goal", "/GOAL   ", "/persistent"] {
            assert!(normalize_request(Builtin, text.into()).is_err());
        }
    }

    #[test]
    fn persistent_is_explicit_and_scoped_to_one_task() {
        assert_eq!(
            persistent_task(" /Persistent  修复\n并复查"),
            Some("修复\n并复查")
        );
        for text in [
            "/persistent",
            "/persistent   ",
            "/persistent/dir",
            "explain /persistent x",
            "`/persistent x`",
            "这段文字不是指令",
        ] {
            assert_eq!(persistent_task(text), None, "{text}");
        }
    }

    #[test]
    fn only_new_evidence_and_steering_can_rearm_a_persistent_review() {
        assert!(!AutoPlan::default().request_review());
        let mut plan = AutoPlan::persistent();
        assert!(plan.request_review());
        assert!(plan.take_review());
        assert!(!plan.take_review());
        assert!(!plan.request_review());
        let mut calls = vec![tool("a")];
        plan.observe(&calls, |_| false);
        assert!(plan.request_review());
        calls.extend([tool("a"), checklist("updated")]);
        plan.observe(&calls, |_| false);
        assert!(!plan.request_review());
        plan.on_input();
        assert!(!plan.take_review());
        assert!(plan.request_review());
        calls.push(AgentToolCall {
            status: AgentToolStatus::Cancelled,
            ..tool("b")
        });
        plan.observe(&calls, |_| false);
        assert!(!plan.request_review());
        assert!(!plan.is_persistent());
    }

    #[test]
    fn settling_only_replaces_superseded_answers_after_a_successful_review() {
        let text = |id, phase, value: &str| ContentBlock {
            id,
            phase,
            kind: ContentKind::Text,
            step_number: Some(id),
            round: Some(id),
            text: Some(value.to_owned()),
            tool_call_id: None,
        };
        let mut blocks = vec![
            text(1, ContentPhase::Plain, "first draft"),
            text(2, ContentPhase::ToolLoop, "checking the result"),
            text(3, ContentPhase::Plain, "second draft"),
            text(4, ContentPhase::Plain, "verified result"),
        ];
        let mut plan = AutoPlan::persistent();
        plan.settle_review(&mut blocks, "verified result");
        assert_eq!(blocks.len(), 4);
        assert!(plan.request_review());
        plan.settle_review(&mut blocks, "");
        assert_eq!(blocks.len(), 4);
        plan.settle_review(&mut blocks, "verified result");
        assert_eq!(blocks.iter().map(|b| b.id).collect::<Vec<_>>(), vec![2, 4]);
    }

    #[test]
    fn progress_is_independent_of_total_calls_and_checklist_updates() {
        let mut plan = AutoPlan::default();
        let mut records = vec![];
        for i in 0..500 {
            records.push(tool(&i.to_string()));
            plan.observe(&records, |_| false);
            assert!(!plan.stalled() && !plan.review_due());
        }
    }

    #[test]
    fn alternating_duplicates_count_once_per_round_and_input_resets_stalls() {
        let mut plan = AutoPlan::default();
        let mut records = vec![tool("a"), tool("b")];
        plan.observe(&records, |_| false);
        for round in 1..=12 {
            records.extend([
                tool(if round % 2 == 0 { "a" } else { "b" }),
                checklist("Done"),
            ]);
            plan.observe(&records, |_| false);
            plan.observe(&records, |_| false);
            assert_eq!(plan.review_due(), round == 6);
            assert_eq!(plan.stalled(), round == 12);
        }
        plan.on_input();
        assert!(!plan.stalled());
        records.push(tool("a"));
        plan.observe(&records, |_| false);
        assert_eq!(plan.idle, 1);
    }

    #[test]
    fn failures_and_checklist_edits_alone_are_not_progress() {
        let mut plan = AutoPlan::default();
        let mut records = vec![];
        for i in 0..12 {
            let mut failed = tool(&i.to_string());
            failed.status = AgentToolStatus::Error;
            records.extend([failed, checklist(&i.to_string())]);
            plan.observe(&records, |_| false);
        }
        assert!(plan.stalled());
    }

    #[test]
    fn fresh_result_for_same_query_resets_counter_but_json_whitespace_does_not() {
        let mut plan = AutoPlan::default();
        let mut records = vec![tool("a")];
        plan.observe(&records, |_| false);
        let mut same = tool("a");
        same.arguments = r#"{ "path" : "a" }"#.into();
        records.push(same);
        plan.observe(&records, |_| false);
        assert_eq!(plan.idle, 1);
        let mut changed = tool("a");
        changed.output = Some("file changed".into());
        records.push(changed);
        plan.observe(&records, |_| false);
        assert_eq!(plan.idle, 0);
    }

    fn poll(id: &str, read: bool) -> AgentToolCall {
        let mut call = tool(id);
        call.name = if read { "read" } else { "bash_output" }.into();
        call.structured_content = Some(if read {
            json!({"path":format!("proc://{id}")})
        } else {
            json!({"job_id":id,"status":"running"})
        });
        call
    }

    #[test]
    fn verified_waits_pause_the_counter_and_back_off_without_a_step_limit() {
        let mut plan = AutoPlan::default();
        let mut records = vec![checklist("pending")];
        plan.observe(&records, |_| false);
        for i in 0..40 {
            records.push(poll("job", i % 2 == 0));
            assert_eq!(plan.observe(&records, |id| id == "job"), ["job"]);
            assert_eq!(plan.idle, 1);
            assert_eq!(
                plan.poll_interval_ms(),
                [0, 5000, 10000, 20000, 30000][i.min(4)]
            );
            assert!(plan.waiting() && !plan.review_due() && !plan.stalled());
        }
        plan.on_input();
        assert!(!plan.waiting());
        assert_eq!(plan.poll_interval_ms(), 0);
    }

    #[test]
    fn only_native_owned_running_observations_can_exempt_a_round() {
        let mut native = poll("owned", false);
        native.output = Some("status: running".into());
        let mut log = tool("build.log");
        log.output = native.output.clone();
        let mut remote = native.clone();
        remote.source = "mcp".into();
        let mut failed = native.clone();
        failed.status = AgentToolStatus::Error;
        let mut exited = native.clone();
        exited.structured_content = Some(json!({"status":"exited","job_id":"owned","code":0}));
        let mut plain = native.clone();
        plain.structured_content = None;
        for call in [
            log,
            remote,
            failed,
            exited,
            plain,
            poll("other", false),
            poll("other", true),
            poll("", true),
        ] {
            let mut plan = AutoPlan::default();
            let mut records = vec![];
            for _ in 0..13 {
                records.push(call.clone());
                assert!(plan.observe(&records, |id| id == "owned").is_empty());
            }
            assert!(plan.stalled());
        }
    }

    #[test]
    fn waiting_cannot_hide_other_stalled_calls_or_survive_a_finished_job() {
        let mut plan = AutoPlan::default();
        let mut records = vec![poll("job", true)];
        assert_eq!(plan.observe(&records, |_| true), ["job"]);
        for _ in 0..13 {
            records.extend([poll("job", false), tool("same-file")]);
            assert!(plan.observe(&records, |_| true).is_empty());
        }
        assert!(plan.stalled());
        plan.on_input();
        for _ in 0..13 {
            records.push(poll("job", true));
            assert!(plan.observe(&records, |_| false).is_empty());
        }
        assert!(plan.stalled());
    }
}
