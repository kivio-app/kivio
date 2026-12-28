//! Tauri & Remote Web IPC adapters for Child-Session subagents.

use kivio_agent_sdk::agent::subagent::SubagentTaskArgs;

use super::{
    registry::AgentStatus,
    runner::{resume_child_conversation, run_child_session, ChildLaunchSpec},
    view::{
        self, SubagentRoster, SubagentSendReceipt, SubagentTranscriptCursor,
        SubagentTranscriptPage, SubagentView,
    },
    MAIN_AGENT_ID,
};
use crate::host::{AppHandle, Manager};
use crate::state::AppState;

async fn roster(app: &AppHandle, root: &str) -> Result<SubagentRoster, String> {
    view::hydrate_persisted_children(app, root).await?;
    let state = app.state::<AppState>();
    let agents: Vec<SubagentView> = state
        .sub_agents
        .registry
        .list(root)
        .into_iter()
        .map(|record| view::project(app, record))
        .collect();
    let running_count = agents
        .iter()
        .filter(|agent| agent.status == AgentStatus::Running)
        .count();
    Ok(SubagentRoster {
        agents,
        running_count,
    })
}

#[cfg_attr(feature = "desktop", tauri::command)]
pub async fn chat_subagent_snapshot(
    app: AppHandle,
    conversation_id: String,
) -> Result<SubagentRoster, String> {
    roster(&app, &conversation_id).await
}

#[cfg_attr(feature = "desktop", tauri::command)]
pub fn chat_subagent_waiting(
    state: crate::host::State<'_, AppState>,
    conversation_id: String,
) -> bool {
    !state.sub_agents.user_interrupted(&conversation_id)
        && state.sub_agents.jobs.has_running_in_root(&conversation_id)
}

#[cfg_attr(feature = "desktop", tauri::command)]
pub async fn chat_subagent_open(
    app: AppHandle,
    conversation_id: String,
    agent_id: String,
    expected_generation: u64,
) -> Result<SubagentView, String> {
    let state = app.state::<AppState>();
    let record = state
        .sub_agents
        .registry
        .resolve(&conversation_id, &agent_id)
        .ok_or("Agent not found")?;
    if expected_generation > 0 && record.generation != expected_generation {
        return Err("Agent changed. Refresh its snapshot.".into());
    }
    Ok(view::project(&app, record))
}

#[cfg_attr(feature = "desktop", tauri::command)]
pub async fn chat_subagent_send(
    app: AppHandle,
    conversation_id: String,
    agent_id: String,
    expected_generation: u64,
    content: String,
) -> Result<SubagentSendReceipt, String> {
    let state = app.state::<AppState>();
    let record = state
        .sub_agents
        .registry
        .resolve(&conversation_id, &agent_id)
        .ok_or("Agent not found")?;
    if expected_generation > 0 && record.generation != expected_generation {
        return Err("Agent changed. Refresh its snapshot.".into());
    }
    if content.trim().is_empty() {
        return Err("Message content cannot be empty.".into());
    }

    let parent = crate::chat::repository::repository(&app)
        .get(&app, &conversation_id)
        .await
        .map_err(crate::chat::repository::repository_error)?;
    let settings = state.settings_read().clone();
    let cwd = crate::chat::storage::resolve_conversation_working_directory(
        &app,
        &parent,
        &settings.chat_tools.native_tools.working_directory,
    )?;
    let catalog = state
        .chat_resources()
        .resource_catalog(
            &app,
            &conversation_id,
            &settings.chat_tools.skill_scan_paths,
            Some(&cwd),
            false,
        )
        .await?;
    let definition = crate::agents::find_definition(&catalog.agents, &record.agent_type)
        .cloned()
        .unwrap_or_else(|| crate::agents::builtin_agent_definitions().remove(1));

    let mut base_tools = crate::mcp::types::list_native_builtin_tool_defs(
        &settings.chat_tools.native_tools,
        crate::mcp::registry::web_search_configured(&settings),
        crate::settings::chat_memory_tools_enabled(&settings),
    );
    base_tools.extend(crate::mcp::registry::list_skill_tool_defs(&settings));

    let session_id = record.child_conversation_id.clone();
    let child = resume_child_conversation(
        &app,
        &settings,
        &conversation_id,
        MAIN_AGENT_ID,
        &session_id,
    )
    .await?;
    let (job_id, cancel_rx) = state.sub_agents.jobs.register(
        &conversation_id,
        None,
        &session_id,
        &definition.name,
        "follow-up",
    );
    let spec = ChildLaunchSpec {
        root_conversation_id: conversation_id.clone(),
        parent_agent_id: MAIN_AGENT_ID.to_string(),
        parent_run_id: String::new(),
        parent_generation: 0,
        parent_tool_call_id: String::new(),
        parent_depth: 0,
        parent_plan_state: parent.agent_plan_state.clone(),
        parent_tools: base_tools,
        parent_mcp_tool_ids: Vec::new(),
        parent_mcp_server_ids: Vec::new(),
        approval_policy: settings
            .chat_tools
            .approval_for_project(parent.project_id.as_deref())
            .to_string(),
        interactive_host: false,
        definition,
        args: SubagentTaskArgs {
            agent: record.agent_type.clone(),
            description: "follow-up".into(),
            prompt: content,
            session_id: Some(session_id.clone()),
            background: true,
            runtime: None,
            project_id: None,
            worktree: false,
            item_number: None,
        },
        progress: None,
    };

    let app_bg = app.clone();
    let job_id_bg = job_id.clone();
    crate::host::async_runtime::spawn(async move {
        let res = run_child_session(&app_bg, spec, child, Some(cancel_rx))
            .await
            .map(|o| o.content);
        app_bg
            .state::<AppState>()
            .sub_agents
            .jobs
            .settle(&job_id_bg, res);
    });

    Ok(SubagentSendReceipt {
        id: job_id,
        recipient: session_id,
        status: "running".into(),
    })
}

#[cfg_attr(feature = "desktop", tauri::command)]
pub async fn chat_subagent_kill(
    app: AppHandle,
    conversation_id: String,
    agent_id: String,
    expected_generation: u64,
) -> Result<SubagentView, String> {
    let state = app.state::<AppState>();
    let record = state
        .sub_agents
        .registry
        .resolve(&conversation_id, &agent_id)
        .ok_or("Agent not found")?;
    if expected_generation > 0 && record.generation != expected_generation {
        return Err("Agent changed. Refresh its snapshot.".into());
    }
    state
        .sub_agents
        .jobs
        .cancel_session(&conversation_id, &record.child_conversation_id);
    state.cancel_chat_generation(&record.child_conversation_id);
    let updated = state
        .sub_agents
        .registry
        .update(&conversation_id, &record.id, |rec| {
            rec.status = AgentStatus::Aborted;
            rec.run_id = None;
            rec.last_outcome = Some("aborted".into());
        })
        .unwrap_or(record);
    let revision = crate::chat::storage::conversation_file_path(&app, &conversation_id)
        .ok()
        .and_then(|path| {
            crate::chat::storage::conversation_file_revision(&path)
                .ok()
                .flatten()
        })
        .unwrap_or(0);
    crate::chat::protocol::emit_conversation_event(
        &app,
        &conversation_id,
        revision,
        crate::chat::protocol::ChatConversationEvent::SubagentActivityAdded,
    );
    Ok(view::project(&app, updated))
}

#[cfg_attr(feature = "desktop", tauri::command)]
pub async fn chat_subagent_park(
    app: AppHandle,
    conversation_id: String,
    agent_id: String,
    expected_generation: u64,
) -> Result<SubagentView, String> {
    let state = app.state::<AppState>();
    let record = state
        .sub_agents
        .registry
        .resolve(&conversation_id, &agent_id)
        .ok_or("Agent not found")?;
    if expected_generation > 0 && record.generation != expected_generation {
        return Err("Agent changed. Refresh its snapshot.".into());
    }
    let next_status = if record.status == AgentStatus::Running {
        AgentStatus::Running
    } else {
        AgentStatus::Parked
    };
    let updated = state
        .sub_agents
        .registry
        .set_status(&conversation_id, &record.id, next_status)
        .unwrap_or(record);
    Ok(view::project(&app, updated))
}

#[cfg_attr(feature = "desktop", tauri::command)]
pub async fn chat_subagent_transcript(
    app: AppHandle,
    conversation_id: String,
    agent_id: String,
    expected_generation: u64,
    cursor: Option<SubagentTranscriptCursor>,
) -> Result<SubagentTranscriptPage, String> {
    view::transcript(
        &app,
        &conversation_id,
        &agent_id,
        expected_generation,
        cursor,
    )
    .await
}

#[cfg_attr(feature = "desktop", tauri::command)]
pub async fn chat_subagent_activity(
    app: AppHandle,
    conversation_id: String,
) -> Result<Vec<view::SubagentActivity>, String> {
    view::activity(&app, &conversation_id).await
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentRoleSummary {
    id: String,
    name: String,
    description: String,
    source: String,
    unsupported: Vec<String>,
}

#[cfg_attr(feature = "desktop", tauri::command)]
pub async fn chat_subagent_roles(
    app: AppHandle,
    conversation_id: Option<String>,
) -> Result<Vec<SubagentRoleSummary>, String> {
    let state = app.state::<AppState>();
    let definitions = if let Some(root) = conversation_id {
        crate::chat::storage::validate_conversation_id(&root)?;
        let conversation = crate::chat::storage::load_conversation(&app, &root)?;
        let settings = state.settings_read().clone();
        let cwd = crate::chat::storage::resolve_conversation_working_directory(
            &app,
            &conversation,
            &settings.chat_tools.native_tools.working_directory,
        )?;
        state
            .chat_resources()
            .resource_catalog(
                &app,
                &root,
                &settings.chat_tools.skill_scan_paths,
                Some(&cwd),
                false,
            )
            .await?
            .agents
            .clone()
    } else {
        let app = app.clone();
        crate::host::async_runtime::spawn_blocking(move || {
            let plugins = crate::plugins::packages::discover_active()?;
            let user = crate::agents::user_agents_dir(&app)?;
            Ok::<_, String>(crate::agents::load_agent_definitions(
                Some(&user),
                None,
                &plugins,
            ))
        })
        .await
        .map_err(|error| format!("Could not read subagent roles: {error}"))??
    };
    Ok(definitions
        .into_iter()
        .map(|role| SubagentRoleSummary {
            id: role.id,
            name: role.name,
            description: role.description,
            source: role.source,
            unsupported: role.unsupported,
        })
        .collect())
}
