use super::SubAgentManager;
#[cfg(test)]
use super::MAIN_AGENT_ID;
use crate::host::{AppHandle, Manager};
use crate::state::AppState;
use serde_json::json;

pub(crate) fn owner_for_run(manager: &SubAgentManager, root: &str, run: &str) -> String {
    manager
        .registry
        .find_by_run(run)
        .filter(|(found_root, _)| found_root == root)
        .and_then(|(_, id)| manager.registry.get(root, &id))
        .map_or_else(|| root.to_string(), |record| record.child_conversation_id)
}

#[cfg(test)]
fn scope(manager: &SubAgentManager, root: &str, owner: &str) -> Result<String, String> {
    if owner == MAIN_AGENT_ID {
        return Ok(root.into());
    }
    manager
        .registry
        .resolve(root, owner)
        .map(|record| record.child_conversation_id)
        .ok_or("Agent not found".into())
}

pub(crate) async fn read(
    app: &AppHandle,
    root: &str,
    run: &str,
    url: &str,
) -> Result<String, String> {
    let id = url.strip_prefix("proc://").ok_or("Invalid process URL")?;
    if id.contains(['/', '\\', '?', '#']) {
        return Err("Invalid process URL".into());
    }
    let state = app.state::<AppState>();
    let owner = owner_for_run(&state.sub_agents, root, run);
    if id.is_empty() {
        return crate::native_tools::list_background(&state, &json!({}), Some(&owner));
    }
    crate::native_tools::bash_output(&state, &json!({"job_id":id,"wait_ms":0}), Some(&owner)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unregistered_run_never_resolves_another_root_owner() {
        let manager = SubAgentManager::default();
        assert_eq!(owner_for_run(&manager, "root-a", "unknown"), "root-a");
        assert!(scope(&manager, "root-a", "Other").is_err());
    }
}
