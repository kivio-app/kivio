//! Unified Child-Session subagent protocol and `task` tool schema.
//!
//! Models subagents as ordinary persisted child sessions identified by `session_id`.
//! Foreground calls (`background = false`, default) run concurrently with sibling
//! parallel-safe tool calls and return `<task_result>` inline in the same step;
//! background calls (`background = true`) return a launch receipt immediately.

use std::future::Future;
use std::pin::Pin;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::model::types::ModelTool;

use super::control::AgentRunHandle;

pub const TASK_TOOL_NAME: &str = "task";

/// Summary of an available subagent profile surfaced in the `task` tool schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentProfileSummary {
    pub id: String,
    pub name: String,
    pub description: String,
    pub read_only: bool,
}

/// Normalized arguments for a single `task` tool invocation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentTaskArgs {
    /// Target subagent profile name/id (accepts `subagent_type` alias).
    pub agent: String,
    /// Short 3-5 word summary of the delegated subtask.
    pub description: String,
    /// Self-contained instructions and expected deliverable for the subagent.
    pub prompt: String,
    /// Optional existing child session ID to continue multi-turn work (accepts `task_id` alias).
    pub session_id: Option<String>,
    /// Run asynchronously in the background instead of returning inline in this step.
    pub background: bool,
    /// Optional external CLI runtime id or `"worktree"` isolation selector.
    pub runtime: Option<String>,
}

/// Terminal status of a completed or interrupted child session turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SubagentOutcomeStatus {
    Completed,
    MaxStepsReached,
    Cancelled,
    Failed(String),
}

/// Structured outcome produced by a `ChildSessionRunner`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentRunOutcome {
    pub session_id: String,
    pub agent: String,
    pub description: String,
    pub content: String,
    pub steps_used: u32,
    pub status: SubagentOutcomeStatus,
}

pub type SubagentFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Port implemented by host environments (desktop Tauri or standalone CLI) to execute
/// a single child session turn.
pub trait ChildSessionRunner: Send + Sync {
    fn run_child<'a>(
        &'a self,
        parent_session_id: &'a str,
        parent_depth: u8,
        args: SubagentTaskArgs,
        control: AgentRunHandle,
    ) -> SubagentFuture<'a, Result<SubagentRunOutcome, String>>;
}

/// Parse and normalize `task` arguments, accepting `subagent_type` and `task_id` aliases.
pub fn parse_task_arguments(
    arguments: &Value,
    default_agent: &str,
) -> Result<SubagentTaskArgs, String> {
    let obj = arguments.as_object().ok_or_else(|| {
        "Expected an object with `description` and `prompt` (plus optional `agent`, `session_id`, `background`, `runtime`).".to_string()
    })?;

    if obj.contains_key("tasks") && !obj.contains_key("prompt") {
        return Err(
            "Batch `tasks[]` is no longer used. Emit one `task` tool call per subtask with `{ \"agent\", \"description\", \"prompt\" }`; multiple `task` calls in the same response run concurrently in parallel."
                .to_string(),
        );
    }

    let non_empty_str = |key: &str| -> Option<String> {
        obj.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };

    let prompt = non_empty_str("prompt")
        .or_else(|| non_empty_str("task"))
        .ok_or_else(|| "Missing non-empty `prompt` for `task`.".to_string())?;

    let description = non_empty_str("description").unwrap_or_else(|| {
        let first_line = prompt.lines().next().unwrap_or("subtask").trim();
        let truncated: String = first_line.chars().take(48).collect();
        if truncated.is_empty() {
            "subtask".to_string()
        } else {
            truncated
        }
    });

    let session_id = non_empty_str("session_id")
        .or_else(|| non_empty_str("sessionId"))
        .or_else(|| non_empty_str("task_id"));

    let agent = non_empty_str("agent")
        .or_else(|| non_empty_str("subagent_type"))
        .unwrap_or_else(|| default_agent.to_string());

    let background = match obj
        .get("background")
        .or_else(|| obj.get("run_in_background"))
    {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(other) => {
            return Err(format!("`background` must be a boolean, got {other}."));
        }
    };

    let runtime = non_empty_str("runtime");

    Ok(SubagentTaskArgs {
        agent,
        description,
        prompt,
        session_id,
        background,
        runtime,
    })
}

/// Format a foreground or completed child session outcome for the parent model.
pub fn format_subagent_tool_output(outcome: &SubagentRunOutcome) -> String {
    let mut body = outcome.content.trim().to_string();
    match &outcome.status {
        SubagentOutcomeStatus::Completed => {
            if body.is_empty() {
                body = "(Subagent completed with no text output.)".to_string();
            }
        }
        SubagentOutcomeStatus::MaxStepsReached => {
            if body.is_empty() {
                body =
                    "(Subagent reached its maximum step budget before producing a final summary.)"
                        .to_string();
            } else {
                body.push_str(
                    "\n\n[NOTE: Subagent reached max_steps; partial findings are shown above. Pass `session_id` to continue if needed.]",
                );
            }
        }
        SubagentOutcomeStatus::Cancelled => {
            if body.is_empty() {
                body = "(Subagent cancelled.)".to_string();
            } else {
                body.push_str("\n\n[Subagent cancelled before completion.]");
            }
        }
        SubagentOutcomeStatus::Failed(err) => {
            if body.is_empty() {
                body = format!("Subagent error: {err}");
            } else {
                body.push_str(&format!("\n\n[Subagent error: {err}]"));
            }
        }
    }

    format!(
        "task_id: {} (pass as `session_id` to continue this subagent session if needed)\n\n<task_result agent=\"{}\">\n{}\n</task_result>",
        outcome.session_id, outcome.agent, body
    )
}

/// Build the canonical `ModelTool` schema and concise description for `task`.
pub fn build_task_model_tool(
    profiles: &[SubagentProfileSummary],
    default_agent: Option<&str>,
    allow_background: bool,
) -> ModelTool {
    let mut description = String::from(
        "Launch a specialized subagent in its own child session to handle an exploratory search or multi-step task autonomously.\n\
- Multiple `task` calls in the same turn execute concurrently in parallel and return their `<task_result>` directly.\n\
- Each new subagent starts with a clean context; write a self-contained `prompt` with file paths, constraints, and what to return.\n\
- Reuse `session_id` from a previous `<task_result>` to ask follow-ups in that existing child session.\n\
- Read known files directly with `read`/`grep`/`glob` instead of spawning a subagent for trivial single-file lookups.\n",
    );

    if profiles.is_empty() {
        description.push_str("\nAvailable agents: none (subagent spawning is disabled).\n");
    } else {
        description.push_str("\nAvailable agents:\n");
        for profile in profiles {
            let mode_tag = if profile.read_only {
                " (READ-ONLY; fast search & analysis, no edits)"
            } else {
                ""
            };
            description.push_str(&format!(
                "- `{}`{}: {}\n",
                profile.name, mode_tag, profile.description
            ));
        }
    }

    if let Some(default_name) = default_agent.filter(|s| !s.is_empty()) {
        description.push_str(&format!(
            "Default `agent` when omitted: `{default_name}`.\n"
        ));
    }

    let mut properties = serde_json::Map::new();
    properties.insert(
        "agent".into(),
        json!({
            "type": "string",
            "description": "Subagent profile to run (e.g. 'explore' for codebase search or 'general' for multi-step work)."
        }),
    );
    properties.insert(
        "description".into(),
        json!({
            "type": "string",
            "description": "Short 3-5 word summary of what the subagent will do."
        }),
    );
    properties.insert(
        "prompt".into(),
        json!({
            "type": "string",
            "minLength": 1,
            "description": "Detailed, self-contained task instructions and expected output."
        }),
    );
    properties.insert(
        "session_id".into(),
        json!({
            "type": "string",
            "description": "Optional child session ID (`task_id`) from an earlier `task` call to resume that subagent."
        }),
    );
    if allow_background {
        properties.insert(
            "background".into(),
            json!({
                "type": "boolean",
                "description": "Default false (waits and returns result in this step). Set true only for long background work; completion wakes this chat automatically."
            }),
        );
    }
    properties.insert(
        "runtime".into(),
        json!({
            "type": "string",
            "description": "Optional external local CLI id (e.g. 'codex', 'claude') or 'worktree' isolation only when explicitly requested by the user."
        }),
    );

    ModelTool {
        name: TASK_TOOL_NAME.to_string(),
        description,
        input_schema: json!({
            "type": "object",
            "properties": properties,
            "required": ["description", "prompt"],
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_and_aliased_task_arguments() {
        let parsed = parse_task_arguments(
            &json!({
                "subagent_type": "explore",
                "description": "Find auth middleware",
                "prompt": "Locate JWT verification entrypoints",
                "task_id": "conv_sub_123",
                "background": true,
            }),
            "general",
        )
        .unwrap();
        assert_eq!(parsed.agent, "explore");
        assert_eq!(parsed.description, "Find auth middleware");
        assert_eq!(parsed.prompt, "Locate JWT verification entrypoints");
        assert_eq!(parsed.session_id.as_deref(), Some("conv_sub_123"));
        assert!(parsed.background);
        assert_eq!(parsed.runtime, None);
    }

    #[test]
    fn defaults_agent_and_synthesizes_description_when_omitted() {
        let parsed = parse_task_arguments(
            &json!({
                "prompt": "Audit crate boundaries in kivio-agent-sdk\nand report violations"
            }),
            "general",
        )
        .unwrap();
        assert_eq!(parsed.agent, "general");
        assert_eq!(
            parsed.description,
            "Audit crate boundaries in kivio-agent-sdk"
        );
        assert!(!parsed.background);
    }

    #[test]
    fn rejects_legacy_batch_shape_with_clear_parallel_guidance() {
        let err = parse_task_arguments(
            &json!({
                "context": "shared",
                "tasks": [{"task": "find files"}]
            }),
            "explore",
        )
        .unwrap_err();
        assert!(err.contains("Emit one `task` tool call per subtask"));
    }

    #[test]
    fn formats_task_result_with_session_id_and_max_steps_note() {
        let out = format_subagent_tool_output(&SubagentRunOutcome {
            session_id: "conv_sub_abc".into(),
            agent: "explore".into(),
            description: "Search handlers".into(),
            content: "Found handler in src/lib.rs:42".into(),
            steps_used: 25,
            status: SubagentOutcomeStatus::MaxStepsReached,
        });
        assert!(out.contains("task_id: conv_sub_abc"));
        assert!(out.contains("<task_result agent=\"explore\">"));
        assert!(out.contains("Found handler in src/lib.rs:42"));
        assert!(out.contains("reached max_steps"));
    }
}
