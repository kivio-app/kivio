//! Baseline for the model-facing tool list. Mirrors the composition order in
//! `reply.rs` (catalog → mode filter → appended conversation tools) and the
//! sub-agent order in `sub_agent/executor.rs`, without MCP servers.

use super::tooling::{
    append_agent_ask_user_tools, append_agent_todo_tools, apply_agent_plan_tool_filter,
    apply_chat_mode_tool_filter, move_mcp_tools_to_end,
};
use crate::chat::model::ModelTool;
use crate::mcp::ChatToolDefinition;
use crate::settings::Settings;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Agent,
    Plan,
    Chat,
}

fn catalog(settings: &Settings) -> Vec<ChatToolDefinition> {
    crate::host_wiring::install_all_hosts();
    let mut tools = crate::mcp::types::list_native_builtin_tool_defs(
        &settings.chat_tools.native_tools,
        crate::mcp::registry::web_search_configured(settings),
        crate::settings::chat_memory_tools_enabled(settings),
    );
    tools.extend(crate::mcp::registry::list_skill_tool_defs(settings));
    tools
}

fn scheduled_tools() -> [ChatToolDefinition; 1] {
    [crate::scheduled_tasks::tools::tool_definition()]
}

fn main_tools(settings: &Settings, mode: Mode) -> Vec<ChatToolDefinition> {
    let chat_mode = mode == Mode::Chat;
    let plan_mode = mode == Mode::Plan;
    let mut tools = catalog(settings);
    super::tooling::apply_knowledge_base_tool_filter(&mut tools, &[]);
    if chat_mode {
        apply_chat_mode_tool_filter(&mut tools, true, &settings.chat.chat_mode);
    } else {
        apply_agent_plan_tool_filter(&mut tools, plan_mode);
    }
    crate::chat::plan_document::append_tools(&mut tools, plan_mode);
    append_agent_ask_user_tools(&mut tools);
    if !chat_mode && !plan_mode {
        append_agent_todo_tools(&mut tools);
    }
    if !chat_mode {
        let agents = crate::agents::builtin_agent_definitions();
        crate::chat::sub_agent::append_tool_definitions(&mut tools, settings, &agents);
    }
    if settings.chat_tools.native_tools.run_command && !chat_mode && !plan_mode {
        crate::chat::orchestration::append_native_tools(None, None, &mut tools);
    }
    if settings.chat_tools.native_tools.scheduled_tasks && !plan_mode {
        tools.extend(scheduled_tools());
    }
    move_mcp_tools_to_end(&mut tools);
    crate::chat::code_exec::maybe_mount_tool(
        &mut tools,
        settings.chat_tools.code_mode,
        chat_mode,
        false,
        false,
    );
    crate::chat::tool_on_demand::configure_tools(&mut tools, settings.chat_tools.tools_on_demand);
    tools
}

fn sub_agent_tools(settings: &Settings, role: &str) -> Vec<ChatToolDefinition> {
    let agents = crate::agents::builtin_agent_definitions();
    let definition = agents.iter().find(|agent| agent.name == role).unwrap();
    let mut tools = catalog(settings);
    super::tooling::apply_knowledge_base_tool_filter(&mut tools, &[]);
    crate::chat::sub_agent::append_tool_definitions(&mut tools, settings, &agents);
    if let Some(tool) = tools
        .iter_mut()
        .find(|tool| tool.name == crate::chat::sub_agent::TASK_TOOL_NAME)
    {
        *tool = crate::chat::sub_agent::task::tool_definition_with_policy(
            &agents,
            settings,
            definition.spawns.as_deref(),
        );
    }
    crate::chat::tool_filter::filter_tools_for_agent(
        &mut tools,
        definition,
        1,
        settings.chat_tools.task_max_recursion_depth,
    );
    move_mcp_tools_to_end(&mut tools);
    crate::chat::tool_on_demand::configure_tools(&mut tools, settings.chat_tools.tools_on_demand);
    tools
}

fn names(tools: &[ChatToolDefinition]) -> Vec<String> {
    tools
        .iter()
        .map(ChatToolDefinition::openai_tool_name)
        .collect()
}

/// Same arithmetic as the context meter's "Tools" segment.
fn tool_cost(tools: &[ChatToolDefinition]) -> (usize, usize) {
    let model: Vec<ModelTool> = tools.iter().map(ModelTool::from).collect();
    crate::chat::context_measure::measure_prepared_request(&[], &model, None, "")
        .into_iter()
        .find(|segment| segment.id == "tools")
        .map(|segment| (segment.estimated_tokens, segment.chars))
        .unwrap_or_default()
}

fn report(label: &str, tools: &[ChatToolDefinition]) {
    let (tokens, chars) = tool_cost(tools);
    println!(
        "{label}: {} tools, ~{tokens} tokens, {chars} chars",
        tools.len()
    );
    let mut rows: Vec<_> = tools
        .iter()
        .map(|tool| {
            (
                tool_cost(std::slice::from_ref(tool)).0,
                tool.openai_tool_name(),
            )
        })
        .collect();
    rows.sort_by(|a, b| b.0.cmp(&a.0));
    for (tokens, name) in rows {
        println!("  {tokens:>6}  {name}");
    }
}

const AGENT_TOOLS: &[&str] = &[
    "web_fetch",
    "automation",
    "read",
    "grep",
    "glob",
    "write",
    "edit",
    "bash",
    "bash_output",
    "kill_background",
    "html_render",
    "html_preview",
    "kivio_inspect",
    "kivio_configure",
    "skill",
    "ask_user",
    "todo_write",
    "task",
    "orchestrator_capabilities",
    "create_threads",
    "kivio_thread_list",
    "kivio_thread_read",
    "kivio_thread_send",
    "kivio_thread_wait",
    "kivio_thread_interrupt",
    "kivio_pending_request",
    "schedule",
];
const GOAL_TOOLS: &[&str] = &[
    "get_goal",
    "initialize_goal_criteria",
    "report_goal_progress",
    "goal_complete",
    "goal_blocked",
    "goal_wait",
];
const PLAN_TOOLS: &[&str] = &[
    "web_fetch",
    "automation",
    "read",
    "grep",
    "glob",
    "bash_output",
    "html_render",
    "html_preview",
    "kivio_inspect",
    "skill",
    "save_plan",
    "ask_user",
    "task",
];
const CHAT_TOOLS: &[&str] = &[
    "web_fetch",
    "automation",
    "html_render",
    "html_preview",
    "ask_user",
    "schedule",
];
const SUBAGENT_GENERAL_TOOLS: &[&str] = &[
    "web_fetch",
    "read",
    "grep",
    "glob",
    "write",
    "edit",
    "bash",
    "bash_output",
    "kill_background",
    "skill",
];
const SUBAGENT_EXPLORE_TOOLS: &[&str] = &["web_fetch", "read", "grep", "glob", "skill"];

const DEFERRED_NATIVE_NAMES: &[&str] = &[
    "automation",
    "bash_output",
    "kill_background",
    "html_render",
    "html_preview",
    "kivio_inspect",
    "kivio_configure",
    "orchestrator_capabilities",
    "create_threads",
    "kivio_thread_list",
    "kivio_thread_read",
    "kivio_thread_send",
    "kivio_thread_wait",
    "kivio_thread_interrupt",
    "kivio_pending_request",
    "schedule",
];

fn with_meta_tools<'a>(base: &[&'a str], enabled: bool, include_code_exec: bool) -> Vec<&'a str> {
    let has_deferred = enabled && base.iter().any(|name| DEFERRED_NATIVE_NAMES.contains(name));
    if !has_deferred && !include_code_exec {
        return base.to_vec();
    }
    let mut out = Vec::with_capacity(base.len() + 3);
    let mut inserted = false;
    for &name in base {
        if !inserted && (name == "schedule" || name == "orchestrator_capabilities") {
            if include_code_exec {
                out.push("code_exec");
            }
            if has_deferred {
                out.extend(["tool_search", "tool_call"]);
            }
            inserted = true;
        }
        out.push(name);
    }
    if !inserted {
        if include_code_exec {
            out.push("code_exec");
        }
        if has_deferred {
            out.extend(["tool_search", "tool_call"]);
        }
    }
    out
}

/// Default settings, no MCP servers, no search provider, memory off.
/// Run with `--nocapture` to print per-tool cost for before/after comparisons.
#[test]
fn default_tool_list_baseline() {
    for enabled in [true, false] {
        let mut settings = Settings::default();
        settings.chat_tools.tools_on_demand = enabled;
        for (label, tools, base_expected, include_code_exec) in [
            (
                "agent",
                main_tools(&settings, Mode::Agent),
                AGENT_TOOLS,
                true,
            ),
            ("plan", main_tools(&settings, Mode::Plan), PLAN_TOOLS, true),
            ("chat", main_tools(&settings, Mode::Chat), CHAT_TOOLS, false),
            (
                "subagent:general",
                sub_agent_tools(&settings, "general"),
                SUBAGENT_GENERAL_TOOLS,
                false,
            ),
            (
                "subagent:explore",
                sub_agent_tools(&settings, "explore"),
                SUBAGENT_EXPLORE_TOOLS,
                false,
            ),
        ] {
            let expected = with_meta_tools(base_expected, enabled, include_code_exec);
            assert_eq!(names(&tools), expected, "{label} executable set changed");
            let listed: Vec<_> = tools
                .iter()
                .filter(|tool| !crate::chat::tool_on_demand::is_on_demand(tool))
                .cloned()
                .collect();
            let expected_listed: Vec<_> = expected
                .iter()
                .copied()
                .filter(|name| !enabled || !DEFERRED_NATIVE_NAMES.contains(name))
                .collect();
            report(&format!("{label} (on-demand={enabled})"), &listed);
            let catalog = crate::chat::tool_on_demand::catalog(&tools);
            println!(
                "  on-demand catalog: {} tools, ~{} tokens, {} chars",
                tools.len() - listed.len(),
                crate::chat::agent_preparation::estimate_tokens(&catalog),
                catalog.chars().count()
            );
            assert_eq!(
                names(&listed),
                expected_listed,
                "{label} declared tool list changed"
            );
            if enabled && matches!(label, "agent" | "plan" | "chat") {
                assert!(
                    tool_cost(&listed).0 < tool_cost(&tools).0 * 3 / 4,
                    "{label} on-demand should save >25% declared schema tokens"
                );
            }
        }
    }
}

#[test]
fn legacy_goal_tools_are_absent_and_schedule_preserves_stable_tool_prefix() {
    let settings = Settings::default();
    let without = main_tools(&settings, Mode::Agent);

    assert!(names(&without)
        .iter()
        .all(|name| !GOAL_TOOLS.contains(&name.as_str())));
    let mut scheduled_turn = without.clone();
    scheduled_turn.retain(|tool| tool.name != "schedule");
    assert_eq!(
        serde_json::to_value(&without[..scheduled_turn.len()]).unwrap(),
        serde_json::to_value(&scheduled_turn).unwrap()
    );
}

#[test]
fn mcp_discovery_preserves_non_mcp_prefix_and_tool_set() {
    let settings = Settings::default();
    for mut tools in [
        main_tools(&settings, Mode::Agent),
        sub_agent_tools(&settings, "general"),
    ] {
        let prefix = serde_json::to_value(&tools).unwrap();
        let mut remote = crate::mcp::types::native_web_fetch_tool();
        remote.id = "mcp__test__fetch".into();
        remote.source = "mcp".into();
        tools.insert(1, remote.clone());
        remote.id = "mcp__test__other".into();
        tools.insert(3, remote);
        let before: Vec<_> = tools.iter().map(|tool| tool.id.clone()).collect();
        move_mcp_tools_to_end(&mut tools);
        let mcp_at = tools.iter().position(|tool| tool.source == "mcp").unwrap();
        assert_eq!(serde_json::to_value(&tools[..mcp_at]).unwrap(), prefix);
        assert_eq!(
            tools[mcp_at..]
                .iter()
                .map(|tool| tool.id.as_str())
                .collect::<Vec<_>>(),
            ["mcp__test__fetch", "mcp__test__other"]
        );
        let mut after: Vec<_> = tools.iter().map(|tool| tool.id.clone()).collect();
        let mut before = before;
        before.sort();
        after.sort();
        assert_eq!(before, after);
        let once = serde_json::to_value(&tools).unwrap();
        move_mcp_tools_to_end(&mut tools);
        assert_eq!(serde_json::to_value(&tools).unwrap(), once);
    }
}

#[test]
fn code_mode_toggle_controls_code_exec_and_preserves_prefix_order() {
    let mut settings = Settings::default();
    let enabled_tools = main_tools(&settings, Mode::Agent);
    let ce_pos = enabled_tools
        .iter()
        .position(|t| t.name == "code_exec")
        .expect("code_exec mounted by default in Agent mode");
    let ts_pos = enabled_tools
        .iter()
        .position(|t| t.name == "tool_search")
        .expect("tool_search mounted");
    assert!(
        ce_pos < ts_pos,
        "code_exec must be pinned before tool_search/tool_call and volatile tail tools"
    );

    settings.chat_tools.code_mode = false;
    let disabled_tools = main_tools(&settings, Mode::Agent);
    assert!(!disabled_tools.iter().any(|t| t.name == "code_exec"));
    let plan_disabled = main_tools(&settings, Mode::Plan);
    assert!(!plan_disabled.iter().any(|t| t.name == "code_exec"));
}
