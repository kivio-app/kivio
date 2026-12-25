//! Child-Session subagent registry: tracks active and recent child `conv_sub_*`
//! sessions per root conversation for UI inspection, cancellation, and cleanup.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

pub use kivio_host_core::chat_types::AgentStatus;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentRecord {
    /// Child session ID (`conv_sub_<uuid>`).
    pub id: String,
    /// Root (top-level) conversation the subagent belongs to.
    pub root: String,
    /// `MAIN_AGENT_ID` or the spawning child session's id.
    pub parent_id: String,
    pub generation: u64,
    pub display_name: String,
    pub agent_type: String,
    pub status: AgentStatus,
    pub depth: u8,
    /// Child conversation ID persisted in `ConversationRepository` (equals `id` for `conv_sub_*`).
    pub child_conversation_id: String,
    /// Run currently executing for this child session, if any.
    pub run_id: Option<String>,
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub requests: u32,
    #[serde(default)]
    pub last_outcome: Option<String>,
    #[serde(default)]
    pub steps: Vec<String>,
    pub session_file: PathBuf,
    pub output_file: PathBuf,
    pub last_activity: i64,
    pub activity: Option<String>,
    pub published: bool,
}

#[derive(Default)]
pub struct AgentRegistry {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    agents: HashMap<String, HashMap<String, AgentRecord>>,
    next_generation: u64,
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// `<app_data>/subagents/<root>/`: task progress journal directory for `<root>`.
pub fn artifacts_dir(
    app: &dyn crate::chat::storage::ChatDataRoot,
    root: &str,
) -> Result<PathBuf, String> {
    crate::chat::storage::validate_conversation_id(root)?;
    let base = app.chat_data_root()?;
    Ok(base.join("subagents").join(root))
}

impl AgentRegistry {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Atomically claim `Running` state for `record.id`, rejecting concurrent resumptions.
    pub fn try_claim_running(&self, mut record: AgentRecord) -> Result<AgentRecord, String> {
        let mut inner = self.lock();
        if inner
            .agents
            .get(&record.root)
            .and_then(|m| m.get(&record.id))
            .is_some_and(|existing| existing.status == AgentStatus::Running)
        {
            return Err(format!(
                "Subagent session `{}` is currently running; wait for completion or omit `session_id` to start a parallel session.",
                record.id
            ));
        }
        inner.next_generation += 1;
        record.generation = inner.next_generation;
        record.status = AgentStatus::Running;
        record.published = true;
        record.last_activity = now_ms();
        inner
            .agents
            .entry(record.root.clone())
            .or_default()
            .insert(record.id.clone(), record.clone());
        Ok(record)
    }

    /// Hydrate an idle persisted `conv_sub_*` record if not already present in memory.
    pub fn ensure_hydrated(&self, mut record: AgentRecord) {
        let mut inner = self.lock();
        if inner
            .agents
            .get(&record.root)
            .is_some_and(|map| map.contains_key(&record.id))
        {
            return;
        }
        inner.next_generation += 1;
        record.generation = inner.next_generation;
        record.published = true;
        inner
            .agents
            .entry(record.root.clone())
            .or_default()
            .insert(record.id.clone(), record);
    }

    /// Register or refresh a child session record.
    pub fn register(&self, mut record: AgentRecord) -> AgentRecord {
        let mut inner = self.lock();
        inner.next_generation += 1;
        record.generation = inner.next_generation;
        record.published = true;
        record.last_activity = now_ms();
        inner
            .agents
            .entry(record.root.clone())
            .or_default()
            .insert(record.id.clone(), record.clone());
        record
    }

    pub fn get(&self, root: &str, id: &str) -> Option<AgentRecord> {
        self.lock().agents.get(root)?.get(id).cloned()
    }

    pub fn resolve(&self, root: &str, id: &str) -> Option<AgentRecord> {
        let inner = self.lock();
        let agents = inner.agents.get(root)?;
        agents.get(id).cloned().or_else(|| {
            let wanted = id.to_lowercase();
            agents
                .values()
                .find(|agent| {
                    agent.id.to_lowercase() == wanted
                        || agent.child_conversation_id.to_lowercase() == wanted
                })
                .cloned()
        })
    }

    pub fn list(&self, root: &str) -> Vec<AgentRecord> {
        let mut list: Vec<_> = self
            .lock()
            .agents
            .get(root)
            .map(|agents| agents.values().cloned().collect())
            .unwrap_or_default();
        list.sort_by_key(|agent| agent.generation);
        list
    }

    pub fn update(
        &self,
        root: &str,
        id: &str,
        update: impl FnOnce(&mut AgentRecord),
    ) -> Option<AgentRecord> {
        let mut inner = self.lock();
        let agent = inner.agents.get_mut(root)?.get_mut(id)?;
        update(agent);
        agent.last_activity = now_ms();
        Some(agent.clone())
    }

    pub fn set_status(&self, root: &str, id: &str, status: AgentStatus) -> Option<AgentRecord> {
        self.update(root, id, |agent| {
            agent.status = status;
            if status != AgentStatus::Running {
                agent.run_id = None;
            }
        })
    }

    pub fn find_by_run(&self, run_id: &str) -> Option<(String, String)> {
        let inner = self.lock();
        inner.agents.iter().find_map(|(root, agents)| {
            agents
                .values()
                .find(|agent| agent.run_id.as_deref() == Some(run_id))
                .map(|agent| (root.clone(), agent.id.clone()))
        })
    }

    pub fn find_by_child_conversation(
        &self,
        child_conversation_id: &str,
    ) -> Option<(String, String)> {
        let inner = self.lock();
        inner.agents.iter().find_map(|(root, agents)| {
            agents
                .values()
                .find(|agent| agent.child_conversation_id == child_conversation_id)
                .map(|agent| (root.clone(), agent.id.clone()))
        })
    }

    pub fn active_child_conversations(&self, root: &str) -> Vec<String> {
        self.list(root)
            .into_iter()
            .filter(|r| r.status == AgentStatus::Running)
            .map(|r| r.child_conversation_id)
            .collect()
    }

    pub fn remove_root(&self, root: &str) {
        self.lock().agents.remove(root);
    }
}
