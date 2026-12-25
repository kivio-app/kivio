//! Lightweight tracker for optional background child sessions (`task(..., background: true)`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::watch;

use super::registry::now_ms;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundJobStatus {
    Running,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone)]
pub struct BackgroundJobSnapshot {
    pub id: String,
    pub execution_id: String,
    pub session_id: String,
    pub agent: String,
    pub root: String,
    pub reservation_id: Option<String>,
    pub status: BackgroundJobStatus,
    pub label: String,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub result: Option<String>,
    pub consumed: bool,
}

struct Entry {
    snapshot: BackgroundJobSnapshot,
    cancel: watch::Sender<bool>,
    claiming: bool,
}

#[derive(Default)]
struct Inner {
    entries: HashMap<String, Entry>,
    order: Vec<String>,
    settled_hook: Option<Arc<dyn Fn(&str) + Send + Sync>>,
}

#[derive(Default)]
pub struct BackgroundJobs {
    inner: Mutex<Inner>,
}

impl BackgroundJobs {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_settled_hook(&self, hook: Arc<dyn Fn(&str) + Send + Sync>) {
        self.lock().settled_hook = Some(hook);
    }

    pub fn register(
        &self,
        root: &str,
        reservation_id: Option<&str>,
        session_id: &str,
        agent: &str,
        label: &str,
    ) -> (String, watch::Receiver<bool>) {
        let id = format!("bg_{}", uuid::Uuid::new_v4().simple());
        let execution_id = uuid::Uuid::new_v4().to_string();
        let (tx, rx) = watch::channel(false);
        let snapshot = BackgroundJobSnapshot {
            id: id.clone(),
            execution_id,
            session_id: session_id.to_string(),
            agent: agent.to_string(),
            root: root.to_string(),
            reservation_id: reservation_id.map(str::to_string),
            status: BackgroundJobStatus::Running,
            label: label.to_string(),
            started_at: now_ms(),
            finished_at: None,
            result: None,
            consumed: false,
        };
        let mut inner = self.lock();
        inner.order.push(id.clone());
        inner.entries.insert(
            id.clone(),
            Entry {
                snapshot,
                cancel: tx,
                claiming: false,
            },
        );
        (id, rx)
    }

    pub fn settle(&self, id: &str, outcome: Result<String, String>) {
        let (hook, root) = {
            let mut inner = self.lock();
            let hook = inner.settled_hook.clone();
            let Some(entry) = inner.entries.get_mut(id) else {
                return;
            };
            if entry.snapshot.status != BackgroundJobStatus::Running {
                return;
            }
            entry.snapshot.finished_at = Some(now_ms());
            match outcome {
                Ok(text) => {
                    entry.snapshot.status = BackgroundJobStatus::Completed;
                    entry.snapshot.result = Some(text);
                }
                Err(err) if err == "cancelled" => {
                    entry.snapshot.status = BackgroundJobStatus::Cancelled;
                    entry.snapshot.consumed = true;
                }
                Err(err) => {
                    entry.snapshot.status = BackgroundJobStatus::Failed;
                    entry.snapshot.result = Some(err);
                }
            }
            (
                (entry.snapshot.status != BackgroundJobStatus::Cancelled)
                    .then_some(hook)
                    .flatten(),
                entry.snapshot.root.clone(),
            )
        };
        if let Some(hook) = hook {
            hook(&root);
        }
    }

    pub fn get(&self, id: &str) -> Option<BackgroundJobSnapshot> {
        self.lock().entries.get(id).map(|e| e.snapshot.clone())
    }

    pub fn status(&self, id: &str) -> Option<BackgroundJobStatus> {
        self.lock().entries.get(id).map(|e| e.snapshot.status)
    }

    pub fn running(&self, root: &str) -> Vec<BackgroundJobSnapshot> {
        let inner = self.lock();
        inner
            .order
            .iter()
            .filter_map(|id| inner.entries.get(id))
            .filter(|e| {
                e.snapshot.root == root && e.snapshot.status == BackgroundJobStatus::Running
            })
            .map(|e| e.snapshot.clone())
            .collect()
    }

    pub fn has_running_in_root(&self, root: &str) -> bool {
        self.lock()
            .entries
            .values()
            .any(|e| e.snapshot.root == root && e.snapshot.status == BackgroundJobStatus::Running)
    }

    pub fn undelivered(&self, root: &str) -> Vec<BackgroundJobSnapshot> {
        let inner = self.lock();
        inner
            .order
            .iter()
            .filter_map(|id| inner.entries.get(id))
            .filter(|e| {
                e.snapshot.root == root
                    && !e.snapshot.consumed
                    && !e.claiming
                    && matches!(
                        e.snapshot.status,
                        BackgroundJobStatus::Completed | BackgroundJobStatus::Failed
                    )
            })
            .map(|e| e.snapshot.clone())
            .collect()
    }

    pub fn claim_deliverable(&self, root: &str) -> Vec<BackgroundJobSnapshot> {
        let mut inner = self.lock();
        let ids: Vec<String> = inner
            .order
            .iter()
            .filter(|id| {
                inner.entries.get(*id).is_some_and(|e| {
                    e.snapshot.root == root
                        && !e.snapshot.consumed
                        && !e.claiming
                        && matches!(
                            e.snapshot.status,
                            BackgroundJobStatus::Completed | BackgroundJobStatus::Failed
                        )
                })
            })
            .cloned()
            .collect();
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(entry) = inner.entries.get_mut(&id) {
                entry.claiming = true;
                out.push(entry.snapshot.clone());
            }
        }
        out
    }

    pub fn finish_delivery(&self, taken: &[BackgroundJobSnapshot], committed: bool) {
        let mut inner = self.lock();
        for item in taken {
            if let Some(entry) = inner.entries.get_mut(&item.id) {
                entry.claiming = false;
                if committed {
                    entry.snapshot.consumed = true;
                    entry.snapshot.result = None;
                }
            }
        }
        if committed && inner.order.len() > 128 {
            let mut drop_budget = inner.order.len().saturating_sub(64);
            let mut removable = Vec::new();
            for id in &inner.order {
                if drop_budget == 0 {
                    break;
                }
                if inner.entries.get(id).is_some_and(|e| {
                    e.snapshot.consumed && e.snapshot.status != BackgroundJobStatus::Running
                }) {
                    removable.push(id.clone());
                    drop_budget -= 1;
                }
            }
            for id in &removable {
                inner.entries.remove(id);
            }
            let Inner { entries, order, .. } = &mut *inner;
            order.retain(|id| entries.contains_key(id));
        }
    }

    pub fn cancel_session(&self, root: &str, session_id: &str) {
        let mut inner = self.lock();
        for entry in inner.entries.values_mut() {
            if entry.snapshot.root == root
                && entry.snapshot.session_id == session_id
                && entry.snapshot.status == BackgroundJobStatus::Running
            {
                let _ = entry.cancel.send(true);
                entry.snapshot.status = BackgroundJobStatus::Cancelled;
                entry.snapshot.finished_at = Some(now_ms());
                entry.snapshot.consumed = true;
            }
        }
    }

    pub fn cancel_jobs(&self, root: &str, reservation_id: Option<&str>) {
        let mut inner = self.lock();
        for entry in inner.entries.values_mut() {
            if entry.snapshot.root == root
                && entry.snapshot.status == BackgroundJobStatus::Running
                && reservation_id
                    .is_none_or(|res| entry.snapshot.reservation_id.as_deref() == Some(res))
            {
                let _ = entry.cancel.send(true);
                entry.snapshot.status = BackgroundJobStatus::Cancelled;
                entry.snapshot.finished_at = Some(now_ms());
                entry.snapshot.consumed = true;
            }
        }
    }

    pub fn cancel_root(&self, root: &str) {
        self.cancel_jobs(root, None);
    }

    pub fn remove_root(&self, root: &str) {
        let mut inner = self.lock();
        let inner = &mut *inner;
        inner.entries.retain(|_, entry| {
            if entry.snapshot.root == root {
                let _ = entry.cancel.send(true);
                false
            } else {
                true
            }
        });
        let entries = &inner.entries;
        inner.order.retain(|id| entries.contains_key(id));
    }
}
