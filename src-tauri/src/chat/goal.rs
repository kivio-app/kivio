//! Compatibility for saved Goal metadata. New turns use Persistent exclusively.
//! A legacy management request must never launch or cancel an unrelated model run.

use crate::chat::types::{Conversation, GoalState, GoalStatus};
use crate::host::AppHandle;
use crate::state::AppState;
use serde_json::Value;

pub fn is_running(status: GoalStatus) -> bool {
    matches!(status, GoalStatus::Active | GoalStatus::Verifying)
}

#[cfg(test)]
pub(crate) fn attach_legacy_goal(conversation: &mut Conversation, objective: &str) -> GoalState {
    let goal: GoalState = serde_json::from_value(serde_json::json!({
       "id":"g", "version":1, "objective":objective, "status":"active",
       "created_at":10, "updated_at":20
    }))
    .unwrap();
    conversation.goal_state = Some(goal.clone());
    goal
}

pub(crate) fn workspace_busy(state: &AppState, conversation_id: &str) -> bool {
    state.sub_agents.jobs.has_running_in_root(conversation_id)
        || state
            .background_commands_handle()
            .pending_owners()
            .iter()
            .any(|owner| {
                owner == conversation_id
                    || state
                        .sub_agents
                        .registry
                        .find_by_child_conversation(owner)
                        .is_some_and(|(root, _)| root == conversation_id)
            })
}

pub fn emit_goal_state(app: &AppHandle, conversation: &Conversation) {
    crate::chat::protocol::emit_conversation_event(
        app,
        &conversation.id,
        conversation.revision,
        crate::chat::protocol::ChatConversationEvent::GoalUpdated {
            goal_state: conversation.goal_state.as_ref().map(Into::into),
        },
    );
}

pub async fn pause_unfinished_after_restart(app: &AppHandle) -> Result<usize, String> {
    crate::chat::repository::repository(app)
        .pause_unfinished_goals_after_restart(app)
        .await
        .map_err(crate::chat::repository::repository_error)
}

async fn mutate_goal(
    app: &AppHandle,
    conversation_id: &str,
    f: impl FnOnce(&mut GoalState) -> Result<(), String>,
) -> Result<Conversation, String> {
    let c = crate::chat::repository::repository(app)
        .mutate(app, conversation_id, |c| {
            let g = c.goal_state.as_mut().ok_or("No Goal exists")?;
            f(g)
        })
        .await
        .map_err(crate::chat::repository::repository_error)?;
    emit_goal_state(app, &c);
    Ok(c)
}

#[cfg_attr(feature = "desktop", tauri::command)]
pub async fn chat_get_goal(app: AppHandle, conversation_id: String) -> Result<Value, String> {
    Ok(response(crate::chat::storage::load_conversation(
        &app,
        &conversation_id,
    )?))
}

#[cfg_attr(feature = "desktop", tauri::command)]
pub async fn chat_pause_goal(app: AppHandle, conversation_id: String) -> Result<Value, String> {
    let c = mutate_goal(&app, &conversation_id, |g| {
        if is_running(g.status) {
            g.version += 1;
            g.status = GoalStatus::Paused;
            g.status_reason = Some("Paused by user".into());
            g.active_run_id = None;
        }
        Ok(())
    })
    .await?;
    Ok(response(c))
}

#[cfg_attr(feature = "desktop", tauri::command)]
pub async fn chat_cancel_goal(app: AppHandle, conversation_id: String) -> Result<Value, String> {
    let c = mutate_goal(&app, &conversation_id, |g| {
        g.version += 1;
        g.status = GoalStatus::Cancelled;
        g.status_reason = Some("Cancelled by user".into());
        g.active_run_id = None;
        Ok(())
    })
    .await?;
    Ok(response(c))
}

fn response(mut c: Conversation) -> Value {
    crate::chat::commands::catalog::strip_transcripts_for_frontend(&mut c);
    serde_json::json!({"success":true,"goalState":c.goal_state,"conversation":c})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn child_jobs_and_their_background_commands_keep_only_their_root_busy() {
        use crate::native_tools::{BackgroundCommand, BackgroundCommandStatus};
        let state = crate::state::test_app_state();
        let (job, _) =
            state
                .sub_agents
                .jobs
                .register("root", None, "subagent-root-Leaf", "general", "work");
        assert!(workspace_busy(&state, "root"));
        assert!(!workspace_busy(&state, "other"));
        state.sub_agents.jobs.settle(&job, Ok("done".into()));
        assert!(!workspace_busy(&state, "root"));

        let worker = serde_json::from_value(serde_json::json!({
            "id":"Leaf","root":"root","parentId":"Worker","generation":1,
            "displayName":"Leaf","agentType":"task","status":"idle","depth":2,
            "childConversationId":"subagent-root-Leaf","sessionFile":"Leaf.jsonl",
            "outputFile":"Leaf.md","lastActivity":0,"published":true
        }))
        .unwrap();
        state.sub_agents.registry.register(worker);
        let commands = state.background_commands_handle();
        commands.register(BackgroundCommand {
            job_id: "writer".into(),
            conversation_id: Some("subagent-root-Leaf".into()),
            pid: None,
            command: "writer".into(),
            cwd: ".".into(),
            log_path: Default::default(),
            status: BackgroundCommandStatus::Running,
            started_at: std::time::SystemTime::now(),
            kill_tx: None,
            reaped: None,
        });
        assert!(workspace_busy(&state, "root"));
        assert!(!workspace_busy(&state, "other"));
        commands.complete("writer", BackgroundCommandStatus::Exited { code: Some(0) });
        assert!(!workspace_busy(&state, "root"));
    }

    #[test]
    fn completion_metadata_preserves_old_goals_and_round_trips_through_protocol() {
        let mut goal: GoalState = serde_json::from_value(serde_json::json!({
            "id":"g", "version":1, "objective":"Deliver a plan", "status":"completed",
            "created_at":10, "updated_at":20
        }))
        .unwrap();
        assert_eq!(goal.completed_at, None);
        assert_eq!(goal.completed_message_id, None);
        goal.completed_at = Some(18);
        goal.completed_message_id = Some("result".into());
        let saved: GoalState =
            serde_json::from_value(serde_json::to_value(&goal).unwrap()).unwrap();
        assert_eq!(saved, goal);
        let event = serde_json::to_value(crate::chat::protocol::ChatGoalStatePayload::from(&saved))
            .unwrap();
        assert_eq!(event["completedAt"], 18);
        assert_eq!(event["completedMessageId"], "result");
        assert_eq!(event["updatedAt"], 20);
    }
}
