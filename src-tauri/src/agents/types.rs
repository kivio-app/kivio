//! `AgentDefinition` data model and built-in subagent profiles.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AgentModelPolicy {
    Enabled(bool),
    Model(String),
}

/// A subagent profile. An omitted builtin tool list (`None`) inherits all parent-authorized
/// tools (minus `ask_user` and `todo_*`); an explicitly empty list selects no builtin tools.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentDefinition {
    pub id: String,
    pub name: String,
    pub description: String,
    pub system_prompt: String,
    pub model: Option<String>,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default)]
    pub max_steps: Option<u32>,
    #[serde(default)]
    pub structured: bool,
    pub output: Option<serde_json::Value>,
    #[serde(default)]
    pub prewalk: Option<AgentModelPolicy>,
    #[serde(default)]
    pub advisor: Option<AgentModelPolicy>,
    #[serde(default)]
    pub read_summarize: Option<bool>,
    #[serde(default)]
    pub metadata: std::collections::BTreeMap<String, serde_json::Value>,
    pub thinking_level: Option<String>,
    pub blocking: bool,
    pub tools: Option<Vec<String>>,
    pub spawns: Option<String>,
    pub skills: Vec<String>,
    pub source: String,
    /// Features requested by this role that the runtime cannot execute.
    pub unsupported: Vec<String>,
}

const AGENT_EXPLORE_PROMPT: &str = "\
You are a fast, read-only codebase exploration specialist.
- Search thoroughly and efficiently: issue parallel `glob`, `grep`, and `read` calls in a single turn whenever queries are independent.
- Strictly READ-ONLY: do not create, modify, or delete any files or system state.
- Ground every claim in actual source code you read. Cite exact relative file paths and 1-based line numbers (`path/to/file.rs:42-58`).
- Return a concise, high-signal Markdown report answering the caller's question directly, with key entrypoints, data flow, and relevant code facts.";

const AGENT_GENERAL_PROMPT: &str = "\
You are an autonomous multi-step subagent executing a delegated task in a child session.
- Carry out the assigned task end-to-end using the available tools.
- Always `read` existing files before modifying them with `edit` or `write`.
- Batch independent `read`, `grep`, and `glob` calls in parallel to minimize round-trips.
- Verify any code edits with targeted checks or tests when `bash` is available.
- You cannot ask the user directly; if blocked on a genuine requirement ambiguity, state the exact decision needed clearly in your final response.
- Return a concise summary of what you completed, files changed or inspected (with line references), and verification results.";

/// Whether an `AgentDefinition` restricts builtin tools exclusively to read-only inspection.
pub fn is_read_only_definition(def: &AgentDefinition) -> bool {
    def.tools.as_ref().is_some_and(|tools| {
        !tools.is_empty()
            && tools.iter().all(|tool| {
                matches!(
                    tool.as_str(),
                    "read"
                        | "grep"
                        | "glob"
                        | "find"
                        | "web_fetch"
                        | "web_search"
                        | "ast_grep"
                        | "lsp"
                        | "kivio_inspect"
                )
            })
    })
}

/// Built-in Child-Session subagent profiles (`explore` and `general`, ADR-0010).
pub fn builtin_agent_definitions() -> Vec<AgentDefinition> {
    vec![
        AgentDefinition {
            id: "explore".into(),
            name: "explore".into(),
            description: "Fast read-only subagent specialized for exploring codebases, finding files by pattern, searching code for keywords, and answering questions about unfamiliar subsystems.".into(),
            system_prompt: AGENT_EXPLORE_PROMPT.into(),
            model: Some("@smol".into()),
            models: Vec::new(),
            max_steps: Some(25),
            structured: false,
            output: None,
            prewalk: None,
            advisor: None,
            read_summarize: None,
            metadata: Default::default(),
            thinking_level: Some("low".into()),
            blocking: true,
            tools: Some(
                ["read", "glob", "grep", "web_fetch", "web_search"]
                    .into_iter()
                    .map(String::from)
                    .collect(),
            ),
            spawns: None,
            skills: Vec::new(),
            source: "builtin".into(),
            unsupported: Vec::new(),
        },
        AgentDefinition {
            id: "general".into(),
            name: "general".into(),
            description: "General-purpose subagent for researching complex questions and executing multi-step tasks autonomously.".into(),
            system_prompt: AGENT_GENERAL_PROMPT.into(),
            model: Some("@task".into()),
            models: Vec::new(),
            max_steps: Some(40),
            structured: false,
            output: None,
            prewalk: None,
            advisor: None,
            read_summarize: None,
            metadata: Default::default(),
            thinking_level: Some("auto".into()),
            blocking: true,
            tools: None,
            spawns: Some(String::new()),
            skills: Vec::new(),
            source: "builtin".into(),
            unsupported: Vec::new(),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_expose_explore_and_general_profiles() {
        let defs = builtin_agent_definitions();
        assert_eq!(
            defs.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(),
            ["explore", "general"]
        );

        let explore = &defs[0];
        assert!(is_read_only_definition(explore));
        assert_eq!(explore.max_steps, Some(25));
        assert_eq!(explore.model.as_deref(), Some("@smol"));
        assert!(explore.output.is_none());
        let explore_tools = explore.tools.as_ref().unwrap();
        assert!(explore_tools.iter().any(|t| t == "glob"));
        assert!(!explore_tools.iter().any(|t| t == "write"));
        assert!(!explore_tools.iter().any(|t| t == "bash"));

        let general = &defs[1];
        assert!(!is_read_only_definition(general));
        assert_eq!(general.max_steps, Some(40));
        assert_eq!(general.model.as_deref(), Some("@task"));
        assert!(general.tools.is_none());
        assert_eq!(general.spawns.as_deref(), Some(""));
    }
}
