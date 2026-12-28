use serde::{Deserialize, Serialize};

pub const SCHEMA_VERSION: u32 = 1;

pub const ALLOWED_NODE_TYPES: &[&str] = &[
    "trigger.manual",
    "trigger.schedule",
    "trigger.hotkey",
    "action.bot",
    "action.agent",
    "action.notify",
    "action.http",
    "action.set",
    "action.clipboard",
    "action.file",
    "action.command",
    "logic.if",
    "logic.switch",
    "logic.delay",
    "agent.runtime",
    "agent.context",
    "agent.tool",
    "agent.skill",
];

pub fn allowed_node_types_csv() -> String {
    ALLOWED_NODE_TYPES.join(", ")
}

/// Compact schema returned on `automation action=upsert` validation errors so the
/// model can fix a graph without probing. The always-on tool description stays
/// short; detailed guidance can live in ordinary skills.
pub const UPSERT_MINIMAL_EXAMPLE: &str = r#"{
  "name": "AI briefing",
  "enabled": false,
  "nodes": [
    {"id": "t", "type": "trigger.manual", "data": {"label": "Manual"}},
    {"id": "a", "type": "action.agent", "data": {"label": "Write"}},
    {"id": "ctx", "type": "agent.context", "data": {"label": "Prompt", "agent": {"prompt": "Do the user's task using {{output}}."}}},
    {"id": "rt", "type": "agent.runtime", "data": {"label": "Runtime", "agent": {"runtimeKind": "builtin"}}},
    {"id": "n", "type": "action.notify", "data": {"label": "Notify", "notify": {"body": "{{output}}"}}}
  ],
  "edges": [
    {"id": "e1", "source": "t", "target": "a"},
    {"id": "e2", "source": "a", "target": "n"},
    {"id": "er", "source": "rt", "target": "a", "sourceHandle": "slot", "targetHandle": "runtime"},
    {"id": "ec", "source": "ctx", "target": "a", "sourceHandle": "slot", "targetHandle": "context"}
  ]
}"#;

pub fn upsert_schema_hint() -> String {
    format!(
        "Allowed node types (exact strings): {types}.\n\
Submit ONE complete graph. Do NOT glob the repo and do NOT dry_run-probe types one at a time. dry_run is only for a finished candidate.\n\
Node data:\n\
- trigger.manual: {{}}\n\
- trigger.schedule: data.schedule {{kind: daily|weekdays|interval, hour 0-23, minute 0-59, intervalMinutes}}\n\
- trigger.hotkey: data.hotkey {{accelerator e.g. CommandOrControl+Shift+B}}\n\
- action.bot: data.bot {{botId, environmentId?, mode: inline|handoff, prompt, subject?, newTopic?, silenceOnNoUpdate?, outputFormat?: text|json, outputSchema?}} — preferred single-node way to run a local or linked-device Kivio Bot inline in the pipeline (supports Silence Rule & structured JSON handoff) or hand off to its chat!\n\
- action.agent: label only. Put prompt/runtime/tools/skills on slot nodes (agent.context / agent.runtime / agent.tool / agent.skill) with edges sourceHandle=slot, targetHandle=runtime|context|tool|skill, target=the action.agent id.\n\
- action.notify: data.notify {{body}}  action.http: data.http {{method GET|POST|PUT|PATCH|DELETE, url, headers, body}}\n\
- action.set: data.set {{fields:[{{key,value}}]}}  action.clipboard: data.clipboard {{op: copy|read, text}}\n\
- action.file: data.file {{op: read|write, path, content}}  action.command: data.command {{command, cwd, timeoutSeconds, continueOnFail}}\n\
- logic.if: data.if {{op: contains|equals|notEmpty, value}}; outgoing sourceHandle true|false\n\
- logic.switch: data.switch {{cases:[{{id, op, value}}]}}; handles = case ids + default\n\
- logic.delay: data.delay {{seconds>=1}}\n\
- agent.runtime: data.agent {{runtimeKind: builtin|chat|external|bot, botId, providerId, model, connectionId?, externalAgentId}}\n\
- agent.context: data.agent {{prompt}}  agent.tool: data.agent {{toolIds}}  agent.skill: data.agent {{skillIds}}\n\
Main edges: {{id, source, target}}. Templates: {{{{output}}}} previous text; {{{{json.path}}}} previous JSON; {{{{nodes.<nodeId>#/json/path}}}} upstream node JSON pointer; automation action=run input is {{{{json.input.*}}}}.\n\
Omit node positions (auto-layout). Leave enabled=false until the user wants schedule/hotkey live. PDF/Word/Excel output = action.agent; attach an installed document skill with agent.skill if one exists — there is no dedicated output node.\n\
Minimal example: {example}",
        types = allowed_node_types_csv(),
        example = UPSERT_MINIMAL_EXAMPLE,
    )
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Vec2 {
    pub x: f64,
    pub y: f64,
}

impl Default for Vec2 {
    fn default() -> Self {
        Self { x: 0.0, y: 0.0 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Viewport {
    pub x: f64,
    pub y: f64,
    pub zoom: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowNode {
    pub id: String,
    #[serde(rename = "type")]
    pub node_type: String,
    #[serde(default)]
    pub position: Vec2,
    #[serde(default)]
    pub data: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowEdge {
    pub id: String,
    pub source: String,
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_handle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_handle: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Automation {
    #[serde(default)]
    pub schema_version: u32,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub nodes: Vec<FlowNode>,
    #[serde(default)]
    pub edges: Vec<FlowEdge>,
    #[serde(default)]
    pub viewport: Viewport,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            zoom: 1.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationBotRef {
    pub bot_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_avatar: Option<crate::bots::types::BotAvatar>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_color: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationMeta {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub trigger_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_detail: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bot_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bot_refs: Vec<AutomationBotRef>,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_at: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RunOrigin {
    Manual,
    Schedule,
    Hotkey,
    Agent,
}

impl RunOrigin {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Schedule => "schedule",
            Self::Hotkey => "hotkey",
            Self::Agent => "agent",
        }
    }

    pub fn is_production(self) -> bool {
        matches!(self, Self::Schedule | Self::Hotkey)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeOutput {
    pub text: String,
    pub json: serde_json::Value,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub sources: std::collections::BTreeMap<String, serde_json::Value>,
}

/// Application-layer request for executing an `action.agent` node. The graph runner owns only
/// automation data; settings, chat generations, MCP tools and runtime selection are assembled by
/// the application coordinator.
#[derive(Debug, Clone)]
pub struct AgentNodeRequest {
    pub automation_id: String,
    pub run_id: String,
    pub node_id: String,
    pub spec: serde_json::Value,
}

#[derive(Debug, Clone)]
pub struct BotNodeRequest {
    pub automation_id: String,
    pub automation_name: String,
    pub run_id: String,
    pub node_id: String,
    pub bot_id: String,
    pub environment_id: Option<String>,
    pub mode: String,
    pub prompt: String,
    pub subject: Option<String>,
    pub new_topic: bool,
    pub silence_on_no_update: bool,
    pub output_format: Option<String>,
    pub output_schema: Option<String>,
}

impl NodeOutput {
    pub fn from_text(text: impl Into<String>) -> Self {
        let text = text.into();
        Self {
            json: serde_json::json!({ "text": text }),
            text,
            sources: Default::default(),
        }
    }

    pub fn with_json(text: impl Into<String>, json: serde_json::Value) -> Self {
        Self {
            text: text.into(),
            json,
            sources: Default::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationRunEvent {
    pub kind: String,
    pub automation_id: String,
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationHandoff {
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<crate::bots::peer::PeerRequestStatus>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationRunNode {
    pub node_id: String,
    pub node_type: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<NodeOutput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<NodeOutput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff: Option<AutomationHandoff>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationRun {
    pub id: String,
    pub automation_id: String,
    pub origin: String,
    pub status: String,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub nodes: Vec<AutomationRunNode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationRunSummary {
    pub id: String,
    pub origin: String,
    pub status: String,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationRunStarted {
    pub run_id: String,
}

impl Automation {
    pub fn meta(&self) -> AutomationMeta {
        let first_trigger = self
            .nodes
            .iter()
            .find(|node| {
                node.node_type.starts_with("trigger.")
                    && !node
                        .data
                        .get("disabled")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
            })
            .or_else(|| {
                self.nodes
                    .iter()
                    .find(|node| node.node_type.starts_with("trigger."))
            });
        let trigger_type = first_trigger.map(|node| node.node_type.clone());
        let trigger_detail = first_trigger.and_then(|node| match node.node_type.as_str() {
            "trigger.schedule" => {
                let sched = node.data.get("schedule")?;
                let kind = sched
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("daily");
                if kind == "interval" {
                    let mins = sched
                        .get("intervalMinutes")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(60);
                    Some(format!("interval:{mins}"))
                } else {
                    let hour = sched.get("hour").and_then(|v| v.as_u64()).unwrap_or(9);
                    let minute = sched.get("minute").and_then(|v| v.as_u64()).unwrap_or(0);
                    Some(format!("{kind}:{hour:02}:{minute:02}"))
                }
            }
            "trigger.hotkey" => node
                .data
                .get("hotkey")
                .and_then(|h| h.get("accelerator"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            _ => None,
        });
        let mut bot_ids = Vec::new();
        let mut bot_refs: Vec<AutomationBotRef> = Vec::new();
        for node in &self.nodes {
            if node
                .data
                .get("disabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                continue;
            }
            if node.node_type == "action.bot" {
                if let Some(bot_obj) = node.data.get("bot") {
                    if let Some(bot_id) = bot_obj
                        .get("botId")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        if !bot_ids.iter().any(|existing| existing == bot_id) {
                            bot_ids.push(bot_id.to_string());
                        }
                        let env_id = bot_obj
                            .get("environmentId")
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("local"))
                            .map(str::to_string);
                        if !bot_refs.iter().any(|r| {
                            r.bot_id == bot_id && r.environment_id.as_deref() == env_id.as_deref()
                        }) {
                            let env_label = bot_obj
                                .get("environmentLabel")
                                .and_then(|v| v.as_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string);
                            let bot_name = bot_obj
                                .get("botName")
                                .and_then(|v| v.as_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string);
                            let bot_avatar = bot_obj
                                .get("botAvatar")
                                .and_then(crate::bots::remote::portable_avatar_from_value);
                            let bot_color = bot_obj
                                .get("botColor")
                                .and_then(|v| v.as_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string);
                            bot_refs.push(AutomationBotRef {
                                bot_id: bot_id.to_string(),
                                environment_id: env_id,
                                environment_label: env_label,
                                bot_name,
                                bot_avatar,
                                bot_color,
                            });
                        }
                    }
                }
                continue;
            }
            let candidate = if node.node_type == "agent.runtime" || node.node_type == "action.agent"
            {
                node.data
                    .get("agent")
                    .filter(|a| a.get("runtimeKind").and_then(|v| v.as_str()) == Some("bot"))
                    .and_then(|a| a.get("botId"))
                    .and_then(|v| v.as_str())
            } else {
                None
            };
            if let Some(bot_id) = candidate.map(str::trim).filter(|s| !s.is_empty()) {
                if !bot_ids.iter().any(|existing| existing == bot_id) {
                    bot_ids.push(bot_id.to_string());
                }
                if !bot_refs
                    .iter()
                    .any(|r| r.bot_id == bot_id && r.environment_id.is_none())
                {
                    bot_refs.push(AutomationBotRef {
                        bot_id: bot_id.to_string(),
                        environment_id: None,
                        environment_label: None,
                        bot_name: None,
                        bot_avatar: None,
                        bot_color: None,
                    });
                }
            }
        }
        AutomationMeta {
            id: self.id.clone(),
            name: self.name.clone(),
            enabled: self.enabled,
            trigger_type,
            trigger_detail,
            bot_ids,
            bot_refs,
            updated_at: self.updated_at.clone(),
            last_run_status: None,
            last_run_at: None,
        }
    }
}

pub fn is_allowed_node_type(node_type: &str) -> bool {
    ALLOWED_NODE_TYPES.contains(&node_type)
}

pub fn is_slot_target_handle(handle: Option<&str>) -> bool {
    matches!(handle, Some("runtime" | "context" | "tool" | "skill"))
}

/// Appends the inline Bot workflow contract (OpenBot Silence Rule & optional JSON output contract)
/// to the user's interpolated step prompt when enabled.
pub fn augment_bot_inline_prompt(
    base_prompt: &str,
    silence_on_no_update: bool,
    output_format: Option<&str>,
    output_schema: Option<&str>,
) -> String {
    let wants_json = output_format.is_some_and(|f| f.trim().eq_ignore_ascii_case("json"));
    if !silence_on_no_update && !wants_json {
        return base_prompt.to_string();
    }
    let mut out = base_prompt.trim_end().to_string();
    out.push_str("\n\n<workflow_step_contract>\n");
    if wants_json {
        out.push_str(
            "- Output format: Return ONLY a single valid JSON object (no surrounding prose, or inside a single ```json fenced block) so downstream workflow steps can read structured fields via {{json.*}}.\n",
        );
        if let Some(schema) = output_schema.map(str::trim).filter(|s| !s.is_empty()) {
            out.push_str("- Required JSON structure / schema:\n");
            out.push_str(schema);
            out.push('\n');
        }
        if silence_on_no_update {
            out.push_str(
                "- Silence Rule (no-update short-circuit): If everything is normal and NO update, alert, or downstream action is needed, output `{\"noUpdate\": true}` (optionally `{\"noUpdate\": true, \"reason\": \"...\"}`) instead, and downstream workflow steps will be quietly skipped.\n",
            );
        }
    } else if silence_on_no_update {
        out.push_str(
            "- Silence Rule (no-update short-circuit): If everything is normal and NO update, alert, or downstream action is needed, reply with ONLY `NO_UPDATE` (or `NO_UPDATE: <brief reason>`) so downstream workflow steps are quietly skipped.\n",
        );
    }
    out.push_str("</workflow_step_contract>");
    out
}

/// Checks whether a parsed JSON object looks like a formal JSON Schema rather than an example JSON template.
pub fn is_json_schema_object(schema: &serde_json::Value) -> bool {
    let Some(obj) = schema.as_object() else {
        return false;
    };
    if obj.contains_key("$schema") {
        return true;
    }
    let schema_keywords = [
        "properties",
        "required",
        "items",
        "additionalProperties",
        "anyOf",
        "oneOf",
        "allOf",
        "enum",
    ];
    let has_schema_type = match obj.get("type") {
        Some(serde_json::Value::String(s)) => matches!(
            s.as_str(),
            "object" | "array" | "string" | "number" | "integer" | "boolean" | "null"
        ),
        Some(serde_json::Value::Array(items)) => items.iter().all(|item| {
            item.as_str().is_some_and(|s| {
                matches!(
                    s,
                    "object" | "array" | "string" | "number" | "integer" | "boolean" | "null"
                )
            })
        }),
        _ => false,
    };
    if has_schema_type && obj.keys().any(|k| schema_keywords.contains(&k.as_str())) {
        return true;
    }
    if has_schema_type
        && obj.keys().all(|k| {
            matches!(
                k.as_str(),
                "type"
                    | "title"
                    | "description"
                    | "minimum"
                    | "maximum"
                    | "minLength"
                    | "maxLength"
            )
        })
    {
        return true;
    }
    false
}

/// Extracts a JSON value from a Bot response (raw JSON, last ```json fenced block, or outer `{...}` / `[...]`).
pub fn extract_json_value_from_text(raw: &str) -> Option<serde_json::Value> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
        return Some(val);
    }
    // Prefer the last valid fenced code block (```json ... ``` or ``` ... ```).
    let mut search = trimmed;
    let mut last_fenced = None;
    while let Some(open) = search.find("```") {
        let after_open = &search[open + 3..];
        let body_start = after_open.find('\n').map(|idx| idx + 1).unwrap_or(0);
        let rest = &after_open[body_start..];
        let Some(close) = rest.find("```") else {
            break;
        };
        let candidate = rest[..close].trim();
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(candidate) {
            last_fenced = Some(val);
        }
        search = &rest[close + 3..];
    }
    if last_fenced.is_some() {
        return last_fenced;
    }
    // Fallback: balanced outer `{ ... }` or `[ ... ]`.
    for (open_ch, close_ch) in [('{', '}'), ('[', ']')] {
        if let (Some(first), Some(last)) = (trimmed.find(open_ch), trimmed.rfind(close_ch)) {
            if last > first {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&trimmed[first..=last]) {
                    return Some(val);
                }
            }
        }
    }
    None
}

fn parse_silence_signal(raw: &str) -> Option<Option<String>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Unwrap single outer code fence if present.
    let unquoted = if trimmed.starts_with("```") && trimmed.ends_with("```") && trimmed.len() >= 6 {
        let inner = &trimmed[3..trimmed.len() - 3];
        let body = inner
            .strip_prefix("json")
            .or_else(|| inner.strip_prefix("text"))
            .unwrap_or(inner)
            .trim();
        body
    } else {
        trimmed
    };
    let upper = unquoted.to_ascii_uppercase();
    if matches!(upper.as_str(), "NO_UPDATE" | "NO_REPLY" | "<NO_UPDATE/>") {
        return Some(None);
    }
    for prefix in ["NO_UPDATE:", "NO_UPDATE -", "NO_UPDATE —", "NO_UPDATE\n"] {
        if upper.starts_with(prefix) {
            let reason = unquoted[prefix.len()..].trim();
            if reason.chars().count() <= 240 && !reason.contains('\n') {
                return Some((!reason.is_empty()).then(|| reason.to_string()));
            }
        }
    }
    if let Some(serde_json::Value::Object(obj)) = extract_json_value_from_text(unquoted) {
        let flag = obj
            .get("noUpdate")
            .or_else(|| obj.get("no_update"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        if flag {
            let reason = obj
                .get("reason")
                .or_else(|| obj.get("summary"))
                .or_else(|| obj.get("note"))
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            return Some(reason);
        }
    }
    None
}

/// Normalizes an inline Bot step reply into `NodeOutput`, evaluating OpenBot Silence Rule
/// (`silence_on_no_update`) and optional structured JSON handoff output (`output_format == "json"`).
pub fn finalize_bot_inline_output(
    raw_text: &str,
    silence_on_no_update: bool,
    output_format: Option<&str>,
    output_schema: Option<&str>,
) -> Result<NodeOutput, String> {
    if silence_on_no_update {
        if let Some(reason) = parse_silence_signal(raw_text) {
            let summary = match reason.as_deref() {
                Some(r) => format!("NO_UPDATE · {r}"),
                None => "NO_UPDATE".to_string(),
            };
            return Ok(NodeOutput::with_json(
                summary.clone(),
                serde_json::json!({
                    "text": summary,
                    "noUpdate": true,
                    "silenced": true,
                    "reason": reason,
                }),
            ));
        }
    }

    let wants_json = output_format.is_some_and(|f| f.trim().eq_ignore_ascii_case("json"));
    if !wants_json {
        return Ok(NodeOutput::from_text(raw_text.to_string()));
    }

    let parsed = extract_json_value_from_text(raw_text).ok_or_else(|| {
        "数字员工未返回有效的 JSON 结构化输出（请检查任务指令或输出结构定义）".to_string()
    })?;

    if let Some(schema_raw) = output_schema.map(str::trim).filter(|s| !s.is_empty()) {
        let schema_val: serde_json::Value =
            serde_json::from_str(schema_raw).map_err(|e| format!("输出结构 JSON 定义无效: {e}"))?;
        if !is_json_schema_object(&schema_val) {
            if let Some(example_obj) = schema_val.as_object() {
                let actual_obj = parsed.as_object().ok_or_else(|| {
                    "数字员工返回的 JSON 必须是对象（Object），以匹配配置的输出字段模板".to_string()
                })?;
                for key in example_obj.keys() {
                    if !actual_obj.contains_key(key) {
                        return Err(format!("数字员工返回的 JSON 缺少必填字段「{key}」"));
                    }
                }
            }
        }
    }

    let pretty = serde_json::to_string_pretty(&parsed).unwrap_or_else(|_| parsed.to_string());
    Ok(NodeOutput::with_json(pretty, parsed))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationChangedEvent {
    pub kind: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ValidationIssue {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    pub severity: String,
    pub message: String,
}

impl ValidationIssue {
    pub fn error(node_id: Option<String>, message: impl Into<String>) -> Self {
        Self {
            node_id,
            severity: "error".into(),
            message: message.into(),
        }
    }

    pub fn warning(node_id: Option<String>, message: impl Into<String>) -> Self {
        Self {
            node_id,
            severity: "warning".into(),
            message: message.into(),
        }
    }

    pub fn is_error(&self) -> bool {
        self.severity == "error"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meta_picks_first_trigger() {
        let automation = Automation {
            schema_version: SCHEMA_VERSION,
            id: "a1".into(),
            name: "demo".into(),
            enabled: false,
            nodes: vec![FlowNode {
                id: "n1".into(),
                node_type: "trigger.hotkey".into(),
                position: Vec2 { x: 0.0, y: 0.0 },
                data: serde_json::json!({}),
            }],
            edges: vec![],
            viewport: Viewport::default(),
            created_at: "t0".into(),
            updated_at: "t1".into(),
        };
        assert_eq!(
            automation.meta().trigger_type.as_deref(),
            Some("trigger.hotkey")
        );
    }

    #[test]
    fn meta_collects_enabled_bot_runtime_ids() {
        let automation = Automation {
            schema_version: SCHEMA_VERSION,
            id: "a1".into(),
            name: "bot-flow".into(),
            enabled: true,
            nodes: vec![
                FlowNode {
                    id: "rt1".into(),
                    node_type: "agent.runtime".into(),
                    position: Vec2::default(),
                    data: serde_json::json!({ "agent": { "runtimeKind": "bot", "botId": "bot_a" } }),
                },
                FlowNode {
                    id: "rt2".into(),
                    node_type: "agent.runtime".into(),
                    position: Vec2::default(),
                    data: serde_json::json!({ "disabled": true, "agent": { "runtimeKind": "bot", "botId": "bot_disabled" } }),
                },
                FlowNode {
                    id: "rt3".into(),
                    node_type: "agent.runtime".into(),
                    position: Vec2::default(),
                    data: serde_json::json!({ "agent": { "runtimeKind": "builtin", "botId": "leftover" } }),
                },
            ],
            edges: vec![],
            viewport: Viewport::default(),
            created_at: String::new(),
            updated_at: String::new(),
        };
        assert_eq!(automation.meta().bot_ids, vec!["bot_a".to_string()]);
    }

    #[test]
    fn meta_collects_action_bot_and_trigger_detail() {
        let automation = Automation {
            schema_version: SCHEMA_VERSION,
            id: "a2".into(),
            name: "relay".into(),
            enabled: true,
            nodes: vec![
                FlowNode {
                    id: "t1".into(),
                    node_type: "trigger.schedule".into(),
                    position: Vec2::default(),
                    data: serde_json::json!({
                        "schedule": { "kind": "weekdays", "hour": 8, "minute": 30 }
                    }),
                },
                FlowNode {
                    id: "b1".into(),
                    node_type: "action.bot".into(),
                    position: Vec2::default(),
                    data: serde_json::json!({
                        "bot": { "botId": "bot_first", "mode": "inline", "prompt": "step 1" }
                    }),
                },
                FlowNode {
                    id: "b2".into(),
                    node_type: "action.bot".into(),
                    position: Vec2::default(),
                    data: serde_json::json!({
                        "bot": { "botId": "bot_second", "mode": "handoff", "prompt": "{{output}}" }
                    }),
                },
            ],
            edges: vec![],
            viewport: Viewport::default(),
            created_at: String::new(),
            updated_at: String::new(),
        };
        let meta = automation.meta();
        assert_eq!(meta.trigger_detail.as_deref(), Some("weekdays:08:30"));
        assert_eq!(
            meta.bot_ids,
            vec!["bot_first".to_string(), "bot_second".to_string()]
        );
    }

    #[test]
    fn missing_identity_and_timestamps_deserialize_as_defaults() {
        let automation: Automation = serde_json::from_value(serde_json::json!({
            "name": "Example"
        }))
        .unwrap();
        assert!(automation.id.is_empty());
        assert_eq!(automation.schema_version, 0);
        assert!(automation.created_at.is_empty());
        assert!(automation.updated_at.is_empty());
    }

    #[test]
    fn meta_collects_cross_device_bot_refs_and_inline_contracts_parse_cleanly() {
        let automation = Automation {
            schema_version: SCHEMA_VERSION,
            id: "a_cross".into(),
            name: "cross-device".into(),
            enabled: true,
            nodes: vec![
                FlowNode {
                    id: "b_local".into(),
                    node_type: "action.bot".into(),
                    position: Vec2::default(),
                    data: serde_json::json!({
                        "bot": { "botId": "bot_1", "mode": "inline", "prompt": "check" }
                    }),
                },
                FlowNode {
                    id: "b_remote".into(),
                    node_type: "action.bot".into(),
                    position: Vec2::default(),
                    data: serde_json::json!({
                        "bot": {
                            "botId": "bot_2",
                            "environmentId": "5dd3652c-3870-46c7-8000-c3ed6a33bd99",
                            "environmentLabel": "Mac Studio",
                            "botName": "Builder",
                            "mode": "inline",
                            "prompt": "{{json.summary}}"
                        }
                    }),
                },
            ],
            edges: vec![],
            viewport: Viewport::default(),
            created_at: String::new(),
            updated_at: String::new(),
        };
        let meta = automation.meta();
        assert_eq!(meta.bot_refs.len(), 2);
        assert_eq!(meta.bot_refs[0].environment_id, None);
        assert_eq!(
            meta.bot_refs[1].environment_id.as_deref(),
            Some("5dd3652c-3870-46c7-8000-c3ed6a33bd99")
        );
        assert_eq!(
            meta.bot_refs[1].environment_label.as_deref(),
            Some("Mac Studio")
        );
        assert_eq!(meta.bot_refs[1].bot_name.as_deref(), Some("Builder"));

        // Silence Rule signals: NO_UPDATE, NO_UPDATE: reason, {"noUpdate": true}
        let silent1 =
            finalize_bot_inline_output("NO_UPDATE: All green", true, Some("text"), None).unwrap();
        assert_eq!(silent1.json["silenced"], true);
        assert_eq!(silent1.json["reason"], "All green");

        let silent_json = finalize_bot_inline_output(
            "```json\n{\"noUpdate\": true, \"reason\": \"Zero regressions\"}\n```",
            true,
            Some("json"),
            Some("{\"summary\":\"\",\"risk\":\"\"}"),
        )
        .unwrap();
        assert_eq!(silent_json.json["silenced"], true);
        assert_eq!(silent_json.json["reason"], "Zero regressions");

        // Normal multi-line report is NOT falsely silenced
        let normal = finalize_bot_inline_output(
            "Found 2 issues:\n1. Build broken\n2. Lint error",
            true,
            Some("text"),
            None,
        )
        .unwrap();
        assert!(normal.json.get("silenced").is_none());

        // Structured JSON extraction from fenced block + example key validation
        let structured = finalize_bot_inline_output(
            "Here is the structured handoff:\n```json\n{\"summary\":\"Ready to ship\",\"risk\":\"low\"}\n```",
            true,
            Some("json"),
            Some("{\"summary\":\"\",\"risk\":\"\"}"),
        )
        .unwrap();
        assert_eq!(structured.json["summary"], "Ready to ship");
        assert_eq!(structured.json["risk"], "low");

        let missing_key = finalize_bot_inline_output(
            "{\"summary\":\"Only summary\"}",
            false,
            Some("json"),
            Some("{\"summary\":\"\",\"risk\":\"\"}"),
        );
        assert!(missing_key.is_err());
    }
}
