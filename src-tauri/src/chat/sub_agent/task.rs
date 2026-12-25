//! Unified `task` tool definition, delegation guidance, and foreground/background dispatch.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use kivio_agent_sdk::agent::subagent::{
    build_task_model_tool, format_subagent_tool_output, parse_task_arguments,
    SubagentOutcomeStatus, SubagentProfileSummary, TASK_TOOL_NAME,
};
use serde_json::{json, Value};
use tokio::sync::{oneshot, watch};

use crate::agents::{find_definition, is_read_only_definition, AgentDefinition};
use crate::host::Manager;
use crate::mcp::native_registry::NativeToolFuture;
use crate::mcp::types::{ChatToolDefinition, McpToolCallResult};
use crate::settings::{ChatToolsConfig, Settings};

use super::runner::{
    ensure_child_conversation, resolve_child_model, run_child_session, ChildLaunchSpec,
};
use super::{SubAgentCallCtx, MAIN_AGENT_ID};

#[derive(Default)]
pub(crate) struct Admission {
    roots: Mutex<HashMap<String, Arc<SessionAdmission>>>,
}

#[derive(Default)]
struct SessionAdmission {
    state: Mutex<AdmissionState>,
}

#[derive(Default)]
struct AdmissionState {
    max: usize,
    active: usize,
    next_ticket: u64,
    retired: bool,
    queue: VecDeque<(u64, oneshot::Sender<Permit>, Option<crate::host::AppHandle>)>,
}

impl Admission {
    fn root(&self, root: &str) -> Arc<SessionAdmission> {
        self.roots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(root.to_string())
            .or_default()
            .clone()
    }

    pub(crate) async fn acquire(
        &self,
        app: &crate::host::AppHandle,
        root: &str,
        cancel: &mut watch::Receiver<bool>,
    ) -> Option<Permit> {
        let max = app
            .state::<crate::state::AppState>()
            .settings_read()
            .chat_tools
            .task_max_concurrency;
        self.root(root)
            .enqueue_with_app(max, Some(app))
            .wait(cancel)
            .await
    }

    pub(crate) fn is_retired(&self, root: &str) -> bool {
        self.roots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(root)
            .is_some_and(|session| {
                session
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .retired
            })
    }

    pub(crate) fn remove_root(&self, root: &str) {
        let session = self.root(root);
        let mut state = session.state.lock().unwrap_or_else(|e| e.into_inner());
        state.retired = true;
        state.queue.clear();
    }
}

impl SessionAdmission {
    fn enqueue_with_app(
        self: &Arc<Self>,
        max: usize,
        app: Option<&crate::host::AppHandle>,
    ) -> Ticket {
        let (sender, receiver) = oneshot::channel();
        let (id, grants) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.max = max;
            state.next_ticket += 1;
            let id = state.next_ticket;
            if !state.retired {
                state.queue.push_back((id, sender, app.cloned()));
            }
            (id, state.grants())
        };
        self.send_grants(grants);
        Ticket {
            root: self.clone(),
            id,
            receiver,
        }
    }

    fn send_grants(
        self: &Arc<Self>,
        grants: Vec<(oneshot::Sender<Permit>, Option<crate::host::AppHandle>)>,
    ) {
        for (sender, app) in grants {
            let _ = sender.send(Permit {
                root: self.clone(),
                app,
            });
        }
    }

    fn release(self: &Arc<Self>, max: Option<usize>) {
        let grants = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(max) = max {
                state.max = max;
            }
            state.active = state.active.saturating_sub(1);
            state.grants()
        };
        self.send_grants(grants);
    }
}

impl AdmissionState {
    fn grants(&mut self) -> Vec<(oneshot::Sender<Permit>, Option<crate::host::AppHandle>)> {
        let mut grants = Vec::new();
        while self.max == 0 || self.active < self.max {
            let Some((_, sender, app)) = self.queue.pop_front() else {
                break;
            };
            if !sender.is_closed() {
                self.active += 1;
                grants.push((sender, app));
            }
        }
        grants
    }
}

struct Ticket {
    root: Arc<SessionAdmission>,
    id: u64,
    receiver: oneshot::Receiver<Permit>,
}

impl Ticket {
    async fn wait(mut self, cancel: &mut watch::Receiver<bool>) -> Option<Permit> {
        loop {
            if *cancel.borrow() {
                return None;
            }
            tokio::select! {
                biased;
                changed = cancel.changed() => {
                    if changed.is_err() || *cancel.borrow() { return None; }
                }
                permit = &mut self.receiver => {
                    let permit = permit.ok()?;
                    return if *cancel.borrow() { None } else { Some(permit) };
                }
            }
        }
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let mut state = self.root.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(index) = state.queue.iter().position(|(id, _, _)| *id == self.id) {
            state.queue.remove(index);
        }
    }
}

pub(crate) struct Permit {
    root: Arc<SessionAdmission>,
    app: Option<crate::host::AppHandle>,
}

impl Drop for Permit {
    fn drop(&mut self) {
        let max = self.app.as_ref().map(|app| {
            app.state::<crate::state::AppState>()
                .settings_read()
                .chat_tools
                .task_max_concurrency
        });
        self.root.release(max);
    }
}

struct SpawnPolicy<'a> {
    allowed: Option<Vec<&'a str>>,
}

impl<'a> SpawnPolicy<'a> {
    fn new(spawns: Option<&'a str>) -> Self {
        let spawns = spawns.unwrap_or("*").trim();
        Self {
            allowed: (spawns != "*").then(|| {
                spawns
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect()
            }),
        }
    }

    fn default_agent(&self) -> &str {
        self.allowed
            .as_ref()
            .and_then(|names| names.first().copied())
            .unwrap_or("general")
    }

    fn allows(&self, definition: &AgentDefinition) -> bool {
        self.allowed.as_ref().is_none_or(|names| {
            names.iter().any(|name| {
                definition.name.eq_ignore_ascii_case(name)
                    || definition.id.eq_ignore_ascii_case(name)
            })
        })
    }

    fn available(&self, definition: &AgentDefinition, settings: &ChatToolsConfig) -> bool {
        self.allows(definition)
            && definition.unsupported.is_empty()
            && settings
                .ensure_subagent_role_enabled(&definition.name)
                .is_ok()
    }

    fn description(&self) -> String {
        match &self.allowed {
            None => "*".into(),
            Some(names) if names.is_empty() => "none (spawns disabled for this agent)".into(),
            Some(names) => names.join(", "),
        }
    }
}

/// How strongly the main prompt recommends subagent fan-out for a model lineage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DelegationBias {
    Eager,
    Balanced,
    Restrained,
    Gated,
}

impl DelegationBias {
    pub fn for_model(model: &str) -> Self {
        let model = model.to_ascii_lowercase();
        let Some(version) = model.match_indices("gpt-").find_map(|(at, tag)| {
            let starts_word = model[..at]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_ascii_alphanumeric());
            starts_word.then(|| &model[at + tag.len()..])
        }) else {
            return Self::Balanced;
        };
        let number = |text: &str| -> Option<u32> {
            let end = text
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(text.len());
            text[..end].parse().ok()
        };
        let Some(major) = number(version) else {
            return Self::Balanced;
        };
        let minor = version
            .trim_start_matches(|c: char| c.is_ascii_digit())
            .strip_prefix('.')
            .and_then(number);
        match (major, minor) {
            (6..10, _) => Self::Restrained,
            (5, Some(6)) => Self::Gated,
            _ => Self::Balanced,
        }
    }
}

/// Concise `# Subagents` guidance injected into Act / Plan prompts when `task` is available.
pub fn delegation_prompt(model: &str, tools: &ChatToolsConfig) -> String {
    delegation_prompt_for_bias(DelegationBias::for_model(model), tools)
}

pub fn delegation_prompt_for_bias(bias: DelegationBias, tools: &ChatToolsConfig) -> String {
    let explore_ok = tools.ensure_subagent_role_enabled("explore").is_ok();
    match bias {
        DelegationBias::Gated => "\
# Subagents
- Do not call `task` unless the user, `AGENTS.md`, or an active skill explicitly asks for subagents. Handle searches and edits directly with `read`, `grep`, `glob`, and `edit`."
            .to_string(),
        DelegationBias::Restrained => format!(
            "# Subagents\n\
- Handle direct lookups, known files, and single-slice edits inline with `read`, `grep`, `glob`, and `edit`.\n\
- Reserve `task` (up to {} concurrent calls) for genuinely independent parallel slices{} — emit multiple `task` calls in one response so they run in parallel and return `<task_result>` directly.",
            tools.task_max_concurrency.max(1),
            if explore_ok {
                " or broad multi-subsystem `explore` searches"
            } else {
                ""
            }
        ),
        DelegationBias::Balanced | DelegationBias::Eager => format!(
            "# Subagents\n\
- Read known files and targeted symbols inline with `read`, `grep`, and `glob`.\n\
- {}Use `task` with `agent: \"general\"` for independent multi-step work slices. Emit parallel `task` calls in the same turn (up to {} concurrent) to gather `<task_result>` inline; pass `session_id` to continue an existing child session.",
            if explore_ok {
                "When investigating unfamiliar subsystems or broad codebase questions, dispatch `task` with `agent: \"explore\"` to keep raw search output out of your main context. "
            } else {
                ""
            },
            tools.task_max_concurrency.max(1),
        ),
    }
}

pub fn tool_definition(defs: &[AgentDefinition], settings: &Settings) -> ChatToolDefinition {
    tool_definition_with_policy(defs, settings, None)
}

pub(crate) fn tool_definition_with_policy(
    defs: &[AgentDefinition],
    settings: &Settings,
    spawns: Option<&str>,
) -> ChatToolDefinition {
    let policy = SpawnPolicy::new(spawns);
    let profiles: Vec<SubagentProfileSummary> = defs
        .iter()
        .filter(|def| policy.available(def, &settings.chat_tools))
        .map(|def| SubagentProfileSummary {
            id: def.id.clone(),
            name: def.name.clone(),
            description: def.description.clone(),
            read_only: is_read_only_definition(def),
        })
        .collect();
    let default_agent = find_definition(defs, policy.default_agent())
        .filter(|def| policy.available(def, &settings.chat_tools))
        .map(|def| def.name.as_str())
        .or_else(|| profiles.first().map(|p| p.name.as_str()));
    let model_tool = build_task_model_tool(
        &profiles,
        default_agent,
        settings.chat_tools.task_async_enabled,
    );
    ChatToolDefinition {
        id: "native__task".into(),
        name: TASK_TOOL_NAME.into(),
        description: model_tool.description,
        source: "native".into(),
        server_id: None,
        server_name: Some("Kivio".into()),
        input_schema: model_tool.input_schema,
        sensitive: false,
        annotations: None,
        output_schema: None,
    }
}

pub(crate) fn require_task_tool(tools: &[ChatToolDefinition]) -> Result<(), String> {
    if tools
        .iter()
        .any(|tool| tool.source == "native" && tool.name == TASK_TOOL_NAME)
    {
        Ok(())
    } else {
        Err("Task dispatch is unavailable in this reply.".into())
    }
}

fn soft_error(content: String) -> McpToolCallResult {
    McpToolCallResult {
        content,
        is_error: true,
        ..Default::default()
    }
}

pub fn dispatch<'a>(ctx: SubAgentCallCtx<'a>) -> NativeToolFuture<'a> {
    Box::pin(async move {
        if let Err(err) = require_task_tool(ctx.native_ctx.run_tools) {
            return Ok(soft_error(err));
        }
        let settings = ctx.state.settings_read().clone();
        let max_depth = settings.chat_tools.task_max_recursion_depth;
        let depth = ctx.native_ctx.depth;
        if (max_depth >= 0 && i32::from(depth) >= max_depth) || depth == u8::MAX {
            return Ok(soft_error(format!(
                "Subagent recursion depth limit reached (depth {depth}, maximum {max_depth})."
            )));
        }

        let plan_mode = crate::chat::plan::is_plan_mode(ctx.native_ctx.plan_state);
        if depth > 0 && plan_mode {
            return Ok(soft_error(
                "Plan-mode subagents cannot spawn additional subagents.".into(),
            ));
        }

        let root = &ctx.native_ctx.conversation_id;
        if ctx.state.sub_agents.admission.is_retired(root) {
            return Err("cancelled".into());
        }

        let default_agent = if plan_mode { "explore" } else { "general" };
        let mut args = match parse_task_arguments(ctx.arguments, default_agent) {
            Ok(parsed) => parsed,
            Err(err) => return Ok(soft_error(err)),
        };

        // Bridge explicit external CLI or worktree isolation requests to orchestration.
        if let Some(runtime) = args.runtime.as_deref().map(str::trim).filter(|r| {
            !r.is_empty() && !r.eq_ignore_ascii_case("builtin") && !r.eq_ignore_ascii_case("kivio")
        }) {
            if plan_mode {
                return Ok(soft_error(
                    "External CLI / worktree delegation is disabled in Plan mode.".into(),
                ));
            }
            if depth > 0 {
                return Ok(soft_error(
                    "External CLI / worktree delegation (`runtime`) is only available from top-level conversations.".into(),
                ));
            }
            if args.session_id.is_some() {
                return Ok(soft_error(
                    "`session_id` resumes builtin child subagents; for external CLI threads use `kivio_thread_send` with the returned `thread_id`.".into(),
                ));
            }
            let delegate_args = if runtime.eq_ignore_ascii_case("worktree") {
                json!({
                    "agent": "kivio",
                    "title": args.description,
                    "task": args.prompt,
                    "mode": "async",
                    "wake_on_completion": args.background,
                    "workspace_strategy": { "kind": "worktree" },
                })
            } else {
                json!({
                    "agent": runtime,
                    "title": args.description,
                    "task": args.prompt,
                    "mode": "async",
                    "wake_on_completion": args.background,
                })
            };
            if args.background {
                return crate::chat::orchestration::Tool::call_native(
                    ctx.app,
                    ctx.native_ctx,
                    "delegate_task",
                    delegate_args,
                )
                .await;
            }
            let receipt_res = crate::chat::orchestration::Tool::call_native(
                ctx.app,
                ctx.native_ctx,
                "delegate_task",
                delegate_args,
            )
            .await?;
            let receipt_val = receipt_res
                .structured_content
                .as_ref()
                .and_then(|v| v.get("kivioMcpResult"))
                .cloned()
                .unwrap_or_else(|| {
                    serde_json::from_str(&receipt_res.content).unwrap_or(Value::Null)
                });
            let Some(task_id) = receipt_val
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_string)
            else {
                return Ok(receipt_res);
            };
            let thread_id = receipt_val
                .get("thread_id")
                .and_then(Value::as_str)
                .unwrap_or(&task_id)
                .to_string();
            let queue = ctx
                .app
                .state::<crate::chat::orchestration_queue::OrchestrationQueue>();
            let gen = ctx.native_ctx.generation;
            let entry = loop {
                let wait_fut = queue.wait(root, &task_id, std::time::Duration::from_secs(30));
                if gen > 0 {
                    let cancel_fut = ctx
                        .state
                        .chat_runtime()
                        .wait_for_generation_inactive(root, gen);
                    tokio::select! {
                        waited = wait_fut => {
                            let current = waited?;
                            if !current.status.is_pending() {
                                break queue.acknowledge(root, &task_id).unwrap_or(current);
                            }
                        }
                        _ = cancel_fut => {
                            let _ = crate::chat::orchestration::Tool::call_native(
                                ctx.app,
                                ctx.native_ctx,
                                "task_cancel",
                                json!({ "id": task_id }),
                            )
                            .await;
                            return Err("cancelled".into());
                        }
                    }
                } else {
                    let current = wait_fut.await?;
                    if !current.status.is_pending() {
                        break queue.acknowledge(root, &task_id).unwrap_or(current);
                    }
                }
            };
            let settled_receipt = crate::chat::orchestration::receipt_with_app(ctx.app, entry)?;
            let summary = settled_receipt
                .get("result")
                .or_else(|| settled_receipt.get("output"))
                .map(|v| match v {
                    Value::String(s) => s.clone(),
                    other => serde_json::to_string_pretty(other).unwrap_or_default(),
                })
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| settled_receipt.to_string());
            let is_err = settled_receipt
                .get("status")
                .and_then(Value::as_str)
                .is_some_and(|st| matches!(st, "failed" | "error" | "cancelled"));
            return Ok(McpToolCallResult {
                content: format!(
                    "<task_result session_id=\"{thread_id}\">\n{summary}\n</task_result>"
                ),
                structured_content: Some(json!({ "kivioMcpResult": settled_receipt })),
                is_error: is_err,
                ..Default::default()
            });
        }

        let parent_conv = crate::chat::repository::repository(ctx.app)
            .get(ctx.app, root)
            .await
            .map_err(crate::chat::repository::repository_error)?;
        let cwd = crate::chat::storage::resolve_conversation_working_directory(
            ctx.app,
            &parent_conv,
            &settings.chat_tools.native_tools.working_directory,
        )?;
        let catalog = ctx
            .state
            .chat_resources()
            .resource_catalog(
                ctx.app,
                root,
                &settings.chat_tools.skill_scan_paths,
                Some(&cwd),
                false,
            )
            .await?;

        let parent_owner = ctx.state.sub_agents.owner_for_run(&ctx.native_ctx.run_id);

        // Validate ownership and lock saved role BEFORE checking spawn policy or plan mode,
        // preventing cross-conversation or intra-root role-swap hijacking via `session_id`.
        if let Some(session_id) = args.session_id.as_deref() {
            if !super::is_subagent_conversation_id(session_id) {
                return Ok(soft_error(format!(
                    "Invalid subagent `session_id` `{session_id}` (expected `{}` prefix).",
                    super::SUBAGENT_CONV_PREFIX
                )));
            }
            if session_id == parent_owner {
                return Ok(soft_error(
                    "A subagent cannot resume its own active `session_id`.".into(),
                ));
            }
            let existing = match crate::chat::repository::repository(ctx.app)
                .get(ctx.app, session_id)
                .await
            {
                Ok(conv) => conv,
                Err(_) => {
                    return Ok(soft_error(format!(
                        "Subagent session `{session_id}` was not found."
                    )));
                }
            };
            let Some(origin) = existing.forked_from.as_ref() else {
                return Ok(soft_error(format!(
                    "Subagent session `{session_id}` does not belong to this conversation."
                )));
            };
            if origin.conversation_id != *root {
                return Ok(soft_error(format!(
                    "Subagent session `{session_id}` does not belong to this conversation."
                )));
            }
            if parent_owner != MAIN_AGENT_ID
                && !origin.message_id.is_empty()
                && origin.message_id != parent_owner
            {
                return Ok(soft_error(format!(
                    "Subagent session `{session_id}` belongs to another parent agent in this conversation."
                )));
            }
            if let Some(saved_role) = existing
                .assistant_id
                .as_deref()
                .and_then(|id| id.strip_prefix("subagent:"))
            {
                args.agent = saved_role.to_string();
            }
        }

        let parent_spawns = if parent_owner == MAIN_AGENT_ID {
            None
        } else {
            ctx.state
                .sub_agents
                .registry
                .get(root, &parent_owner)
                .and_then(|rec| {
                    find_definition(&catalog.agents, &rec.agent_type).and_then(|d| d.spawns.clone())
                })
        };
        let policy = SpawnPolicy::new(parent_spawns.as_deref());

        let Some(definition) = find_definition(&catalog.agents, &args.agent).cloned() else {
            let available = catalog
                .agents
                .iter()
                .filter(|d| policy.available(d, &settings.chat_tools))
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            return Ok(soft_error(format!(
                "Unknown subagent `{}`. Available subagents: {}.",
                args.agent,
                if available.is_empty() {
                    "none"
                } else {
                    &available
                }
            )));
        };

        if !policy.allows(&definition) {
            return Ok(soft_error(format!(
                "Subagent `{}` is not allowed here. Allowed: {}.",
                definition.name,
                policy.description()
            )));
        }
        if let Err(err) = settings
            .chat_tools
            .ensure_subagent_role_enabled(&definition.name)
        {
            return Ok(soft_error(err));
        }
        if !definition.unsupported.is_empty() {
            return Ok(soft_error(format!(
                "Subagent `{}` requires unsupported fields: {}.",
                definition.name,
                definition.unsupported.join(", ")
            )));
        }
        if plan_mode && !is_read_only_definition(&definition) {
            return Ok(soft_error(format!(
                "Plan mode only permits read-only subagents (such as `explore`); `{}` can modify state.",
                definition.name
            )));
        }

        let run_background = args.background && settings.chat_tools.task_async_enabled;
        args.background = run_background;

        let (provider, resolved_model, _) = resolve_child_model(
            &settings,
            &ctx.native_ctx.provider.id,
            ctx.native_ctx.model,
            Some(definition.name.as_str()),
            definition.model.as_deref(),
        )?;
        let child_conv = match ensure_child_conversation(
            ctx.app,
            root,
            &parent_owner,
            args.session_id.as_deref(),
            &definition,
            &args.description,
            &provider.id,
            &resolved_model,
        )
        .await
        {
            Ok(conv) => conv,
            Err(err) => return Ok(soft_error(err)),
        };
        let session_id = child_conv.id.clone();

        let spec = ChildLaunchSpec {
            root_conversation_id: root.clone(),
            parent_agent_id: parent_owner,
            parent_run_id: ctx.native_ctx.run_id.clone(),
            parent_generation: ctx.native_ctx.generation,
            parent_tool_call_id: ctx.native_ctx.tool_call_id.clone().unwrap_or_default(),
            parent_depth: depth,
            parent_provider_id: ctx.native_ctx.provider.id.clone(),
            parent_model: ctx.native_ctx.model.to_string(),
            parent_plan_state: ctx.native_ctx.plan_state.clone(),
            parent_tools: ctx.native_ctx.run_tools.to_vec(),
            parent_mcp_tool_ids: ctx.native_ctx.mcp_tool_ids.to_vec(),
            parent_mcp_server_ids: ctx.native_ctx.mcp_server_ids.to_vec(),
            approval_policy: ctx.native_ctx.approval_policy.to_string(),
            interactive_host: ctx.native_ctx.interactive_host,
            definition: definition.clone(),
            args: args.clone(),
            progress: if run_background {
                None
            } else {
                ctx.native_ctx.progress.clone()
            },
        };

        if run_background {
            let reservation = ctx.state.chat_runtime().active_send_reservation(root);
            let (job_id, mut job_cancel) = ctx.state.sub_agents.jobs.register(
                root,
                reservation.as_deref(),
                &session_id,
                &definition.name,
                &args.description,
            );
            let app = ctx.app.clone();
            let root_owned = root.clone();
            let job_id_owned = job_id.clone();
            crate::host::async_runtime::spawn(async move {
                let state = app.state::<crate::state::AppState>();
                let Some(_permit) = state
                    .sub_agents
                    .admission
                    .acquire(&app, &root_owned, &mut job_cancel)
                    .await
                else {
                    state
                        .sub_agents
                        .jobs
                        .settle(&job_id_owned, Err("cancelled".into()));
                    return;
                };
                let outcome =
                    run_child_session(&app, spec, Some(child_conv), Some(job_cancel)).await;
                let settled = match outcome {
                    Ok(out) => match out.status {
                        SubagentOutcomeStatus::Failed(err) => {
                            Err(if out.content.trim().is_empty() {
                                err
                            } else {
                                format!("{}\n\n[Subagent error: {err}]", out.content)
                            })
                        }
                        _ => Ok(out.content),
                    },
                    Err(err) => Err(err),
                };
                state.sub_agents.jobs.settle(&job_id_owned, settled);
                let revision = crate::chat::storage::conversation_file_path(&app, &root_owned)
                    .ok()
                    .and_then(|path| {
                        crate::chat::storage::conversation_file_revision(&path)
                            .ok()
                            .flatten()
                    })
                    .unwrap_or(0);
                crate::chat::protocol::emit_conversation_event(
                    &app,
                    &root_owned,
                    revision,
                    crate::chat::protocol::ChatConversationEvent::SubagentActivityAdded,
                );
            });

            let structured = json!({
                "async": { "state": "running" },
                "sessionId": session_id,
                "agents": [{
                    "agentId": session_id,
                    "name": definition.name,
                    "jobId": job_id,
                    "sessionId": session_id,
                }],
                "subagentProgressByTask": {
                    (&session_id): {
                        "taskId": session_id,
                        "sessionId": session_id,
                        "name": definition.name,
                        "model": resolved_model,
                        "depth": depth.saturating_add(1),
                        "status": "running",
                    }
                }
            });
            return Ok(McpToolCallResult {
                content: format!(
                    "Background subagent `{}` launched ({}).\n\
task_id: {session_id}\n\
The result will be delivered automatically when complete — continue independent work or end your turn without polling.",
                    definition.name, args.description
                ),
                structured_content: Some(structured),
                ..Default::default()
            });
        }

        // Foreground execution (default): wait for concurrency slot while watching parent cancellation.
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        let app_for_watch = ctx.app.clone();
        let root_for_watch = root.clone();
        let gen_for_watch = ctx.native_ctx.generation;
        let watcher = (gen_for_watch > 0).then(|| {
            crate::host::async_runtime::spawn(async move {
                app_for_watch
                    .state::<crate::state::AppState>()
                    .chat_runtime()
                    .wait_for_generation_inactive(&root_for_watch, gen_for_watch)
                    .await;
                let _ = cancel_tx.send(true);
            })
        });

        let permit = ctx
            .state
            .sub_agents
            .admission
            .acquire(ctx.app, root, &mut cancel_rx)
            .await;
        if let Some(handle) = watcher {
            handle.abort();
        }
        let Some(_permit) = permit else {
            return Err("cancelled".into());
        };

        let outcome = match run_child_session(ctx.app, spec, Some(child_conv), None).await {
            Ok(out) => out,
            Err(err) if err == "cancelled" => return Err(err),
            Err(err) => return Ok(soft_error(err)),
        };
        let is_error = matches!(outcome.status, SubagentOutcomeStatus::Failed(_));
        let status_label = if is_error { "failed" } else { "completed" };
        let recorded = ctx.state.sub_agents.registry.get(root, &outcome.session_id);
        let recorded_steps = recorded
            .as_ref()
            .map(|r| r.steps.clone())
            .unwrap_or_default();
        let recorded_gen = recorded.as_ref().map(|r| r.generation);
        let preview = (!outcome.content.trim().is_empty())
            .then(|| outcome.content.trim().chars().take(400).collect::<String>());
        let structured = json!({
            "sessionId": outcome.session_id,
            "agents": [{
                "agentId": outcome.session_id,
                "name": outcome.agent,
                "sessionId": outcome.session_id,
            }],
            "subagentProgressByTask": {
                (&outcome.session_id): {
                    "taskId": outcome.session_id,
                    "sessionId": outcome.session_id,
                    "name": outcome.agent,
                    "model": resolved_model,
                    "generation": recorded_gen,
                    "depth": depth.saturating_add(1),
                    "status": status_label,
                    "requests": outcome.steps_used,
                    "progress": {
                        "requests": outcome.steps_used,
                        "model": resolved_model,
                        "sessionId": outcome.session_id,
                        "status": status_label,
                    },
                    "steps": recorded_steps,
                    "preview": preview,
                }
            }
        });
        Ok(McpToolCallResult {
            content: format_subagent_tool_output(&outcome),
            structured_content: Some(structured),
            is_error,
            ..Default::default()
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delegation_bias_matches_model_lineages() {
        assert_eq!(
            DelegationBias::for_model("claude-sonnet-4-6"),
            DelegationBias::Balanced
        );
        assert_eq!(DelegationBias::for_model("gpt-5.6"), DelegationBias::Gated);
        assert_eq!(
            DelegationBias::for_model("openai/gpt-6"),
            DelegationBias::Restrained
        );
    }

    #[test]
    fn tool_definition_exposes_single_task_schema() {
        let defs = crate::agents::builtin_agent_definitions();
        let settings = Settings::default();
        let tool = tool_definition(&defs, &settings);
        assert_eq!(tool.name, "task");
        assert!(tool.description.contains("`explore`"));
        assert!(tool.description.contains("`general`"));
        let props = tool.input_schema["properties"].as_object().unwrap();
        assert!(props.contains_key("agent"));
        assert!(props.contains_key("description"));
        assert!(props.contains_key("prompt"));
        assert!(props.contains_key("session_id"));
        assert!(props.contains_key("background"));
    }
}
