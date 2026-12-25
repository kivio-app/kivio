//! Child-Session subagent execution engine (ADR-0010).
//!
//! Creates or resumes a persisted `conv_sub_<uuid>` `Conversation` and runs a
//! standard `session_policy::run_session` turn under the parent's workspace ceiling.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use kivio_agent_sdk::agent::subagent::{
    SubagentOutcomeStatus, SubagentRunOutcome, SubagentTaskArgs,
};
use kivio_tools::native_tools::discover_workspace_instructions;
use serde_json::{json, Value};
use tokio::sync::watch;
use uuid::Uuid;

use crate::agents::AgentDefinition;
use crate::chat::agent::control::{AgentRunControl, AgentRunHandle, InputAdmission, StopAdmission};
use crate::chat::agent::events::{
    AgentEvent, AgentEventKind, AgentEventSink, AgentRunIdentity, EventDelivery, InputKind,
};
use crate::chat::agent::history::RuntimeMessage;
use crate::chat::agent::SteeringMessage;
use crate::chat::types::{
    AgentPlanState, AgentRuntimeConfig, AgentRuntimeKind, ChatMessage, Conversation, ForkOrigin,
};
use crate::host::{AppHandle, Manager};
use crate::mcp::ChatToolDefinition;
use crate::settings::{ModelProvider, Settings};
use crate::state::AppState;

use super::registry::{now_ms, AgentRecord, AgentStatus};
use super::{is_subagent_conversation_id, SUBAGENT_CONV_PREFIX};

pub(crate) struct ChildLaunchSpec {
    pub root_conversation_id: String,
    pub parent_agent_id: String,
    pub parent_run_id: String,
    pub parent_generation: u64,
    pub parent_tool_call_id: String,
    pub parent_depth: u8,
    pub parent_provider_id: String,
    pub parent_model: String,
    pub parent_plan_state: AgentPlanState,
    pub parent_tools: Vec<ChatToolDefinition>,
    pub parent_mcp_tool_ids: Vec<(String, String)>,
    pub parent_mcp_server_ids: Vec<String>,
    pub approval_policy: String,
    pub interactive_host: bool,
    pub definition: AgentDefinition,
    pub args: SubagentTaskArgs,
    pub progress: Option<crate::chat::agent::execute::ToolProgress>,
}

pub(crate) fn resolve_child_model(
    settings: &Settings,
    parent_provider_id: &str,
    parent_model: &str,
    agent_name: Option<&str>,
    selected: Option<&str>,
) -> Result<(ModelProvider, String, Option<String>), String> {
    if let Some(name) = agent_name {
        if let Some(Some(candidates)) = settings.chat_tools.task_agent_model_overrides.get(name) {
            for candidate in candidates {
                let trimmed = candidate.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(resolved) = resolve_single_child_model(
                    settings,
                    parent_provider_id,
                    parent_model,
                    Some(trimmed),
                    true,
                ) {
                    return Ok(resolved);
                }
            }
        }
    }
    resolve_single_child_model(settings, parent_provider_id, parent_model, selected, false)
}

fn resolve_single_child_model(
    settings: &Settings,
    parent_provider_id: &str,
    parent_model: &str,
    selected: Option<&str>,
    strict_override: bool,
) -> Result<(ModelProvider, String, Option<String>), String> {
    let parent = || {
        settings
            .get_provider(parent_provider_id)
            .cloned()
            .ok_or_else(|| "Parent chat provider not found".to_string())
    };
    let selected = selected.map(str::trim).filter(|s| !s.is_empty());
    if let Some(raw) = selected.filter(|m| !m.starts_with('@')) {
        if raw.eq_ignore_ascii_case("inherit") {
            return Ok((parent()?, parent_model.to_string(), None));
        }
        if let Some((prov_id, model_name)) = raw.split_once('/') {
            if let Some(provider) = settings
                .get_provider(prov_id.trim())
                .filter(|p| p.enabled && p.authentication_ready())
            {
                return Ok((provider.clone(), model_name.trim().to_string(), None));
            }
            if strict_override {
                return Err("Override provider unavailable".into());
            }
        }
        return Ok((parent()?, raw.to_string(), None));
    }
    let role = match selected.and_then(|m| m.strip_prefix('@')).unwrap_or("task") {
        "fast" | "smol" => "smol",
        "slow" => "slow",
        "task" => "task",
        other => {
            return Err(format!(
                "Unknown model role '@{other}'. Use @smol, @slow, or @task."
            ));
        }
    };
    let configured = |key: &str| {
        settings
            .chat_tools
            .sub_agent_models
            .get(key)
            .filter(|sel| !sel.provider_id.is_empty() && !sel.model.is_empty())
    };
    if let Some(selection) = configured(role).or_else(|| configured("task")) {
        if let Some(provider) = settings
            .get_provider(&selection.provider_id)
            .filter(|p| p.enabled && p.authentication_ready())
        {
            return Ok((
                provider.clone(),
                selection.model.clone(),
                selection.thinking_level.clone(),
            ));
        }
    }
    Ok((parent()?, parent_model.to_string(), None))
}

/// Ensure a persisted child `conv_sub_<uuid>` conversation exists and belongs to `root_conversation_id`.
pub(crate) async fn ensure_child_conversation(
    app: &AppHandle,
    root_conversation_id: &str,
    parent_agent_id: &str,
    requested_session_id: Option<&str>,
    definition: &AgentDefinition,
    description: &str,
    provider_id: &str,
    model: &str,
) -> Result<Conversation, String> {
    let repo = crate::chat::repository::repository(app);
    let parent = repo
        .get(app, root_conversation_id)
        .await
        .map_err(crate::chat::repository::repository_error)?;

    if let Some(session_id) = requested_session_id {
        if !is_subagent_conversation_id(session_id) {
            return Err(format!(
                "Invalid subagent `session_id` `{session_id}` (expected `{SUBAGENT_CONV_PREFIX}*`)."
            ));
        }
        if session_id == parent_agent_id {
            return Err("A subagent cannot resume its own active `session_id`.".to_string());
        }
        let child = repo
            .get(app, session_id)
            .await
            .map_err(|_| format!("Subagent session `{session_id}` was not found."))?;
        let Some(origin) = child.forked_from.as_ref() else {
            return Err(format!(
                "Subagent session `{session_id}` does not belong to this conversation."
            ));
        };
        if origin.conversation_id != root_conversation_id {
            return Err(format!(
                "Subagent session `{session_id}` does not belong to this conversation."
            ));
        }
        if parent_agent_id != super::MAIN_AGENT_ID
            && !origin.message_id.is_empty()
            && origin.message_id != parent_agent_id
        {
            return Err(format!(
                "Subagent session `{session_id}` belongs to another parent agent in this conversation."
            ));
        }
        return Ok(child);
    }

    let now = chrono::Local::now().timestamp();
    let child_id = format!("{SUBAGENT_CONV_PREFIX}{}", Uuid::new_v4().simple());
    let mut child = Conversation {
        id: child_id,
        revision: 0,
        goal_state: None,
        agent_runtime: AgentRuntimeConfig {
            kind: AgentRuntimeKind::Builtin,
            ..Default::default()
        },
        builtin_history: None,
        external_history: None,
        agent_handoffs: Vec::new(),
        external_cwd: parent.external_cwd.clone(),
        worktree: parent.worktree.clone(),
        runtime_locked: false,
        title: format!("@{} · {}", definition.name, description.trim()),
        provider_id: provider_id.to_string(),
        model: model.to_string(),
        messages: Vec::new(),
        active_skill_id: None,
        assistant_id: Some(format!("subagent:{}", definition.id)),
        assistant_snapshot: None,
        created_at: now,
        updated_at: now,
        pinned: false,
        archived: false,
        folder: None,
        project_id: parent.project_id.clone(),
        set_id: None,
        bot_id: parent.bot_id.clone(),
        context_state: Default::default(),
        agent_todo_state: Default::default(),
        agent_plan_state: Default::default(),
        knowledge_base_ids: parent.knowledge_base_ids.clone(),
        force_knowledge_search: parent.force_knowledge_search,
        additional_directories: parent.additional_directories.clone(),
        thinking_level: definition.thinking_level.clone(),
        web_search_mode: parent.web_search_mode,
        reply_models: Vec::new(),
        group_selections: HashMap::new(),
        forked_from: Some(ForkOrigin {
            display_after_message_id: None,
            conversation_id: root_conversation_id.to_string(),
            message_id: parent_agent_id.to_string(),
            title: parent.title.clone(),
        }),
    };
    crate::chat::session_history::ensure_migrated(&mut child)?;
    repo.create(app, child)
        .await
        .map_err(crate::chat::repository::repository_error)
}

struct CompositeChildControl {
    app: AppHandle,
    root_conversation_id: String,
    parent_generation: Option<u64>,
    child_conversation_id: String,
    child_generation: u64,
    cancel_rx: Option<watch::Receiver<bool>>,
}

impl AgentRunControl for CompositeChildControl {
    fn active(&self) -> bool {
        if let Some(rx) = &self.cancel_rx {
            if *rx.borrow() {
                return false;
            }
        }
        let state = self.app.state::<AppState>();
        if let Some(parent_gen) = self.parent_generation {
            if !state
                .chat_runtime()
                .is_generation_active(&self.root_conversation_id, parent_gen)
            {
                return false;
            }
        }
        state
            .chat_runtime()
            .is_generation_active(&self.child_conversation_id, self.child_generation)
    }

    fn stop(&self) -> StopAdmission {
        self.app
            .state::<AppState>()
            .cancel_chat_generation(&self.child_conversation_id);
        StopAdmission::Requested
    }

    fn submit(&self, _kind: InputKind, _message: SteeringMessage) -> InputAdmission {
        InputAdmission::Unsupported
    }

    fn take(&self, _kind: InputKind) -> Vec<SteeringMessage> {
        Vec::new()
    }

    fn wait_inactive(&self) -> crate::chat::agent::AgentHostFuture<'_, ()> {
        Box::pin(async move {
            let state = self.app.state::<AppState>();
            let mut cancel_rx = self.cancel_rx.clone();
            let child_wait = state
                .chat_runtime()
                .wait_for_generation_inactive(&self.child_conversation_id, self.child_generation);
            tokio::pin!(child_wait);

            match (self.parent_generation, cancel_rx.as_mut()) {
                (Some(parent_gen), Some(rx)) => {
                    let parent_wait = state
                        .chat_runtime()
                        .wait_for_generation_inactive(&self.root_conversation_id, parent_gen);
                    tokio::select! {
                        _ = &mut child_wait => {}
                        _ = parent_wait => {}
                        _ = async {
                            while !*rx.borrow() {
                                if rx.changed().await.is_err() {
                                    std::future::pending::<()>().await;
                                }
                            }
                        } => {}
                    }
                }
                (Some(parent_gen), None) => {
                    let parent_wait = state
                        .chat_runtime()
                        .wait_for_generation_inactive(&self.root_conversation_id, parent_gen);
                    tokio::select! {
                        _ = &mut child_wait => {}
                        _ = parent_wait => {}
                    }
                }
                (None, Some(rx)) => {
                    tokio::select! {
                        _ = &mut child_wait => {}
                        _ = async {
                            while !*rx.borrow() {
                                if rx.changed().await.is_err() {
                                    std::future::pending::<()>().await;
                                }
                            }
                        } => {}
                    }
                }
                (None, None) => {
                    child_wait.await;
                }
            }
        })
    }
}

#[derive(Default)]
struct LiveSteps {
    steps: Vec<String>,
    preview: String,
    requests: u32,
}

struct ChildAgentHost {
    app: AppHandle,
    root_conversation_id: String,
    parent_run_id: String,
    parent_generation: u64,
    parent_tool_call_id: String,
    child_session_id: String,
    agent_name: String,
    model: String,
    generation: u64,
    child_run_id: String,
    depth: u8,
    interactive_approval: bool,
    progress: Option<crate::chat::agent::execute::ToolProgress>,
    live: Mutex<LiveSteps>,
}

impl ChildAgentHost {
    fn emit_progress(&self, status: &str, final_preview: Option<&str>) {
        let (steps, preview, requests) = {
            let guard = self.live.lock().unwrap_or_else(|e| e.into_inner());
            let preview = final_preview
                .map(str::to_string)
                .unwrap_or_else(|| guard.preview.clone());
            (guard.steps.clone(), preview, guard.requests)
        };
        let _ = self.app.state::<AppState>().sub_agents.registry.update(
            &self.root_conversation_id,
            &self.child_session_id,
            |rec| {
                rec.requests = requests;
                rec.steps.clone_from(&steps);
            },
        );
        let detail = json!({
            "requests": requests,
            "model": self.model,
            "sessionId": self.child_session_id,
            "status": status,
        });
        let preview_opt = (!preview.trim().is_empty())
            .then(|| preview.trim().chars().take(400).collect::<String>());

        if let (Some(tool_progress), Some(text)) = (&self.progress, preview_opt.as_ref()) {
            tool_progress.report_output(text.clone());
        }

        if !self.parent_run_id.is_empty() && !self.parent_tool_call_id.is_empty() {
            crate::chat::protocol::emit_run_event_or_live(
                &self.app,
                &self.root_conversation_id,
                &self.parent_run_id,
                crate::chat::protocol::ChatRunEvent::SubagentUpdated {
                    external_session_id: Some(self.child_session_id.clone()),
                    parent_tool_call_id: self.parent_tool_call_id.clone(),
                    task_id: self.child_session_id.clone(),
                    name: self.agent_name.clone(),
                    model: Some(self.model.clone()),
                    generation: Some(self.generation),
                    child_run_id: Some(self.child_run_id.clone()),
                    progress: Some(detail),
                    depth: self.depth,
                    status: status.to_string(),
                    preview: preview_opt,
                    steps,
                },
            );
        }
    }
}

impl AgentEventSink for ChildAgentHost {
    fn on_event(&self, event: &AgentEvent<'_>) -> EventDelivery {
        let mut changed = false;
        {
            let mut guard = self.live.lock().unwrap_or_else(|e| e.into_inner());
            match &event.kind {
                AgentEventKind::StepStarted { .. } => {
                    guard.requests = guard.requests.saturating_add(1);
                    changed = true;
                }
                AgentEventKind::Content { delta, .. } if !delta.is_empty() => {
                    guard.preview.push_str(delta);
                    if guard.preview.len() > 1200 {
                        let tail: String = guard.preview.chars().rev().take(600).collect();
                        guard.preview = tail.chars().rev().collect();
                    }
                }
                AgentEventKind::ToolStarted { name, .. } => {
                    let step = format!("{name} · running");
                    if guard.steps.len() >= 24 {
                        guard.steps.remove(0);
                    }
                    guard.steps.push(step);
                    changed = true;
                }
                AgentEventKind::ToolEnded {
                    name, cancelled, ..
                } => {
                    let label =
                        format!("{name} · {}", if *cancelled { "cancelled" } else { "done" });
                    if let Some(last) = guard
                        .steps
                        .iter_mut()
                        .rev()
                        .find(|s| s.starts_with(&format!("{name} · ")))
                    {
                        *last = label;
                    } else {
                        guard.steps.push(label);
                    }
                    changed = true;
                }
                _ => {}
            }
        }
        if changed {
            self.emit_progress("running", None);
        }
        EventDelivery::Accepted
    }
}

impl crate::chat::agent::AgentHost for ChildAgentHost {}

impl crate::chat::tool_runtime::ApplicationHost for ChildAgentHost {
    fn supports_interactive_approval(&self) -> bool {
        self.interactive_approval
    }

    fn request_tool_approval<'a>(
        &'a self,
        ctx: &'a crate::chat::tool_runtime::ToolExecutionContext<'a>,
        record: &'a crate::chat::agent::content::AgentToolCall,
    ) -> crate::chat::agent::AgentHostFuture<'a, bool> {
        Box::pin(async move {
            if !self.interactive_approval
                || self.parent_run_id.is_empty()
                || self.parent_generation == 0
            {
                return false;
            }
            let state = self.app.state::<AppState>();
            let interaction_id = Uuid::new_v4().to_string();
            let projected =
                crate::chat::agent_presentation::project_tool(record, Some(&self.parent_run_id));
            let child_cancel = state
                .chat_runtime()
                .wait_for_generation_inactive(&self.child_session_id, ctx.generation);
            if let Some(scope) = ctx.bot_tools {
                let signature = crate::chat::tool_runtime::tool_signature(
                    &projected.source,
                    projected.server_id.as_deref(),
                    &projected.name,
                );
                let fut = crate::chat::commands::interaction::request_bot_tool_approval(
                    &self.app,
                    &state,
                    &self.root_conversation_id,
                    &self.parent_run_id,
                    self.parent_generation,
                    &projected,
                    &interaction_id,
                    &scope.bot_id,
                    signature.as_deref(),
                );
                return tokio::select! {
                    approved = fut => approved,
                    _ = child_cancel => {
                        state.chat_interactions().cancel_tool_approval(&interaction_id);
                        crate::chat::commands::interaction::withdraw_tool_confirm(&self.app, &interaction_id);
                        false
                    }
                };
            }
            let fut = crate::chat::commands::interaction::request_tool_approval(
                &self.app,
                &state,
                &self.root_conversation_id,
                &self.parent_run_id,
                self.parent_generation,
                &projected,
                &interaction_id,
            );
            tokio::select! {
                approved = fut => approved,
                _ = child_cancel => {
                    state.chat_interactions().cancel_tool_approval(&interaction_id);
                    crate::chat::commands::interaction::withdraw_tool_confirm(&self.app, &interaction_id);
                    false
                }
            }
        })
    }

    fn request_session_consent<'a>(
        &'a self,
        ctx: &'a crate::chat::tool_runtime::ToolExecutionContext<'a>,
    ) -> crate::chat::agent::AgentHostFuture<'a, bool> {
        Box::pin(async move {
            if !self.interactive_approval
                || self.parent_run_id.is_empty()
                || self.parent_generation == 0
            {
                return true;
            }
            let state = self.app.state::<AppState>();
            let child_cancel = state
                .chat_runtime()
                .wait_for_generation_inactive(&self.child_session_id, ctx.generation);
            let fut = crate::chat::commands::interaction::request_session_consent(
                &self.app,
                &state,
                ctx.tool_conversation_id,
                &self.parent_run_id,
                self.parent_generation,
            );
            tokio::select! {
                approved = fut => approved,
                _ = child_cancel => false,
            }
        })
    }

    fn request_user_response<'a>(
        &'a self,
        _ctx: &'a crate::chat::tool_runtime::ToolExecutionContext<'a>,
        _record: &'a crate::chat::agent::content::AgentToolCall,
        _prompt: crate::chat::ask_user::AskUserPromptPayload,
    ) -> crate::chat::agent::AgentHostFuture<'a, crate::chat::ask_user::AskUserResponseResult> {
        Box::pin(async { crate::chat::ask_user::cancelled_response() })
    }
}

struct ChildToolDispatcher {
    app: AppHandle,
    skills: crate::skills::SkillRunContext,
}

impl crate::chat::tool_runtime::ToolDispatcher for ChildToolDispatcher {
    fn read_workspace<'a>(
        &'a self,
        ctx: &'a crate::chat::tool_runtime::ToolExecutionContext<'a>,
    ) -> crate::chat::agent::AgentHostFuture<'a, Option<crate::native_tools::NativeToolWorkspace>>
    {
        Box::pin(async move {
            let directory = self
                .app
                .state::<AppState>()
                .settings_read()
                .chat_tools
                .native_tools
                .working_directory
                .clone();
            crate::mcp::registry::resolve_native_workspace(
                &self.app,
                &directory,
                Some((ctx.tool_conversation_id, ctx.run_id)),
            )
            .await
            .ok()
        })
    }

    fn call<'a>(
        &'a self,
        progress: &'a crate::chat::agent::execute::ToolProgress,
        ctx: &'a crate::chat::tool_runtime::ToolExecutionContext<'a>,
        tool: &'a ChatToolDefinition,
        arguments: Value,
    ) -> crate::chat::agent::ToolExecutorFuture<'a> {
        Box::pin(async move {
            let args_copy = arguments.clone();
            let native_ctx = crate::mcp::registry::NativeToolContext::from_execution(ctx, progress);
            let output = crate::mcp::registry::call_tool(
                &self.app,
                &self.app.state::<AppState>(),
                tool,
                arguments,
                Some(&self.skills),
                Some(native_ctx),
            )
            .await?;
            crate::chat::tool_output::prepare(
                &self.app,
                ctx.tool_conversation_id,
                ctx.message_id,
                tool,
                &args_copy,
                output,
                ctx.vault_redactions,
            )
            .await
        })
    }
}

pub(crate) async fn run_child_session(
    app: &AppHandle,
    spec: ChildLaunchSpec,
    existing_child: Option<Conversation>,
    cancel_rx: Option<watch::Receiver<bool>>,
) -> Result<SubagentRunOutcome, String> {
    let state = app.state::<AppState>();
    let mut settings = state.settings_read().clone();
    settings
        .chat_tools
        .approval_policy
        .clone_from(&spec.approval_policy);
    if spec.args.background {
        settings.chat_tools.task_async_enabled = false;
    }

    let (provider, resolved_model, alias_thinking) = resolve_child_model(
        &settings,
        &spec.parent_provider_id,
        &spec.parent_model,
        Some(spec.definition.name.as_str()),
        spec.definition.model.as_deref(),
    )?;

    let child = match existing_child {
        Some(conv) => conv,
        None => {
            ensure_child_conversation(
                app,
                &spec.root_conversation_id,
                &spec.parent_agent_id,
                spec.args.session_id.as_deref(),
                &spec.definition,
                &spec.args.description,
                &provider.id,
                &resolved_model,
            )
            .await?
        }
    };
    if child.id == spec.parent_agent_id {
        return Err("A subagent cannot resume its own active `session_id`.".to_string());
    }

    let repo = crate::chat::repository::repository(app);
    let parent_conv = repo
        .get(app, &spec.root_conversation_id)
        .await
        .map_err(crate::chat::repository::repository_error)?;
    let cwd = crate::chat::storage::resolve_conversation_working_directory(
        app,
        &parent_conv,
        &settings.chat_tools.native_tools.working_directory,
    )?;

    let catalog = state
        .chat_resources()
        .resource_catalog(
            app,
            &spec.root_conversation_id,
            &settings.chat_tools.skill_scan_paths,
            Some(&cwd),
            false,
        )
        .await?;

    let child_depth = spec.parent_depth.saturating_add(1);
    let mut child_tools = spec.parent_tools.clone();
    if let Some(task_tool) = child_tools
        .iter_mut()
        .find(|t| t.source == "native" && t.name == super::TASK_TOOL_NAME)
    {
        *task_tool = super::task::tool_definition_with_policy(
            &catalog.agents,
            &settings,
            spec.definition.spawns.as_deref(),
        );
    }
    crate::chat::tool_filter::filter_tools_for_agent(
        &mut child_tools,
        &spec.definition,
        child_depth,
        settings.chat_tools.task_max_recursion_depth,
    );
    if crate::chat::plan::is_plan_mode(&spec.parent_plan_state) {
        crate::chat::commands::apply_agent_plan_tool_filter(&mut child_tools, true);
    }
    crate::chat::commands::move_mcp_tools_to_end(&mut child_tools);
    crate::chat::tool_on_demand::configure_tools(
        &mut child_tools,
        settings.chat_tools.tools_on_demand,
    );

    let child_id = child.id.clone();
    let child_run_id = format!("subrun-{}", Uuid::new_v4());
    let artifacts = super::registry::artifacts_dir(app, &spec.root_conversation_id)?;
    let record = state.sub_agents.registry.try_claim_running(AgentRecord {
        id: child_id.clone(),
        root: spec.root_conversation_id.clone(),
        parent_id: spec.parent_agent_id.clone(),
        generation: 0,
        display_name: format!("{} ({})", spec.definition.name, spec.args.description),
        agent_type: spec.definition.name.clone(),
        status: AgentStatus::Running,
        depth: child_depth,
        child_conversation_id: child_id.clone(),
        run_id: Some(child_run_id.clone()),
        cwd: Some(cwd.clone()),
        model: Some(resolved_model.clone()),
        requests: 0,
        last_outcome: None,
        steps: Vec::new(),
        session_file: artifacts.join(format!("{child_id}.jsonl")),
        output_file: artifacts.join(format!("{child_id}.md")),
        last_activity: now_ms(),
        activity: Some(spec.args.description.clone()),
        published: true,
    })?;
    let child_generation = state.chat_runtime().begin_generation(&child_id);

    if !spec.parent_run_id.is_empty() && !spec.parent_tool_call_id.is_empty() {
        crate::chat::protocol::record_subagent_started(
            app,
            &record,
            &spec.parent_run_id,
            &spec.parent_tool_call_id,
        )
        .await;
    }

    // Persist user prompt into the child Conversation and SessionHistory.
    let user_msg_id = format!("msg_user_{}", Uuid::new_v4());
    let assistant_msg_id = format!("msg_asst_{}", Uuid::new_v4());
    let now_secs = chrono::Local::now().timestamp();
    let user_message: ChatMessage = serde_json::from_value(json!({
        "id": user_msg_id,
        "role": "user",
        "content": spec.args.prompt,
        "timestamp": now_secs,
    }))
    .map_err(|e| e.to_string())?;
    let user_fact = RuntimeMessage::text(
        crate::chat::model::ModelRole::User,
        spec.args.prompt.clone(),
    );
    let provider_id_for_child = provider.id.clone();
    let model_for_child = resolved_model.clone();
    let child = repo
        .mutate(app, &child_id, |latest| {
            crate::chat::session_history::ensure_migrated(latest)?;
            crate::chat::session_history::admit_input(latest, &user_message.id, vec![user_fact])?;
            latest.messages.push(user_message);
            latest.provider_id = provider_id_for_child;
            latest.model = model_for_child;
            latest.updated_at = now_secs;
            Ok(())
        })
        .await
        .map_err(crate::chat::repository::repository_error)?;

    let mut history = crate::chat::session_history::history(&child)?;
    let source_anchor = history.active_leaf();
    let system_prompt = if spec.definition.system_prompt.trim().is_empty() {
        "You are a focused subagent executing a delegated task. Return a clear, accurate response."
            .to_string()
    } else {
        spec.definition.system_prompt.clone()
    };
    history.set_system_prompt(&system_prompt);

    // Build runtime context: working directory + on-demand tool catalog + AGENTS.md rules.
    let mut runtime_ctx = format!("Working directory: {}", cwd.display());
    let on_demand_catalog = crate::chat::tool_on_demand::catalog(&child_tools);
    if !on_demand_catalog.trim().is_empty() {
        runtime_ctx.push_str("\n\n");
        runtime_ctx.push_str(&on_demand_catalog);
    }
    let global_dir = app.path().app_data_dir().ok();
    let exclude_dirs: Vec<PathBuf> = parent_conv
        .bot_id
        .as_deref()
        .and_then(|bot_id| crate::bots::resolve_bot_home(app, bot_id).ok())
        .into_iter()
        .collect();
    let discovered =
        discover_workspace_instructions(global_dir.as_deref(), Some(&cwd), &exclude_dirs);
    if let Some(block) = discovered.format_runtime_block() {
        let tracker = state
            .chat_resources()
            .file_tracker(&child_id, Some(cwd.clone()));
        tracker.seed_loaded_instructions(discovered.loaded_files.iter().cloned());
        for file_path in &discovered.loaded_files {
            tracker.record_disk_file(file_path);
        }
        runtime_ctx.push_str("\n\n");
        runtime_ctx.push_str(&block);
    }

    let thinking_level = match spec.definition.thinking_level.as_deref() {
        Some("inherit") | None => alias_thinking.or_else(|| parent_conv.thinking_level.clone()),
        Some("auto") => None,
        Some(other) => Some(other.to_string()),
    };
    let thinking_enabled =
        thinking_level.as_deref() != Some("off") && settings.chat.thinking_enabled;
    let effective_thinking_level = thinking_level.filter(|lvl| lvl != "off");

    let max_output_tokens = crate::chat::model_metadata::chat_max_output_tokens_on_wire(
        Some(&provider),
        &resolved_model,
        settings.chat.max_output_tokens,
    );
    let max_steps = spec.definition.max_steps.unwrap_or(40);
    let bot_tools = crate::chat::tool_runtime::BotToolScope::for_conversation(app, &parent_conv)?;
    let language = crate::settings::resolve_chat_language(&settings);

    let host = Arc::new(ChildAgentHost {
        app: app.clone(),
        root_conversation_id: spec.root_conversation_id.clone(),
        parent_run_id: spec.parent_run_id.clone(),
        parent_generation: spec.parent_generation,
        parent_tool_call_id: spec.parent_tool_call_id.clone(),
        child_session_id: child_id.clone(),
        agent_name: spec.definition.name.clone(),
        model: resolved_model.clone(),
        generation: record.generation,
        child_run_id: child_run_id.clone(),
        depth: child_depth,
        interactive_approval: !spec.args.background && spec.interactive_host,
        progress: spec.progress.clone(),
        live: Mutex::new(LiveSteps::default()),
    });
    host.emit_progress("running", None);

    let dispatcher = Arc::new(ChildToolDispatcher {
        app: app.clone(),
        skills: crate::skills::for_run(catalog.skills.clone()),
    });

    let parent_generation =
        (!spec.args.background && spec.parent_generation > 0).then_some(spec.parent_generation);
    let control = Arc::new(CompositeChildControl {
        app: app.clone(),
        root_conversation_id: spec.root_conversation_id.clone(),
        parent_generation,
        child_conversation_id: child_id.clone(),
        child_generation,
        cancel_rx,
    });
    let handle = AgentRunHandle::new(
        AgentRunIdentity {
            conversation_id: &child_id,
            run_id: &child_run_id,
            message_id: &assistant_msg_id,
            generation: child_generation,
        },
        control,
    );

    let config = Box::new(crate::chat::session_policy::ApplicationRunConfig {
        state: state.inner(),
        provider_runtime: None,
        todo_state: Default::default(),
        conversation_id: child_id.clone(),
        tool_conversation_id: spec.root_conversation_id.clone(),
        depth: child_depth,
        interactive_host: !spec.args.background && spec.interactive_host,
        run_id: child_run_id.clone(),
        message_id: assistant_msg_id.clone(),
        generation: child_generation,
        provider,
        model: resolved_model.clone(),
        history,
        runtime_context: Some(runtime_ctx),
        bot_turn_context: None,
        request_projection: None,
        tools: child_tools,
        blocked_tool_calls: Vec::new(),
        plan_state: spec.parent_plan_state.clone(),
        mcp_tool_ids: spec.parent_mcp_tool_ids.clone(),
        mcp_server_ids: spec.parent_mcp_server_ids.clone(),
        settings: settings.clone(),
        effective_chat_tools: settings.chat_tools.clone(),
        bot_tools,
        language,
        thinking_enabled,
        thinking_level: effective_thinking_level,
        web_search_mode: parent_conv
            .web_search_mode
            .unwrap_or(crate::chat::types::WebSearchMode::Off),
        max_output_tokens,
        max_model_steps: Some(max_steps),
        retry_attempts: 2,
        provider_tools_fallback_prompt: crate::chat::agent_preparation::PreparedChatPrompt {
            system: system_prompt,
            context: String::new(),
        },
        initial_cache_usage: None,
        initial_anchor_total_tokens: None,
        initial_anchor_trailing_estimate: 0,
    });

    let run_outcome = crate::chat::session_policy::run_session(
        config,
        host.clone(),
        dispatcher,
        host.as_ref(),
        handle,
    )
    .await;

    state
        .chat_runtime()
        .finish_reply_generation(&child_id, &child_run_id, child_generation);

    let (status, partial_or_full) = match run_outcome {
        Ok(res) => (SubagentOutcomeStatus::Completed, Some(res)),
        Err(crate::chat::session_policy::ApplicationRunError::Failed { cause, partial }) => {
            let status = match &cause {
                kivio_agent_sdk::agent::AgentFailure::LimitExceeded {
                    limit: kivio_agent_sdk::agent::error::RunLimit::ModelSteps,
                } => SubagentOutcomeStatus::MaxStepsReached,
                kivio_agent_sdk::agent::AgentFailure::Model { source, .. }
                    if source.kind == crate::chat::model::ModelErrorKind::Cancelled =>
                {
                    SubagentOutcomeStatus::Cancelled
                }
                other => SubagentOutcomeStatus::Failed(other.to_string()),
            };
            (status, Some(*partial))
        }
        Err(crate::chat::session_policy::ApplicationRunError::Admission(err)) => (
            SubagentOutcomeStatus::Failed(
                kivio_agent_sdk::agent::AgentRunError::Admission(err).to_string(),
            ),
            None,
        ),
    };

    let steps_used = host.live.lock().unwrap_or_else(|e| e.into_inner()).requests;
    let mut final_content = String::new();

    if let Some(res) = partial_or_full {
        final_content.clone_from(&res.content);
        let (projected_tools, projected_segments) =
            crate::chat::agent_presentation::project_snapshot(
                &res.tool_records,
                &res.segments,
                Some(&child_run_id),
            );
        let outcome_str = match &status {
            SubagentOutcomeStatus::Completed | SubagentOutcomeStatus::MaxStepsReached => {
                "completed"
            }
            SubagentOutcomeStatus::Cancelled => "cancelled",
            SubagentOutcomeStatus::Failed(_) => "error",
        };
        let assistant_msg = crate::chat::commands::build_assistant_message(
            assistant_msg_id.clone(),
            res.content,
            res.reasoning,
            Vec::new(),
            projected_tools,
            res.api_messages,
            projected_segments,
            None,
            Some("send"),
            Some(outcome_str),
            res.usage,
            res.last_step_usage,
            None,
            None,
        );
        let clean_history = crate::chat::draft_journal::interrupted_snapshot(&res.history)
            .ok()
            .map(|snap| snap.into_history());
        let _ = repo
            .mutate(app, &child_id, move |latest_child| {
                if let Some(hist) = clean_history {
                    let _ = crate::chat::session_history::commit_completed_run(
                        latest_child,
                        &assistant_msg_id,
                        &hist,
                        source_anchor,
                        true,
                    );
                }
                latest_child.messages.push(assistant_msg);
                latest_child.updated_at = chrono::Local::now().timestamp();
                Ok(())
            })
            .await;
    }

    let (agent_status, ui_status) = match &status {
        SubagentOutcomeStatus::Completed | SubagentOutcomeStatus::MaxStepsReached => {
            (AgentStatus::Idle, "completed")
        }
        SubagentOutcomeStatus::Cancelled => (AgentStatus::Aborted, "aborted"),
        SubagentOutcomeStatus::Failed(_) => (AgentStatus::Idle, "failed"),
    };
    let final_steps = host
        .live
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .steps
        .clone();
    let _ = state
        .sub_agents
        .registry
        .update(&spec.root_conversation_id, &child_id, |rec| {
            rec.status = agent_status;
            rec.run_id = None;
            rec.requests = steps_used;
            rec.last_outcome = Some(ui_status.to_string());
            rec.steps = final_steps;
        });
    state.chat_resources().forget(&child_id);
    host.emit_progress(ui_status, Some(&final_content));

    if matches!(status, SubagentOutcomeStatus::Cancelled) {
        return Err("cancelled".to_string());
    }

    Ok(SubagentRunOutcome {
        session_id: child_id,
        agent: spec.definition.name,
        description: spec.args.description,
        content: final_content,
        steps_used,
        status,
    })
}
