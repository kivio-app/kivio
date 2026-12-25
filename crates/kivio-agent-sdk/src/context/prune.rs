//! Cache-aware proportional batch tool-output pruning (Layer 1 context governance).
//!
//! Never slides on every turn: triggers as a single batch only when total context reaches
//! 65% of the model window AND eligible historical tool outputs outside the protected tail
//! (`max(40_000, 20% window)`) yield at least `max(20_000, 10% window)` tokens of savings.
//! Once recorded as a `SessionEntryKind::ToolPrune` entry, the pruned prefix stays frozen
//! across subsequent turns so provider Prompt Caches hit at full efficiency.

use std::collections::HashMap;

use serde_json::Value;

use crate::agent::history::RuntimeMessage;
use crate::model::{MessagePart, ModelRole};

use super::{estimate_runtime_message_tokens, estimate_tokens};

pub const MIN_PRUNABLE_TOOL_CHARS: usize = 1_500;
const PRUNED_SUFFIX_MARKER: &str = "pruned for context space.";

fn is_prunable_tool_name(name: &str) -> bool {
    let bare = name
        .rsplit_once("__")
        .map(|(_, right)| right)
        .unwrap_or(name);
    matches!(
        bare,
        "read"
            | "read_file"
            | "grep"
            | "search_files"
            | "glob"
            | "glob_files"
            | "bash"
            | "run_command"
            | "bash_output"
            | "web_fetch"
            | "web_search"
    )
}

fn canonical_display_tool(name: &str) -> &str {
    let bare = name
        .rsplit_once("__")
        .map(|(_, right)| right)
        .unwrap_or(name);
    match bare {
        "read_file" => "read",
        "search_files" => "grep",
        "glob_files" => "glob",
        "run_command" => "bash",
        other => other,
    }
}

fn summarize_target_hint(arguments: &Value) -> String {
    let Some(obj) = arguments.as_object() else {
        return String::new();
    };
    for key in ["path", "pattern", "command", "url", "query"] {
        if let Some(raw) = obj.get(key).and_then(Value::as_str).map(str::trim) {
            if !raw.is_empty() {
                let first_line = raw.lines().next().unwrap_or(raw).trim();
                let compact: String = first_line.chars().take(72).collect();
                let suffix = if first_line.chars().count() > 72 {
                    "..."
                } else {
                    ""
                };
                return format!(" for \"{compact}{suffix}\"");
            }
        }
    }
    String::new()
}

pub fn is_already_pruned(content: &str) -> bool {
    content.starts_with("[Earlier ") && content.contains(PRUNED_SUFFIX_MARKER)
}

/// Evaluate whether `history` qualifies for a cache-aware batch tool-output prune.
/// Returns `Some(vec![(tool_call_id, placeholder), ...])` only when both the 65%
/// window trigger and proportional minimum-savings batch gate are satisfied.
pub fn plan_batch_tool_prune(
    history: &[RuntimeMessage],
    window: usize,
    estimated_total_tokens: usize,
) -> Option<Vec<(String, String)>> {
    let window = if window == 0 { 200_000 } else { window };
    let trigger_tokens = window.saturating_mul(65) / 100;
    if estimated_total_tokens < trigger_tokens || history.len() < 4 {
        return None;
    }

    let protect_floor = 40_000.min(window.saturating_mul(30) / 100);
    let savings_floor = 20_000.min(window.saturating_mul(15) / 100);
    let protect_tail_tokens = (window.saturating_mul(20) / 100).max(protect_floor);
    let min_prune_savings = (window.saturating_mul(10) / 100).max(savings_floor);

    // Find the protected recent tail cutoff.
    let mut tail_tokens = 0usize;
    let mut cutoff_idx = history.len();
    for (idx, message) in history.iter().enumerate().rev() {
        if idx == 0 && message.role().is_none() {
            break;
        }
        tail_tokens = tail_tokens.saturating_add(estimate_runtime_message_tokens(message));
        cutoff_idx = idx;
        if tail_tokens >= protect_tail_tokens {
            break;
        }
    }
    if cutoff_idx <= 1 {
        return None;
    }

    // Collect tool call names & arguments across the eligible prefix.
    let mut call_meta: HashMap<&str, (&str, &Value)> = HashMap::new();
    for message in &history[..cutoff_idx] {
        let Some(model) = message.model_message() else {
            continue;
        };
        if model.role == ModelRole::Assistant {
            for part in &model.content {
                if let MessagePart::ToolCall {
                    id,
                    name,
                    arguments,
                    ..
                } = part
                {
                    call_meta.insert(id.as_str(), (name.as_str(), arguments));
                }
            }
        }
    }

    let mut pruned = Vec::new();
    let mut total_saved_tokens = 0usize;

    for message in &history[..cutoff_idx] {
        let Some(model) = message.model_message() else {
            continue;
        };
        if model.role != ModelRole::Tool {
            continue;
        }
        for part in &model.content {
            let MessagePart::ToolResult {
                tool_call_id,
                content,
                ..
            } = part
            else {
                continue;
            };
            if content.len() <= MIN_PRUNABLE_TOOL_CHARS || is_already_pruned(content) {
                continue;
            }
            let Some((raw_name, args)) = call_meta.get(tool_call_id.as_str()).copied() else {
                continue;
            };
            if !is_prunable_tool_name(raw_name) {
                continue;
            }
            let display_tool = canonical_display_tool(raw_name);
            let target_hint = summarize_target_hint(args);
            let lines = content.lines().count().max(1);
            let kb = content.len() as f64 / 1024.0;
            let placeholder = format!(
                "[Earlier {display_tool} output{target_hint} ({lines} lines, {kb:.1} KB) {PRUNED_SUFFIX_MARKER} Call {display_tool} again if exact lines are needed.]"
            );
            let before_tokens = estimate_tokens(content);
            let after_tokens = estimate_tokens(&placeholder);
            if before_tokens > after_tokens {
                total_saved_tokens =
                    total_saved_tokens.saturating_add(before_tokens - after_tokens);
                pruned.push((tool_call_id.clone(), placeholder));
            }
        }
    }

    (total_saved_tokens >= min_prune_savings && !pruned.is_empty()).then_some(pruned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::history::import_history;
    use serde_json::json;

    fn make_tool_turn(call_id: &str, name: &str, args: Value, output: &str) -> Vec<RuntimeMessage> {
        import_history(vec![
            json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{
                    "id": call_id,
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": args.to_string(),
                    }
                }]
            }),
            json!({
                "role": "tool",
                "tool_call_id": call_id,
                "content": output,
            }),
        ])
    }

    #[test]
    fn prunes_old_heavy_outputs_once_threshold_met_and_protects_recent_tail_and_skills() {
        let mut history = vec![RuntimeMessage::system("system")];
        // Old read output (~120k chars -> ~30k tokens)
        let big_read = "fn example() { let x = 1; }\n".repeat(4_500);
        history.extend(make_tool_turn(
            "call_old_read",
            "read",
            json!({"path": "src/engine.rs"}),
            &big_read,
        ));
        // Old skill output (must NEVER be pruned!)
        let big_skill = "<skill_content>important workflow</skill_content>\n".repeat(500);
        history.extend(make_tool_turn(
            "call_skill",
            "skill",
            json!({"name": "deploy"}),
            &big_skill,
        ));
        // Protected recent tail (~50k tokens)
        let recent_read = "const LINE: usize = 42;\n".repeat(8_500);
        history.extend(make_tool_turn(
            "call_recent_read",
            "read",
            json!({"path": "src/recent.rs"}),
            &recent_read,
        ));

        let window = 200_000;
        // Below 65% window (130k): does not trigger
        assert!(plan_batch_tool_prune(&history, window, 110_000).is_none());

        // At 140k (>= 65% of 200k): prunes `call_old_read`, keeps `call_skill` and `call_recent_read`!
        let plan = plan_batch_tool_prune(&history, window, 140_000).expect("batch prune triggers");
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].0, "call_old_read");
        assert!(plan[0].1.contains("src/engine.rs"));
        assert!(plan[0].1.contains("pruned for context space."));
    }

    #[test]
    fn proportional_thresholds_scale_up_for_one_million_context_windows() {
        let mut history = vec![RuntimeMessage::system("system")];
        let medium_read = "line content here\n".repeat(6_000); // ~27k tokens
        history.extend(make_tool_turn(
            "call_1",
            "read",
            json!({"path": "a.rs"}),
            &medium_read,
        ));
        let tail = "recent work\n".repeat(15_000); // ~45k tokens
        history.extend(make_tool_turn(
            "call_tail",
            "read",
            json!({"path": "b.rs"}),
            &tail,
        ));

        // On a 1M window, 20% tail protection = 200k and min savings = 100k, so 27k is NOT prematurely forgotten!
        assert!(plan_batch_tool_prune(&history, 1_000_000, 700_000).is_none());
    }
}
