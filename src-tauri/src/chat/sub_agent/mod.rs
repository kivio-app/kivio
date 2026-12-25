//! Unified Child-Session subagents (ADR-0010).
//!
//! Subagents run as ordinary persisted child conversations (`conv_sub_<uuid>`),
//! executing foreground-parallel by default (`background: false`) and optionally
//! in the background (`background: true`) with reactive parent wake delivery.

use serde_json::Value;

use crate::agents::AgentDefinition;
use crate::mcp::ChatToolDefinition;

pub mod background;
pub mod commands;
pub mod delivery;
pub(crate) mod progress;
pub mod registry;
pub(crate) mod runner;
pub(crate) mod services;
pub mod task;
pub mod view;

pub const TASK_TOOL_NAME: &str = kivio_agent_sdk::agent::subagent::TASK_TOOL_NAME;
pub const MAIN_AGENT_ID: &str = "Main";

pub use kivio_host_core::shell::{
    is_subagent_child_conversation_id as is_subagent_conversation_id,
    SUBAGENT_CHILD_CONV_PREFIX as SUBAGENT_CONV_PREFIX,
};

pub fn is_sub_agent_tool_name(name: &str) -> bool {
    name == TASK_TOOL_NAME
}

use crate::chat::agent::history::RuntimeMessage;
use crate::chat::agent::host::{InputPersistence, SessionInput};

pub(crate) fn session_input(message: RuntimeMessage) -> SessionInput {
    let persistence = if message
        .source
        .get("subagent_parent_persisted")
        .and_then(serde_json::Value::as_bool)
        == Some(true)
    {
        InputPersistence::AlreadyPersisted
    } else {
        InputPersistence::Append
    };
    SessionInput {
        message,
        persistence,
    }
}

pub async fn collect_for_main(
    app: &crate::host::AppHandle,
    root: &str,
    run: &str,
    history: &[RuntimeMessage],
    admission: &mut kivio_agent_sdk::agent::InjectionAdmission,
) -> Result<(), String> {
    delivery::collect_for_main(app, root, run, history, admission).await
}

/// Context handed to the `task` handler, dispatched before workspace resolution.
pub struct SubAgentCallCtx<'a> {
    pub app: &'a crate::host::AppHandle,
    pub state: &'a crate::state::AppState,
    pub native_ctx: &'a crate::mcp::registry::NativeToolContext<'a>,
    pub arguments: &'a Value,
}

/// Process-owned subagent state: child session registry, optional background tasks,
/// concurrency admission, and parent turn stop fencing.
#[derive(Default)]
pub struct SubAgentManager {
    pub registry: registry::AgentRegistry,
    pub jobs: background::BackgroundJobs,
    pub(crate) admission: task::Admission,
    user_interrupted: std::sync::Mutex<
        std::collections::HashMap<String, std::sync::Arc<std::sync::Mutex<Interruption>>>,
    >,
}

#[derive(Default)]
struct Interruption {
    epoch: u64,
    interrupted: bool,
}

impl SubAgentManager {
    /// Parent conversation stopped: cancel any active background tasks it owns.
    pub fn stop_conversation(&self, root: &str) {
        self.jobs.cancel_root(root);
    }

    pub(crate) fn stop_reserved_turn(&self, root: &str, reservation_id: &str) {
        self.jobs.cancel_jobs(root, Some(reservation_id));
    }

    /// Close spawn admission while returning child conversation IDs for cleanup.
    pub(crate) fn retire_conversation(&self, root: &str) -> Vec<String> {
        self.admission.remove_root(root);
        self.stop_conversation(root);
        self.registry
            .list(root)
            .into_iter()
            .map(|record| record.child_conversation_id)
            .collect()
    }

    /// Conversation deleted: drop all of its child session records, jobs, and admission state.
    pub fn forget_conversation(&self, root: &str) {
        self.admission.remove_root(root);
        self.jobs.cancel_root(root);
        self.jobs.remove_root(root);
        self.registry.remove_root(root);
        self.set_user_interrupted(root, false);
    }

    /// After a user interrupt, finished background results do not automatically wake
    /// the parent conversation until the user prompts again.
    pub fn set_user_interrupted(&self, root: &str, interrupted: bool) {
        self.with_interruption(root, |state| {
            if interrupted {
                state.epoch = state.epoch.wrapping_add(1);
            }
            state.interrupted = interrupted;
        });
    }

    pub fn user_interrupted(&self, root: &str) -> bool {
        self.with_interruption(root, |state| state.interrupted)
    }

    pub fn interruption_epoch(&self, root: &str) -> u64 {
        self.with_interruption(root, |state| state.epoch)
    }

    pub fn has_running(&self, root: &str) -> bool {
        self.jobs.has_running_in_root(root)
            || !self.registry.active_child_conversations(root).is_empty()
    }
}

pub(crate) fn is_delegated_child_conversation(
    app: &crate::host::AppHandle,
    conversation_id: &str,
) -> bool {
    use crate::host::Manager;
    is_subagent_conversation_id(conversation_id)
        || app
            .try_state::<crate::chat::orchestration_queue::OrchestrationQueue>()
            .is_some_and(|queue| queue.owner(conversation_id).is_some())
}

impl SubAgentManager {
    /// Lock order: interruption state before runtime run reservations.
    pub(crate) fn with_interruption_epoch<R>(
        &self,
        root: &str,
        action: impl FnOnce(u64) -> R,
    ) -> R {
        self.with_interruption(root, |state| action(state.epoch))
    }

    pub(crate) fn interrupt_user_turn<R>(&self, root: &str, action: impl FnOnce() -> R) -> R {
        self.with_interruption(root, |state| {
            state.epoch = state.epoch.wrapping_add(1);
            state.interrupted = true;
            action()
        })
    }

    /// Conditional user stops must not interrupt a newer turn or wake its children.
    pub(crate) fn interrupt_matching_turn<R>(
        &self,
        root: &str,
        cancel: impl FnOnce() -> bool,
        capture: impl FnOnce() -> R,
    ) -> Option<R> {
        self.with_interruption(root, |state| {
            if !cancel() {
                return None;
            }
            state.epoch = state.epoch.wrapping_add(1);
            state.interrupted = true;
            self.stop_conversation(root);
            Some(capture())
        })
    }

    /// A Stop accepted while the new turn was being saved must win.
    pub fn resume_user_turn(&self, root: &str, epoch: u64) -> bool {
        self.with_interruption(root, |state| {
            if state.epoch != epoch {
                return false;
            }
            state.interrupted = false;
            true
        })
    }

    fn with_interruption<R>(&self, root: &str, action: impl FnOnce(&mut Interruption) -> R) -> R {
        let state = self
            .user_interrupted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(root.to_owned())
            .or_default()
            .clone();
        let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
        action(&mut state)
    }

    /// Child session id that owns `run_id`, or `MAIN_AGENT_ID` for any other run.
    pub fn owner_for_run(&self, run_id: &str) -> String {
        self.registry
            .find_by_run(run_id)
            .map(|(_, id)| id)
            .unwrap_or_else(|| MAIN_AGENT_ID.to_string())
    }
}

/// Model-facing `task` tool definition for a top-level run.
pub fn append_tool_definitions(
    tools: &mut Vec<ChatToolDefinition>,
    settings: &crate::settings::Settings,
    defs: &[AgentDefinition],
) {
    if settings.chat_tools.task_max_recursion_depth == 0 {
        return;
    }
    let tool = task::tool_definition(defs, settings);
    if !tools
        .iter()
        .any(|existing| existing.openai_tool_name() == tool.openai_tool_name())
    {
        tools.push(tool);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepted_turn_cannot_clear_a_newer_stop() {
        let manager = SubAgentManager::default();
        manager.set_user_interrupted("root", true);
        let epoch = manager.interruption_epoch("root");
        manager.set_user_interrupted("root", true);
        assert!(!manager.resume_user_turn("root", epoch));
        assert!(manager.user_interrupted("root"));
        assert!(manager.resume_user_turn("root", manager.interruption_epoch("root")));
        assert!(!manager.user_interrupted("root"));
    }

    #[test]
    fn one_conversations_stop_does_not_delay_admitting_another() {
        use std::sync::mpsc;
        use std::time::Duration;

        let manager = SubAgentManager::default();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (admitted_tx, admitted_rx) = mpsc::channel();
        std::thread::scope(|threads| {
            let manager = &manager;
            threads.spawn(move || {
                manager.interrupt_user_turn("a", || {
                    entered_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                });
            });
            entered_rx.recv().unwrap();
            threads.spawn(move || {
                manager
                    .with_interruption_epoch("b", |epoch| admitted_tx.send(epoch))
                    .unwrap();
            });
            let admitted = admitted_rx.recv_timeout(Duration::from_secs(2));
            release_tx.send(()).unwrap();
            assert_eq!(admitted, Ok(0));
        });
        assert!(manager.user_interrupted("a"));
        assert!(!manager.user_interrupted("b"));
    }

    #[test]
    fn zero_depth_hides_task_dispatch() {
        let mut settings = crate::settings::Settings::default();
        settings.chat_tools.task_max_recursion_depth = 0;
        let mut tools = Vec::new();
        append_tool_definitions(
            &mut tools,
            &settings,
            &crate::agents::builtin_agent_definitions(),
        );
        assert!(!tools.iter().any(|tool| tool.name == TASK_TOOL_NAME));
        settings.chat_tools.task_max_recursion_depth = -1;
        append_tool_definitions(
            &mut tools,
            &settings,
            &crate::agents::builtin_agent_definitions(),
        );
        assert!(tools.iter().any(|tool| tool.name == TASK_TOOL_NAME));
    }
}
