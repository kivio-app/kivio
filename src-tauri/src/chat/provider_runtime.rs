//! Process-local provider failover and learned endpoint capabilities.
//! Callers never hold these locks; no operation performs I/O or awaits.
use crate::chat::image_generation::ImageRoute;
use crate::settings::ProviderKeyContext;
use std::{
    collections::{HashMap, HashSet},
    hash::{BuildHasher, RandomState},
    sync::Mutex,
    time::{Duration, Instant},
};
const KEY_COOLDOWN: Duration = Duration::from_secs(60);
#[derive(Default)]
pub(crate) struct ProviderRuntimeState {
    key_cooldowns: Mutex<HashMap<u64, Instant>>,
    key_hasher: RandomState,
    prompt_cache_key_unsupported: Mutex<HashSet<String>>,
    prompt_cache_retention_unsupported: Mutex<HashSet<String>>,
    reasoning_replay_unsupported: Mutex<HashSet<(String, String)>>,
    image_route_cache: Mutex<HashMap<(String, String), ImageRoute>>,
}
impl ProviderRuntimeState {
    pub(crate) fn image_route(&self, key: &(String, String)) -> Option<ImageRoute> {
        self.image_route_cache
            .lock()
            .ok()
            .and_then(|cache| cache.get(key).copied())
    }
    pub(crate) fn remember_image_route(&self, key: (String, String), route: ImageRoute) {
        if let Ok(mut cache) = self.image_route_cache.lock() {
            cache.insert(key, route);
        }
    }
    pub fn pick_active_key(
        &self,
        provider_id: &str,
        keys: &[String],
        tried: &HashSet<usize>,
    ) -> Option<usize> {
        self.pick_active_key_for_connection(provider_id, None, keys, tried)
    }

    /// Pick a key while keeping cooldown state isolated for one saved connection.
    pub fn pick_active_key_for_connection(
        &self,
        provider_id: &str,
        connection_id: Option<&str>,
        keys: &[String],
        tried: &HashSet<usize>,
    ) -> Option<usize> {
        let now = Instant::now();
        let cooldowns = self.key_cooldowns.lock().unwrap_or_else(|e| e.into_inner());
        let available = (0..keys.len()).filter(|i| !tried.contains(i));
        available
            .clone()
            .find(|&i| {
                let id = self.key_hash(provider_id, connection_id, keys[i].as_str());
                cooldowns.get(&id).is_none_or(|until| *until <= now)
            })
            .or_else(|| available.into_iter().next())
    }

    /// Pick from keys that may belong to different saved connections. Cooldown lookup uses
    /// each context's owner rather than applying one selected connection to the entire pool.
    pub(crate) fn pick_active_context(
        &self,
        provider_id: &str,
        contexts: &[ProviderKeyContext],
        tried: &HashSet<usize>,
    ) -> Option<usize> {
        let now = Instant::now();
        let cooldowns = self.key_cooldowns.lock().unwrap_or_else(|e| e.into_inner());
        let available = (0..contexts.len()).filter(|index| !tried.contains(index));
        available
            .clone()
            .find(|&index| {
                let context = &contexts[index];
                let id = self.key_hash(
                    provider_id,
                    context.connection_id.as_deref(),
                    context.key.as_str(),
                );
                cooldowns.get(&id).is_none_or(|until| *until <= now)
            })
            // 仅旧裸 Key 池保留全冷却时的轮询；显式来源只能重新探测主连接。
            .or_else(|| {
                available
                    .into_iter()
                    .find(|i| *i == 0 || contexts[*i].connection_id.is_none())
            })
    }

    pub fn prompt_cache_key_unsupported(&self, base_url: &str) -> bool {
        self.prompt_cache_key_unsupported
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(base_url)
    }

    pub fn mark_prompt_cache_key_unsupported(&self, base_url: &str) {
        self.prompt_cache_key_unsupported
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(base_url.to_string());
    }

    pub fn reasoning_replay_unsupported(&self, base_url: &str, model: &str) -> bool {
        self.reasoning_replay_unsupported
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&(base_url.to_owned(), model.to_owned()))
    }

    pub fn mark_reasoning_replay_unsupported(&self, base_url: &str, model: &str) {
        self.reasoning_replay_unsupported
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert((base_url.to_owned(), model.to_owned()));
    }

    pub fn prompt_cache_retention_unsupported(&self, base_url: &str) -> bool {
        self.prompt_cache_retention_unsupported
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(base_url)
    }

    pub fn mark_prompt_cache_retention_unsupported(&self, base_url: &str) {
        self.prompt_cache_retention_unsupported
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(base_url.to_string());
    }

    pub fn mark_key_failed(&self, provider_id: &str, key: &str) {
        self.mark_key_failed_for_connection(provider_id, None, key);
    }

    pub fn mark_key_failed_for_connection(
        &self,
        provider_id: &str,
        connection_id: Option<&str>,
        key: &str,
    ) {
        let now = Instant::now();
        let mut cooldowns = self.key_cooldowns.lock().unwrap_or_else(|e| e.into_inner());
        cooldowns.retain(|_, until| *until > now);
        cooldowns.insert(
            self.key_hash(provider_id, connection_id, key),
            now + KEY_COOLDOWN,
        );
    }

    pub fn mark_key_ok(&self, provider_id: &str, key: &str) {
        self.mark_key_ok_for_connection(provider_id, None, key);
    }

    pub fn mark_key_ok_for_connection(
        &self,
        provider_id: &str,
        connection_id: Option<&str>,
        key: &str,
    ) {
        self.key_cooldowns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key_hash(provider_id, connection_id, key));
    }

    fn key_hash(&self, provider_id: &str, connection_id: Option<&str>, key: &str) -> u64 {
        match connection_id.filter(|id| !id.trim().is_empty()) {
            Some(connection_id) => self.key_hasher.hash_one((provider_id, connection_id, key)),
            None => self.key_hasher.hash_one((provider_id, key)),
        }
    }
}
