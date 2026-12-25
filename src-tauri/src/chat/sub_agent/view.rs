//! Subagent UI projection and legacy IRC message replay formatting.

use serde_json::{json, Value};

use crate::host::{AppHandle, Manager};
use crate::state::AppState;

use super::registry::AgentRecord;

pub use kivio_host_core::chat_types::{
    SubagentActivity, SubagentActivityKind, SubagentIrcMessage, SubagentRoster,
    SubagentSendReceipt, SubagentTranscriptCursor, SubagentTranscriptEntry, SubagentTranscriptKind,
    SubagentTranscriptPage, SubagentView,
};

/// Replay compatibility helper for historical conversations containing legacy `irc_message` rows.
pub fn model_input(incoming: &SubagentIrcMessage) -> Value {
    let from = super::delivery::escape_harness_tags(&incoming.from_agent);
    let body = super::delivery::escape_harness_tags(&incoming.content);
    let content = format!("<subagent_message from=\"{from}\">\n{body}\n</subagent_message>");
    let mut input = super::delivery::report_input(&content);
    input["_ui_message_id"] = json!(format!("subagent-irc-{}", incoming.id));
    input[super::delivery::REPORT_MESSAGE_ID_KEY] = json!(format!("subagent-irc-{}", incoming.id));
    input
}

pub fn project(_app: &AppHandle, record: AgentRecord) -> SubagentView {
    let progress = Some(json!({
        "model": record.model,
        "sessionId": record.child_conversation_id,
        "requests": record.requests,
        "status": record.last_outcome,
    }));
    SubagentView {
        id: record.id,
        parent_id: record.parent_id,
        generation: record.generation,
        display_name: record.display_name,
        agent_type: record.agent_type,
        status: record.status,
        depth: record.depth,
        last_activity: record.last_activity,
        activity: record.activity,
        model: record.model,
        progress,
        revivable: true,
        revive_error: None,
    }
}

pub(crate) async fn hydrate_persisted_children(app: &AppHandle, root: &str) -> Result<(), String> {
    crate::chat::storage::validate_conversation_id(root)?;
    if !crate::chat::storage::conversation_file_path(app, root)?.exists() {
        return Err(format!("对话不存在：{root}"));
    }
    let persisted_ids = kivio_chat_core::storage::list_persisted_subagent_child_ids(app, root);
    if persisted_ids.is_empty() {
        return Ok(());
    }
    let state = app.state::<AppState>();
    let artifacts = super::registry::artifacts_dir(app, root)?;
    for child_id in persisted_ids {
        if state.sub_agents.registry.get(root, &child_id).is_some() {
            continue;
        }
        let Ok(child) = crate::chat::repository::repository(app)
            .get(app, &child_id)
            .await
        else {
            continue;
        };
        let agent_type = child
            .assistant_id
            .as_deref()
            .and_then(|id| id.strip_prefix("subagent:"))
            .unwrap_or("general")
            .to_string();
        let parent_id = child
            .forked_from
            .as_ref()
            .map(|o| o.message_id.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or(super::MAIN_AGENT_ID)
            .to_string();
        let last_outcome = child
            .messages
            .iter()
            .rev()
            .find(|m| m.role == "assistant")
            .and_then(|m| m.stream_outcome.as_deref())
            .map(|o| match o {
                "error" => "failed".to_string(),
                "cancelled" => "aborted".to_string(),
                _ => "completed".to_string(),
            });
        state.sub_agents.registry.ensure_hydrated(AgentRecord {
            id: child_id.clone(),
            root: root.to_string(),
            parent_id,
            generation: 0,
            display_name: child.title.clone(),
            agent_type,
            status: super::registry::AgentStatus::Idle,
            depth: 1,
            child_conversation_id: child_id.clone(),
            run_id: None,
            cwd: None,
            model: (!child.model.is_empty()).then_some(child.model),
            requests: child
                .messages
                .iter()
                .filter(|m| m.role == "assistant")
                .count() as u32,
            last_outcome,
            steps: Vec::new(),
            session_file: artifacts.join(format!("{child_id}.jsonl")),
            output_file: artifacts.join(format!("{child_id}.md")),
            last_activity: child.updated_at * 1000,
            activity: None,
            published: true,
        });
    }
    Ok(())
}

pub async fn transcript(
    app: &AppHandle,
    root: &str,
    id: &str,
    expected_generation: u64,
    cursor: Option<SubagentTranscriptCursor>,
) -> Result<SubagentTranscriptPage, String> {
    crate::chat::storage::validate_conversation_id(root)?;
    let _ = hydrate_persisted_children(app, root).await;
    let state = app.state::<AppState>();
    let live_record = state.sub_agents.registry.resolve(root, id);
    let (child_id, generation) = if let Some(record) = live_record.as_ref() {
        (record.child_conversation_id.clone(), record.generation)
    } else if super::is_subagent_conversation_id(id) {
        (id.to_string(), expected_generation)
    } else {
        return Err("Agent not found".into());
    };

    let child = crate::chat::repository::repository(app)
        .get(app, &child_id)
        .await
        .map_err(|_| "Subagent session not found".to_string())?;
    if child
        .forked_from
        .as_ref()
        .is_none_or(|origin| origin.conversation_id != root)
    {
        return Err("Subagent session does not belong to this conversation".into());
    }

    let mut all_entries = Vec::new();
    for (msg_idx, msg) in child.messages.iter().enumerate() {
        if !msg.content.trim().is_empty() {
            all_entries.push(SubagentTranscriptEntry {
                id: format!("msg-{msg_idx}"),
                kind: SubagentTranscriptKind::Message,
                role: msg.role.clone(),
                content: msg.content.clone(),
                timestamp: Some(msg.timestamp * 1000),
            });
        }
        for (tool_idx, call) in msg.tool_calls.iter().enumerate() {
            let args = serde_json::to_string(&call.arguments).unwrap_or_default();
            all_entries.push(SubagentTranscriptEntry {
                id: format!("msg-{msg_idx}-tool-{tool_idx}"),
                kind: SubagentTranscriptKind::Message,
                role: "tool".into(),
                content: format!("{}\n{args}", call.name),
                timestamp: Some(msg.timestamp * 1000),
            });
        }
    }
    if let Some(record) = live_record
        .as_ref()
        .filter(|r| r.status == super::registry::AgentStatus::Running)
    {
        for (step_idx, step) in record.steps.iter().enumerate() {
            all_entries.push(SubagentTranscriptEntry {
                id: format!("live-step-{step_idx}"),
                kind: SubagentTranscriptKind::Message,
                role: "tool".into(),
                content: step.clone(),
                timestamp: Some(record.last_activity),
            });
        }
    }

    let live_step_count = live_record
        .as_ref()
        .filter(|r| r.status == super::registry::AgentStatus::Running)
        .map_or(0, |r| r.steps.len());
    let file_id = format!("conv-rev-{}-{live_step_count}", child.revision);
    let reset = cursor
        .as_ref()
        .is_some_and(|c| c.offset as usize > all_entries.len());
    let start = if reset {
        0
    } else {
        cursor.as_ref().map_or(0, |c| c.offset as usize)
    };
    let entries = all_entries.into_iter().skip(start).collect::<Vec<_>>();
    let next_offset = (start + entries.len()) as u64;

    Ok(SubagentTranscriptPage {
        id: id.to_string(),
        generation,
        cursor: SubagentTranscriptCursor {
            file_id,
            offset: next_offset,
        },
        reset,
        entries,
        has_more: false,
    })
}

pub(crate) async fn activity(app: &AppHandle, root: &str) -> Result<Vec<SubagentActivity>, String> {
    hydrate_persisted_children(app, root).await?;
    let records = app.state::<AppState>().sub_agents.registry.list(root);
    let mut rows = Vec::new();
    for record in records.into_iter().rev().take(32) {
        let Ok(child) = crate::chat::repository::repository(app)
            .get(app, &record.child_conversation_id)
            .await
        else {
            continue;
        };
        for (msg_idx, msg) in child.messages.iter().enumerate() {
            let ts = Some(msg.timestamp * 1000);
            for (tool_idx, call) in msg.tool_calls.iter().enumerate() {
                rows.push(SubagentActivity {
                    agent_id: record.id.clone(),
                    entry_id: format!("msg-{msg_idx}-tool-{tool_idx}"),
                    kind: SubagentActivityKind::Tool,
                    summary: call.name.clone(),
                    timestamp: ts,
                });
            }
            if msg.role == "assistant" && !msg.content.trim().is_empty() {
                let summary: String = msg
                    .content
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .take(240)
                    .collect();
                rows.push(SubagentActivity {
                    agent_id: record.id.clone(),
                    entry_id: format!("msg-{msg_idx}"),
                    kind: SubagentActivityKind::Response,
                    summary,
                    timestamp: ts,
                });
            }
        }
    }
    rows.reverse();
    rows.truncate(200);
    Ok(rows)
}
