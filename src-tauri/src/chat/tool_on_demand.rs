//! Per-run visibility is decided only after all capability and policy filters.
//!
//! Low-frequency native tools (`ToolLoadMode::OnDemand`) and large unmentioned
//! external MCP catalogs are withheld from the upfront `tools` JSON array and
//! surfaced via `<on_demand_tools>`, `tool_search`, and `tool_call` (while
//! keeping `read tool://`, `write tool://`, and direct-by-name calls working
//! across every mode, including read-only `Plan` and `Chat` modes).

use crate::host::AppHandle;
use crate::mcp::{
    native_registry::{find_entry, text_tool_result, NativeToolFuture, ToolLoadMode},
    registry::NativeToolContext,
    types::{
        canonical_tool_name, native_tool_call_tool, native_tool_search_tool, TOOL_CALL_NAME,
        TOOL_SEARCH_NAME,
    },
    ChatToolDefinition,
};
use serde_json::Value;

const ON_DEMAND: &str = "kivioOnDemand";
const MENTIONED_MCP: &str = "kivioMentionedMcp";
const DEFER_LOADING: &str = "deferLoading";
const PROMPT_START: &str = "\n\n<on_demand_tools>";
const PROMPT_END: &str = "</on_demand_tools>";

/// Small MCP setups (<= 4 tools and < ~1,200 tokens) stay upfront to save an
/// extra search round-trip; larger MCP catalogs automatically defer on demand.
pub(crate) const MCP_DIRECT_MAX_TOOLS: usize = 4;
pub(crate) const MCP_DIRECT_MAX_SCHEMA_CHARS: usize = 4_800;
const MCP_INLINE_CATALOG_MAX_TOOLS: usize = 8;
const MAX_SEARCH_RESULTS: usize = 6;
const MAX_MULTI_SEARCH_RESULTS: usize = 12;
const MAX_RESULTS_PER_CLAUSE: usize = 4;

fn is_meta_transport_tool(tool: &ChatToolDefinition) -> bool {
    tool.source == "native" && matches!(tool.name.as_str(), TOOL_SEARCH_NAME | TOOL_CALL_NAME)
}

fn is_mentioned_mcp(tool: &ChatToolDefinition) -> bool {
    tool.source == "mcp"
        && tool
            .annotations
            .as_ref()
            .and_then(|v| v.get(MENTIONED_MCP))
            .and_then(Value::as_bool)
            == Some(true)
}

fn has_explicit_defer_annotation(tool: &ChatToolDefinition) -> bool {
    tool.annotations
        .as_ref()
        .and_then(|v| v.get(DEFER_LOADING))
        .and_then(Value::as_bool)
        == Some(true)
}

fn estimated_tool_chars(tool: &ChatToolDefinition) -> usize {
    tool.openai_tool_name().len()
        + tool.description.len()
        + serde_json::to_string(&tool.input_schema)
            .map(|s| s.len())
            .unwrap_or(0)
}

fn should_defer_mcp_catalog(tools: &[ChatToolDefinition]) -> bool {
    let mut unmentioned_count = 0usize;
    let mut unmentioned_chars = 0usize;
    for tool in tools
        .iter()
        .filter(|t| t.source == "mcp" && !is_mentioned_mcp(t))
    {
        unmentioned_count += 1;
        unmentioned_chars += estimated_tool_chars(tool);
        if unmentioned_count > MCP_DIRECT_MAX_TOOLS
            || unmentioned_chars > MCP_DIRECT_MAX_SCHEMA_CHARS
        {
            return true;
        }
    }
    false
}

fn should_defer_tool(tool: &ChatToolDefinition, enabled: bool, defer_mcp: bool) -> bool {
    if !enabled || is_meta_transport_tool(tool) {
        return false;
    }
    match tool.source.as_str() {
        "native" => {
            find_entry(&tool.name).is_some_and(|entry| entry.load_mode == ToolLoadMode::OnDemand)
        }
        "mcp" => !is_mentioned_mcp(tool) && (defer_mcp || has_explicit_defer_annotation(tool)),
        _ => false,
    }
}

#[cfg(test)]
pub(crate) fn split_tools(
    tools: &[ChatToolDefinition],
    enabled: bool,
) -> (Vec<&ChatToolDefinition>, Vec<&ChatToolDefinition>) {
    let defer_mcp = enabled && should_defer_mcp_catalog(tools);
    tools
        .iter()
        .partition(|tool| !should_defer_tool(tool, enabled, defer_mcp))
}

pub(crate) fn is_volatile_tail_tool(tool: &ChatToolDefinition) -> bool {
    if tool.source == "mcp" {
        return true;
    }
    if tool.source != "native" {
        return false;
    }
    tool.name == crate::scheduled_tasks::tools::TOOL_NAME
        || matches!(
            tool.name.as_str(),
            "bot_items"
                | "bot_memory_forget"
                | "bot_send"
                | "orchestrator_capabilities"
                | "delegate_task"
                | "create_threads"
                | "task_status"
                | "task_cancel"
                | "kivio_thread_list"
                | "kivio_thread_read"
                | "kivio_thread_send"
                | "kivio_thread_wait"
                | "kivio_thread_interrupt"
                | "kivio_pending_request"
                | "kivio_submit_output"
        )
}

pub(crate) fn configure_tools(tools: &mut Vec<ChatToolDefinition>, enabled: bool) {
    tools.retain(|tool| !is_meta_transport_tool(tool));
    let defer_mcp = enabled && should_defer_mcp_catalog(tools);
    let mut deferred_any = false;

    for tool in tools.iter_mut() {
        if !matches!(tool.source.as_str(), "native" | "mcp") {
            continue;
        }
        let defer = should_defer_tool(tool, enabled, defer_mcp);
        if let Some(object) = tool.annotations.as_mut().and_then(Value::as_object_mut) {
            object.remove(ON_DEMAND);
            if object.is_empty() {
                tool.annotations = None;
            }
        }
        if defer {
            tool.annotations
                .get_or_insert_with(|| serde_json::json!({}))[ON_DEMAND] = true.into();
            deferred_any = true;
        }
    }

    if enabled && deferred_any {
        let insert_at = tools
            .iter()
            .position(is_volatile_tail_tool)
            .unwrap_or(tools.len());
        tools.splice(
            insert_at..insert_at,
            [native_tool_search_tool(), native_tool_call_tool()],
        );
    }
}

pub(crate) fn is_on_demand(tool: &ChatToolDefinition) -> bool {
    matches!(tool.source.as_str(), "native" | "mcp")
        && tool
            .annotations
            .as_ref()
            .and_then(|value| value.get(ON_DEMAND))
            .and_then(Value::as_bool)
            == Some(true)
}

fn summary(description: &str) -> String {
    let trimmed = description.trim();
    if trimmed.is_empty() {
        return "No description.".to_string();
    }
    let end = trimmed
        .char_indices()
        .find(|(_, ch)| matches!(ch, '.' | '。' | '!' | '?' | '\n'))
        .map_or(trimmed.len(), |(index, ch)| index + ch.len_utf8());
    trimmed[..end]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn catalog(tools: &[ChatToolDefinition]) -> String {
    catalog_filtered(tools, is_on_demand)
}

pub(crate) fn catalog_filtered<F>(tools: &[ChatToolDefinition], mut filter: F) -> String
where
    F: FnMut(&ChatToolDefinition) -> bool,
{
    let mut native_lines = Vec::new();
    let mut mcp_tools = Vec::new();
    for tool in tools {
        if !filter(tool) {
            continue;
        }
        if tool.source == "mcp" {
            mcp_tools.push(tool);
        } else {
            native_lines.push(format!(
                "{}: {}",
                tool.openai_tool_name(),
                summary(&tool.description)
            ));
        }
    }

    let mut lines = native_lines;
    if mcp_tools.len() <= MCP_INLINE_CATALOG_MAX_TOOLS {
        for tool in mcp_tools {
            lines.push(format!(
                "{}: {}",
                tool.openai_tool_name(),
                summary(&tool.description)
            ));
        }
    } else {
        let mut servers: Vec<(String, Vec<&ChatToolDefinition>)> = Vec::new();
        for tool in mcp_tools {
            let label = tool
                .server_name
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .or(tool.server_id.as_deref())
                .unwrap_or("mcp")
                .to_string();
            if let Some((_, group)) = servers.iter_mut().find(|(k, _)| *k == label) {
                group.push(tool);
            } else {
                servers.push((label, vec![tool]));
            }
        }
        for (server, group) in servers {
            let preview: Vec<String> = group.iter().take(6).map(|t| t.openai_tool_name()).collect();
            let suffix = if group.len() > 6 { ", …" } else { "" };
            lines.push(format!(
                "mcp [{server}] ({} tools: {}{suffix}) — query with tool_search",
                group.len(),
                preview.join(", ")
            ));
        }
    }

    lines.join("\n")
}

pub(crate) fn unavailable(name: &str) -> String {
    super::agent_preparation::disabled_builtin_tool_feedback(name).unwrap_or_else(|| {
        format!(
            "Kivio tool `{name}` is not enabled in the current tool set, so this call was not executed."
        )
    })
}

fn matches_tool_identifier(
    tool: &ChatToolDefinition,
    raw_name: &str,
    canonical: &str,
    unique_raw_mcp_name: bool,
) -> bool {
    if tool.source == "native" {
        return tool.name == canonical;
    }
    let wire = tool.openai_tool_name();
    wire == raw_name || tool.id == raw_name || (unique_raw_mcp_name && tool.name == raw_name)
}

pub(crate) fn find<'a>(
    tools: &'a [ChatToolDefinition],
    name: &str,
) -> Option<&'a ChatToolDefinition> {
    let trimmed = name.trim();
    let trimmed = trimmed.strip_prefix("tool://").unwrap_or(trimmed);
    let trimmed = trimmed.strip_prefix("select:").unwrap_or(trimmed).trim();
    if trimmed.is_empty() {
        return None;
    }
    let canonical = canonical_tool_name(trimmed);
    let raw_mcp_matches = tools
        .iter()
        .filter(|t| is_on_demand(t) && t.source == "mcp" && t.name == trimmed)
        .count();
    tools.iter().find(|tool| {
        is_on_demand(tool)
            && matches_tool_identifier(tool, trimmed, canonical, raw_mcp_matches == 1)
    })
}

/// Look up an executable target for `tool_call`: prefers on-demand tools, and
/// falls back to declared tools (excluding `tool_call` itself) so calling an
/// already-declared tool through `tool_call` still works seamlessly.
pub(crate) fn find_for_call<'a>(
    tools: &'a [ChatToolDefinition],
    name: &str,
) -> Option<&'a ChatToolDefinition> {
    if let Some(found) = find(tools, name) {
        return Some(found);
    }
    let trimmed = name.trim();
    let trimmed = trimmed.strip_prefix("tool://").unwrap_or(trimmed).trim();
    if trimmed.is_empty() || trimmed == TOOL_CALL_NAME {
        return None;
    }
    let canonical = canonical_tool_name(trimmed);
    let raw_mcp_matches = tools
        .iter()
        .filter(|t| t.source == "mcp" && t.name == trimmed)
        .count();
    tools.iter().find(|tool| {
        !(tool.source == "native" && tool.name == TOOL_CALL_NAME)
            && matches_tool_identifier(tool, trimmed, canonical, raw_mcp_matches == 1)
    })
}

fn compact_ts_type(schema: &Value, depth: usize) -> String {
    if depth > 3 {
        return "any".to_string();
    }
    if let Some(constant) = schema.get("const") {
        return constant.to_string();
    }
    if let Some(enum_values) = schema.get("enum").and_then(Value::as_array) {
        if !enum_values.is_empty() {
            let mut items: Vec<String> =
                enum_values.iter().take(6).map(|v| v.to_string()).collect();
            if enum_values.len() > 6 {
                items.push("...".to_string());
            }
            return items.join("|");
        }
    }
    for union_key in ["anyOf", "oneOf"] {
        if let Some(variants) = schema.get(union_key).and_then(Value::as_array) {
            let mut parts = Vec::new();
            for variant in variants.iter().take(4) {
                let rendered = compact_ts_type(variant, depth + 1);
                if !parts.contains(&rendered) {
                    parts.push(rendered);
                }
            }
            if !parts.is_empty() {
                return parts.join("|");
            }
        }
    }
    match schema.get("type") {
        Some(Value::String(ty)) => match ty.as_str() {
            "string" => "string".to_string(),
            "integer" => "integer".to_string(),
            "number" => "number".to_string(),
            "boolean" => "boolean".to_string(),
            "null" => "null".to_string(),
            "array" => {
                let item = schema
                    .get("items")
                    .map(|item| compact_ts_type(item, depth + 1))
                    .unwrap_or_else(|| "any".to_string());
                if item.contains('|') {
                    format!("({item})[]")
                } else {
                    format!("{item}[]")
                }
            }
            "object" => format_compact_object_type(schema, depth),
            other => other.to_string(),
        },
        Some(Value::Array(types)) => {
            let parts: Vec<String> = types
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
            if parts.is_empty() {
                "any".to_string()
            } else {
                parts.join("|")
            }
        }
        _ => {
            if schema.get("properties").is_some() {
                format_compact_object_type(schema, depth)
            } else {
                "any".to_string()
            }
        }
    }
}

fn format_compact_object_type(schema: &Value, depth: usize) -> String {
    let Some(props) = schema.get("properties").and_then(Value::as_object) else {
        if let Some(additional) = schema.get("additionalProperties").filter(|v| v.is_object()) {
            return format!("Record<string, {}>", compact_ts_type(additional, depth + 1));
        }
        return "Record<string, any>".to_string();
    };
    if props.is_empty() {
        return "{}".to_string();
    }
    let required: std::collections::HashSet<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let max_fields = if depth == 0 { 16 } else { 6 };
    let mut ordered: Vec<(&String, &Value, bool)> = props
        .iter()
        .map(|(k, v)| (k, v, required.contains(k.as_str())))
        .collect();
    // Keep required fields first, preserving schema order within each group.
    ordered.sort_by_key(|(_, _, is_req)| !*is_req);

    let mut fields = Vec::with_capacity(ordered.len().min(max_fields) + 1);
    for (key, prop_schema, is_req) in ordered.iter().take(max_fields) {
        let opt = if *is_req { "" } else { "?" };
        let ty = compact_ts_type(prop_schema, depth + 1);
        fields.push(format!("{key}{opt}: {ty}"));
    }
    if ordered.len() > max_fields {
        fields.push(format!("...(+{} more)", ordered.len() - max_fields));
    }
    format!("{{ {} }}", fields.join(", "))
}

fn native_return_signature(tool: &ChatToolDefinition) -> Option<&'static str> {
    if tool.source != "native" {
        return None;
    }
    match canonical_tool_name(&tool.name) {
        "read" => Some("string"),
        "glob" => Some("{ pattern: string, matches: { path: string }[], truncated: boolean }"),
        "grep" => Some("{ matches?: { path: string, line: integer, text: string }[], files?: string[], truncated: boolean }"),
        "bash" => Some("{ output: string, exit_code: integer, truncated: boolean }"),
        "web_search" => Some("{ queries: string[], citations: { title: string, url: string, snippet?: string }[] }"),
        "knowledge_search" => Some("{ hits: { citation: string, docName: string, score: number, text: string }[] }"),
        _ => None,
    }
}

/// Compact TypeScript-style callable signature for `tool_search` and `code_exec` schema hints.
/// Includes compact return shape when the tool declares an MCP `output_schema` or is a core
/// native tool with a deterministic return contract.
pub(crate) fn format_compact_signature(tool: &ChatToolDefinition) -> String {
    let wire_name = tool.openai_tool_name();
    let params = format_compact_object_type(&tool.input_schema, 0);
    if let Some(out_schema) = tool.output_schema.as_ref().filter(|v| !v.is_null()) {
        let ret = compact_ts_type(out_schema, 0);
        format!("{wire_name}({params}): {ret}")
    } else if let Some(ret) = native_return_signature(tool) {
        format!("{wire_name}({params}): {ret}")
    } else {
        format!("{wire_name}({params})")
    }
}

fn concise_description(description: &str, max_chars: usize) -> String {
    let collapsed = description.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        collapsed
    } else {
        let head: String = collapsed
            .chars()
            .take(max_chars.saturating_sub(1))
            .collect();
        format!("{head}…")
    }
}

fn format_tool_schema(tool: &ChatToolDefinition) -> String {
    let sig = format_compact_signature(tool);
    let desc = concise_description(&tool.description, 180);
    if desc.is_empty() {
        sig
    } else {
        format!("{sig}\n  {desc}")
    }
}

/// Detailed schema rendering used when `tool_search` or `read tool://` resolves a single
/// exact tool: preserves per-parameter descriptions and up to 32 properties so models can
/// fill complex MCP / composite native tool arguments accurately on the first attempt.
fn format_detailed_tool_schema(tool: &ChatToolDefinition) -> String {
    let mut lines = vec![format_compact_signature(tool)];
    let desc = concise_description(&tool.description, 360);
    if !desc.is_empty() {
        lines.push(format!("  {desc}"));
    }
    if let Some(props) = tool
        .input_schema
        .get("properties")
        .and_then(Value::as_object)
        .filter(|m| !m.is_empty())
    {
        let required: std::collections::HashSet<&str> = tool
            .input_schema
            .get("required")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let mut ordered: Vec<(&String, &Value, bool)> = props
            .iter()
            .map(|(k, v)| (k, v, required.contains(k.as_str())))
            .collect();
        ordered.sort_by_key(|(_, _, is_req)| !*is_req);

        let mut param_lines = Vec::new();
        for (key, prop_schema, is_req) in ordered.iter().take(32) {
            let prop_desc = prop_schema
                .get("description")
                .and_then(Value::as_str)
                .map(|d| concise_description(d, 140))
                .filter(|d| !d.is_empty());
            let has_nested = prop_schema
                .get("properties")
                .and_then(Value::as_object)
                .is_some_and(|p| !p.is_empty());
            if prop_desc.is_some() || has_nested || ordered.len() > 16 {
                let opt = if *is_req { "" } else { "?" };
                let ty = compact_ts_type(prop_schema, 1);
                match prop_desc {
                    Some(d) => param_lines.push(format!("  - {key}{opt}: {ty} — {d}")),
                    None => param_lines.push(format!("  - {key}{opt}: {ty}")),
                }
            }
        }
        if ordered.len() > 32 {
            param_lines.push(format!("  - ...(+{} more fields)", ordered.len() - 32));
        }
        if !param_lines.is_empty() {
            lines.extend(param_lines);
        }
    }
    lines.join("\n")
}

fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x3040..=0x30FF
            | 0xAC00..=0xD7AF
    )
}

fn tokenize_query(raw: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut push_unique = |tok: String| {
        if !tok.is_empty() && !tokens.contains(&tok) {
            tokens.push(tok);
        }
    };

    for segment in raw.split(|c: char| !c.is_alphanumeric()) {
        let seg = segment.trim();
        if seg.is_empty() {
            continue;
        }
        let mut ascii_buf = String::new();
        let mut cjk_run: Vec<char> = Vec::new();

        let flush_ascii = |buf: &mut String, push: &mut dyn FnMut(String)| {
            if !buf.is_empty() {
                push(buf.to_lowercase());
                buf.clear();
            }
        };
        let flush_cjk = |run: &mut Vec<char>, push: &mut dyn FnMut(String)| {
            if run.is_empty() {
                return;
            }
            if run.len() >= 2 {
                push(run.iter().collect());
                for win in run.windows(2) {
                    push(win.iter().collect());
                }
            } else {
                push(run[0].to_string());
            }
            run.clear();
        };

        for ch in seg.chars() {
            if is_cjk_char(ch) {
                flush_ascii(&mut ascii_buf, &mut push_unique);
                cjk_run.push(ch);
            } else {
                flush_cjk(&mut cjk_run, &mut push_unique);
                ascii_buf.push(ch);
            }
        }
        flush_ascii(&mut ascii_buf, &mut push_unique);
        flush_cjk(&mut cjk_run, &mut push_unique);
    }
    tokens
}

fn compile_query_regex(clause: &str) -> Option<regex::Regex> {
    let trimmed = clause.trim();
    let pattern = if let Some(inner) = trimmed
        .strip_prefix('/')
        .and_then(|rest| rest.strip_suffix('/'))
        .filter(|inner| !inner.is_empty())
    {
        inner
    } else if trimmed
        .chars()
        .any(|c| matches!(c, '*' | '?' | '+' | '|' | '^' | '$' | '[' | '(' | '\\'))
    {
        trimmed
    } else {
        return None;
    };
    regex::RegexBuilder::new(pattern)
        .case_insensitive(true)
        .size_limit(64 * 1024)
        .dfa_size_limit(64 * 1024)
        .build()
        .ok()
}

fn score_tool(
    tool: &ChatToolDefinition,
    query_lower: &str,
    tokens: &[String],
    query_regex: Option<&regex::Regex>,
) -> u32 {
    let wire = tool.openai_tool_name().to_lowercase();
    let name = tool.name.to_lowercase();
    let server = tool
        .server_name
        .as_deref()
        .or(tool.server_id.as_deref())
        .unwrap_or("")
        .to_lowercase();
    let desc = tool.description.to_lowercase();
    let prop_keys: Vec<String> = tool
        .input_schema
        .get("properties")
        .and_then(Value::as_object)
        .map(|m| m.keys().map(|k| k.to_lowercase()).collect())
        .unwrap_or_default();

    let mut score = 0u32;
    if let Some(re) = query_regex {
        if re.is_match(&wire) || re.is_match(&name) {
            score += 120;
        }
        if !server.is_empty() && re.is_match(&server) {
            score += 50;
        }
        if re.is_match(&desc) {
            score += 30;
        }
        if prop_keys.iter().any(|k| re.is_match(k)) {
            score += 25;
        }
    }
    if wire == query_lower || name == query_lower {
        score += 200;
    } else if wire.contains(query_lower) || name.contains(query_lower) {
        score += 80;
    }
    if !server.is_empty() && (server == query_lower || query_lower.contains(&server)) {
        score += 60;
    }
    for token in tokens {
        if name == *token || wire == *token {
            score += 50;
        } else if wire.contains(token) || name.contains(token) {
            score += 25;
        }
        if !server.is_empty() && server.contains(token) {
            score += 20;
        }
        if prop_keys.iter().any(|k| k == token || k.contains(token)) {
            score += 12;
        }
        if desc.contains(token) {
            score += 8;
        }
    }
    score
}

fn find_exact_in<'a>(
    candidates: &[&'a ChatToolDefinition],
    raw: &str,
) -> Option<&'a ChatToolDefinition> {
    let trimmed = raw.trim();
    let trimmed = trimmed.strip_prefix("tool://").unwrap_or(trimmed);
    let trimmed = trimmed.strip_prefix("select:").unwrap_or(trimmed).trim();
    if trimmed.is_empty() {
        return None;
    }
    let canonical = canonical_tool_name(trimmed);
    let raw_mcp_matches = candidates
        .iter()
        .filter(|t| t.source == "mcp" && t.name == trimmed)
        .count();
    candidates
        .iter()
        .copied()
        .find(|tool| matches_tool_identifier(tool, trimmed, canonical, raw_mcp_matches == 1))
}

fn clean_clause(raw: &str) -> &str {
    let trimmed = raw.trim();
    let trimmed = trimmed.strip_prefix("tool://").unwrap_or(trimmed);
    trimmed.strip_prefix("select:").unwrap_or(trimmed).trim()
}

pub(crate) fn search(tools: &[ChatToolDefinition], query: &str) -> String {
    search_callable(tools, query, is_on_demand)
}

/// Splits batch queries on `,`, `;`, or `\n` while preserving `/.../` regex literals and
/// `{m,n}` regex quantifiers intact.
fn split_search_clauses(cleaned: &str) -> Vec<&str> {
    if cleaned.starts_with('/') && cleaned.ends_with('/') && cleaned.len() >= 2 {
        return vec![cleaned];
    }
    let mut clauses = Vec::new();
    let mut start = 0usize;
    let mut brace_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut escaped = false;
    for (idx, ch) in cleaned.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '{' => brace_depth += 1,
            '}' => brace_depth = brace_depth.saturating_sub(1),
            '[' => bracket_depth += 1,
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            ',' | ';' | '\n' if brace_depth == 0 && bracket_depth == 0 => {
                let clause = clean_clause(&cleaned[start..idx]);
                if !clause.is_empty() {
                    clauses.push(clause);
                }
                start = idx + ch.len_utf8();
            }
            _ => {}
        }
    }
    let tail = clean_clause(&cleaned[start..]);
    if !tail.is_empty() {
        clauses.push(tail);
    }
    clauses
}

/// Filtered tool search supporting single queries, comma/semicolon-separated batch
/// queries, regex patterns, and space-separated multi-tool/multi-keyword queries with
/// compact TypeScript-style parameter signatures.
pub(crate) fn search_callable<F>(tools: &[ChatToolDefinition], query: &str, mut filter: F) -> String
where
    F: FnMut(&ChatToolDefinition) -> bool,
{
    let candidates: Vec<&ChatToolDefinition> = tools.iter().filter(|t| filter(t)).collect();
    let cleaned = clean_clause(query);

    if cleaned.is_empty() {
        let listing = catalog_filtered(tools, |t| candidates.iter().any(|c| c.id == t.id));
        return if listing.is_empty() {
            "No matching tools are available in this turn.".to_string()
        } else {
            listing
        };
    }

    let clauses = split_search_clauses(cleaned);

    if clauses.len() == 1 {
        let single = clauses[0];
        if let Some(exact) = find_exact_in(&candidates, single) {
            return format_detailed_tool_schema(exact);
        }
        // Space-separated list of exact tool identifiers (e.g. "automation schedule" or "op_1 op_2").
        let whitespace_terms: Vec<&str> = single.split_whitespace().collect();
        if whitespace_terms.len() >= 2 {
            let mut exact_hits: Vec<&ChatToolDefinition> = Vec::new();
            for term in &whitespace_terms {
                if let Some(hit) = find_exact_in(&candidates, term) {
                    if !exact_hits.iter().any(|existing| existing.id == hit.id) {
                        exact_hits.push(hit);
                    }
                }
            }
            if exact_hits.len() >= 2 {
                let total = exact_hits.len();
                let mut blocks: Vec<String> = exact_hits
                    .into_iter()
                    .take(MAX_MULTI_SEARCH_RESULTS)
                    .map(format_tool_schema)
                    .collect();
                if total > MAX_MULTI_SEARCH_RESULTS {
                    blocks.push(format!(
                        "[Showing top {MAX_MULTI_SEARCH_RESULTS} of {total} matching tools. Refine `query` to narrow further.]"
                    ));
                }
                return blocks.join("\n\n");
            }
        }
    }

    let multi = clauses.len() > 1;
    let limit = if multi {
        MAX_MULTI_SEARCH_RESULTS
    } else {
        MAX_SEARCH_RESULTS
    };

    let mut combined: Vec<(u32, &ChatToolDefinition)> = Vec::new();
    let mut total_distinct = 0usize;
    let mut seen_all: std::collections::HashSet<&str> = std::collections::HashSet::new();

    for clause in &clauses {
        if let Some(exact) = find_exact_in(&candidates, clause) {
            if seen_all.insert(exact.id.as_str()) {
                total_distinct += 1;
            }
            if let Some((score, _)) = combined.iter_mut().find(|(_, t)| t.id == exact.id) {
                *score = (*score).max(1_000);
            } else {
                combined.push((1_000, exact));
            }
            continue;
        }
        let query_lower = clause.to_lowercase();
        let tokens = tokenize_query(clause);
        let query_regex = compile_query_regex(clause);
        let mut scored: Vec<(u32, &ChatToolDefinition)> = candidates
            .iter()
            .copied()
            .filter_map(|tool| {
                let s = score_tool(tool, &query_lower, &tokens, query_regex.as_ref());
                (s > 0).then_some((s, tool))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0));
        for (_, tool) in &scored {
            if seen_all.insert(tool.id.as_str()) {
                total_distinct += 1;
            }
        }
        let per_clause = if multi {
            MAX_RESULTS_PER_CLAUSE
        } else {
            MAX_SEARCH_RESULTS
        };
        for (score, tool) in scored.into_iter().take(per_clause) {
            if let Some((existing, _)) = combined.iter_mut().find(|(_, t)| t.id == tool.id) {
                *existing = (*existing).max(score);
            } else {
                combined.push((score, tool));
            }
        }
    }

    combined.sort_by(|a, b| b.0.cmp(&a.0));

    if combined.is_empty() {
        let listing = catalog_filtered(tools, |t| candidates.iter().any(|c| c.id == t.id));
        return if listing.is_empty() {
            format!("No matching tools found for \"{cleaned}\".")
        } else {
            format!("No matching tools found for \"{cleaned}\". Available catalog:\n{listing}")
        };
    }

    if combined.len() == 1 {
        return format_detailed_tool_schema(combined[0].1);
    }

    let mut blocks: Vec<String> = combined
        .into_iter()
        .take(limit)
        .map(|(_, tool)| format_tool_schema(tool))
        .collect();
    if total_distinct > limit {
        blocks.push(format!(
            "[Showing top {limit} of {total_distinct} matching tools. Refine `query` to narrow further.]"
        ));
    }
    blocks.join("\n\n")
}

pub(crate) fn read(tools: &[ChatToolDefinition], path: &str) -> Result<String, String> {
    let name = path.strip_prefix("tool://").ok_or("Expected tool:// URL")?;
    if name.trim().is_empty() {
        return Ok(catalog(tools));
    }
    let tool = find(tools, name).ok_or_else(|| unavailable(name))?;
    Ok(format_detailed_tool_schema(tool))
}

pub(crate) fn call_tool_search<'a>(
    _app: &'a AppHandle,
    ctx: &'a NativeToolContext<'a>,
    _name: &'a str,
    arguments: Value,
) -> NativeToolFuture<'a> {
    Box::pin(async move {
        let query = arguments.get("query").and_then(Value::as_str).unwrap_or("");
        Ok(text_tool_result(search(ctx.run_tools, query)))
    })
}

pub(crate) fn call_tool_call_fallback<'a>(
    _app: &'a AppHandle,
    _ctx: &'a NativeToolContext<'a>,
    _name: &'a str,
    _arguments: Value,
) -> NativeToolFuture<'a> {
    Box::pin(async { Err("tool_call execution requires the run tool executor".into()) })
}

pub(crate) fn update_prompt(context: &mut String, tools: &[ChatToolDefinition]) {
    if let Some(start) = context.find(PROMPT_START) {
        if let Some(end) = context[start..].find(PROMPT_END) {
            context.replace_range(start..start + end + PROMPT_END.len(), "");
        }
    }
    let catalog = catalog(tools);
    if !catalog.is_empty() {
        context.push_str(&format!(
            "{PROMPT_START}\nThe following tools are available on demand.\n\
             Inspect full descriptions and JSON schemas with `tool_search` (`{{\"query\":\"<name or keyword>\"}}`).\n\
             Execute with `tool_call` (`{{\"name\":\"<exact_name>\",\"arguments\":{{...}}}}`). Calling the tool directly by name also works; the same permissions apply.\n\
             {catalog}\n{PROMPT_END}"
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::types::{
        native_automation_tool, native_html_render_tool, native_read_file_tool,
        native_write_file_tool,
    };

    fn make_mcp_tool(
        server_id: &str,
        server_name: &str,
        name: &str,
        desc: &str,
    ) -> ChatToolDefinition {
        ChatToolDefinition {
            id: format!("mcp__{server_id}__{name}"),
            name: name.to_string(),
            description: desc.to_string(),
            source: "mcp".to_string(),
            server_id: Some(server_id.to_string()),
            server_name: Some(server_name.to_string()),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": { "q": { "type": "string" } },
                "required": ["q"]
            }),
            sensitive: false,
            annotations: None,
            output_schema: None,
        }
    }

    #[test]
    fn final_set_controls_catalog_schema_and_execution_lookup() {
        crate::host_wiring::install_all_hosts();
        let mut tools = vec![
            native_read_file_tool(),
            native_write_file_tool(),
            native_automation_tool(),
        ];
        configure_tools(&mut tools, true);
        let (declared, deferred) = split_tools(&tools, true);
        assert_eq!(
            declared.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
            ["read", "write", "tool_search", "tool_call"]
        );
        assert_eq!(deferred.len(), 1);
        assert!(
            !tools
                .iter()
                .find(|t| t.name == "automation")
                .unwrap()
                .for_run(&Default::default())
                .declared
        );
        assert_eq!(read(&tools, "tool://").unwrap().lines().count(), 1);
        assert!(read(&tools, "tool://automation")
            .unwrap()
            .contains("automation"));
        assert!(search(&tools, "workflow").contains("automation({"));
        assert_eq!(find(&tools, "automation_list").unwrap().name, "automation");
        assert!(read(&tools, "tool://schedule")
            .unwrap_err()
            .contains("not enabled"));
        tools.retain(|tool| tool.name != "automation");
        configure_tools(&mut tools, true);
        assert!(catalog(&tools).is_empty());
        assert!(!tools
            .iter()
            .any(|t| t.name == "tool_search" || t.name == "tool_call"));
        assert!(find(&tools, "automation").is_none());
        assert!(read(&tools, "tool://automation").is_err());
    }

    #[test]
    fn plan_and_chat_modes_without_write_still_defer_on_demand_tools() {
        crate::host_wiring::install_all_hosts();
        // Chat mode: neither `read` nor `write` is present, yet `html_render` and `automation` defer cleanly!
        let mut chat_tools = vec![native_html_render_tool(), native_automation_tool()];
        configure_tools(&mut chat_tools, true);
        let declared_names: Vec<_> = chat_tools
            .iter()
            .filter(|t| !is_on_demand(t))
            .map(|t| t.name.as_str())
            .collect();
        assert_eq!(declared_names, ["tool_search", "tool_call"]);
        assert_eq!(catalog(&chat_tools).lines().count(), 2);

        // Turning `enabled = false` removes meta-tools and restores full upfront declarations.
        configure_tools(&mut chat_tools, false);
        assert!(chat_tools
            .iter()
            .all(|tool| tool.for_run(&Default::default()).declared));
        assert_eq!(
            chat_tools
                .iter()
                .map(|t| t.name.as_str())
                .collect::<Vec<_>>(),
            ["html_render", "automation"]
        );
        assert!(catalog(&chat_tools).is_empty());
    }

    #[test]
    fn small_mcp_stays_direct_while_large_mcp_catalogs_defer_unless_mentioned() {
        crate::host_wiring::install_all_hosts();
        // <= 4 small MCP tools stay declared upfront (no extra search round-trip).
        let mut small = vec![
            native_read_file_tool(),
            make_mcp_tool("calc", "Calc", "add", "Add two numbers."),
        ];
        configure_tools(&mut small, true);
        assert!(small[1].for_run(&Default::default()).declared);
        assert!(catalog(&small).is_empty());

        // > 4 unmentioned MCP tools automatically defer on demand, while @-mentioned servers stay upfront!
        let mut large = vec![native_read_file_tool()];
        for idx in 0..6 {
            large.push(make_mcp_tool(
                "github",
                "GitHub",
                &format!("issue_op_{idx}"),
                "Manage GitHub repository issues and labels.",
            ));
        }
        let mut mentioned = make_mcp_tool("linear", "Linear", "list_cycles", "List team cycles.");
        mentioned.annotations = Some(serde_json::json!({ (MENTIONED_MCP): true }));
        large.push(mentioned);

        configure_tools(&mut large, true);
        assert_eq!(
            large
                .iter()
                .filter(|t| t.source == "mcp" && is_on_demand(t))
                .count(),
            6
        );
        let linear = large.iter().find(|t| t.name == "list_cycles").unwrap();
        assert!(linear.for_run(&Default::default()).declared);
        assert!(search(&large, "github issue_op_2").contains("mcp__github__issue_op_2"));
        assert_eq!(
            find_for_call(&large, "mcp__github__issue_op_2")
                .unwrap()
                .name,
            "issue_op_2"
        );
    }

    #[test]
    fn non_native_non_mcp_sources_stay_untouched() {
        crate::host_wiring::install_all_hosts();
        for source in ["mixer", "skill"] {
            let mut tools = vec![
                native_read_file_tool(),
                native_write_file_tool(),
                native_automation_tool(),
            ];
            tools[2].source = source.into();
            tools[2].annotations = Some(serde_json::json!({(ON_DEMAND): true}));
            let original = serde_json::to_value(&tools[2]).unwrap();
            configure_tools(&mut tools, true);
            assert!(catalog(&tools).is_empty());
            assert!(tools[2].for_run(&Default::default()).declared);
            assert_eq!(serde_json::to_value(&tools[2]).unwrap(), original);
        }
    }

    #[test]
    fn prompt_refresh_drops_unavailable_tools_and_preserves_other_context() {
        crate::host_wiring::install_all_hosts();
        let mut tools = vec![
            native_read_file_tool(),
            native_write_file_tool(),
            native_automation_tool(),
        ];
        tools[2].description = "First sentence. Second sentence.\nMore details".into();
        configure_tools(&mut tools, true);
        assert_eq!(catalog(&tools), "automation: First sentence.");
        let mut context = "Existing context".to_string();
        update_prompt(&mut context, &tools);
        let once = context.clone();
        update_prompt(&mut context, &tools);
        assert_eq!(context, once);
        assert_eq!(context.matches(PROMPT_START).count(), 1);
        assert!(context.contains("Calling the tool directly by name also works"));
        configure_tools(&mut tools, false);
        update_prompt(&mut context, &tools);
        assert_eq!(context.trim(), "Existing context");
    }

    #[test]
    fn multi_query_compact_signature_and_filtered_callable_search() {
        crate::host_wiring::install_all_hosts();
        let mut tools = vec![
            native_read_file_tool(),
            native_automation_tool(),
            ChatToolDefinition {
                id: "mcp__github__list_issues".into(),
                name: "list_issues".into(),
                description: "List GitHub repository issues with state, assignee, label, pagination, and sorting filters.".into(),
                source: "mcp".into(),
                server_id: Some("github".into()),
                server_name: Some("GitHub".into()),
                input_schema: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "owner": { "type": "string", "description": "Repository owner login or org name" },
                        "repo": { "type": "string", "description": "Repository slug name" },
                        "state": { "type": "string", "enum": ["open", "closed", "all"], "description": "Filter by issue state" },
                        "per_page": { "type": "integer", "description": "Results per page (max 100)" },
                        "labels": { "type": "array", "items": { "type": "string" }, "description": "Label filters" }
                    },
                    "required": ["owner", "repo"],
                    "additionalProperties": false
                }),
                sensitive: false,
                annotations: Some(serde_json::json!({ "deferLoading": true })),
                output_schema: None,
            },
            ChatToolDefinition {
                id: "mcp__linear__list_cycles".into(),
                name: "list_cycles".into(),
                description: "List Linear team cycles.".into(),
                source: "mcp".into(),
                server_id: Some("linear".into()),
                server_name: Some("Linear".into()),
                input_schema: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "teamId": { "type": "string", "description": "Linear team UUID" },
                        "limit": { "type": "integer", "description": "Maximum cycles to return" }
                    },
                    "required": ["teamId"]
                }),
                sensitive: false,
                annotations: Some(serde_json::json!({ "deferLoading": true })),
                output_schema: None,
            },
        ];
        configure_tools(&mut tools, true);

        // Compact TypeScript-style signature saves >= 60% chars compared to raw JSON schema!
        let github_tool = tools.iter().find(|t| t.name == "list_issues").unwrap();
        let raw_len = github_tool.openai_tool_name().len()
            + github_tool.description.len()
            + github_tool.input_schema.to_string().len()
            + 24;
        let compact = format_tool_schema(github_tool);
        assert!(compact.contains("mcp__github__list_issues({ owner: string, repo: string,"));
        assert!(compact.contains(r#"state?: "open"|"closed"|"all""#));
        assert!(compact.contains("labels?: string[]"));
        assert!(
            compact.len() * 100 < raw_len * 45,
            "expected >55% size reduction: compact={} vs raw={}",
            compact.len(),
            raw_len
        );

        // Comma/semicolon multi-query returns both tools in one shot.
        let batch = search(&tools, "github list_issues, linear list_cycles");
        assert!(batch.contains("mcp__github__list_issues("));
        assert!(batch.contains("mcp__linear__list_cycles("));

        // Space-separated exact identifiers also return both tools.
        let spaced = search(&tools, "list_issues list_cycles");
        assert!(spaced.contains("mcp__github__list_issues("));
        assert!(spaced.contains("mcp__linear__list_cycles("));

        // Filtered callable search hides inner-denylisted tools like `automation`.
        let filtered_exact = search_callable(&tools, "automation", |t| t.name != "automation");
        assert!(!filtered_exact.contains("automation({"));
        let filtered_empty = search_callable(&tools, "", |t| t.name != "automation");
        assert!(!filtered_empty.contains("automation:"));
        assert!(filtered_empty.contains("mcp__github__list_issues:"));
    }

    #[test]
    fn exact_search_preserves_param_descriptions_output_schema_regex_and_cjk() {
        crate::host_wiring::install_all_hosts();
        let mut tools = vec![
            native_read_file_tool(),
            ChatToolDefinition {
                id: "mcp__github__list_issues".into(),
                name: "list_issues".into(),
                description: "List GitHub repository issues.".into(),
                source: "mcp".into(),
                server_id: Some("github".into()),
                server_name: Some("GitHub".into()),
                input_schema: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "owner": { "type": "string", "description": "Repository owner login or org name" },
                        "repo": { "type": "string", "description": "Repository slug name" }
                    },
                    "required": ["owner", "repo"]
                }),
                sensitive: false,
                annotations: Some(serde_json::json!({ "deferLoading": true })),
                output_schema: Some(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "items": { "type": "array", "items": { "type": "object" } },
                        "total": { "type": "integer" }
                    },
                    "required": ["items", "total"]
                })),
            },
            ChatToolDefinition {
                id: "mcp__feishu__create_reminder".into(),
                name: "create_reminder".into(),
                description: "创建飞书定时调度提醒与周期日程任务".into(),
                source: "mcp".into(),
                server_id: Some("feishu".into()),
                server_name: Some("Feishu".into()),
                input_schema: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "calendar_id": { "type": "string", "description": "Target calendar identifier" }
                    },
                    "required": ["calendar_id"]
                }),
                sensitive: false,
                annotations: Some(serde_json::json!({ "deferLoading": true })),
                output_schema: None,
            },
        ];
        configure_tools(&mut tools, true);

        // 1. Exact single-tool lookup includes output_schema return shape AND parameter descriptions.
        let exact = search(&tools, "mcp__github__list_issues");
        assert!(
            exact.contains("mcp__github__list_issues({ owner: string, repo: string }): { items: Record<string, any>[], total: integer }"),
            "unexpected exact signature with output_schema: {exact}"
        );
        assert!(exact.contains("- owner: string — Repository owner login or org name"));
        assert!(exact.contains("- repo: string — Repository slug name"));

        // 2. Regex query matches multiple tools by pattern (including `{m,n}` quantifier commas).
        let re_hit = search(&tools, "/list_issues|create_reminder/");
        assert!(re_hit.contains("mcp__github__list_issues("));
        assert!(re_hit.contains("mcp__feishu__create_reminder("));
        let re_quant = search(&tools, "/create_[a-z]{4,10}/");
        assert!(re_quant.contains("mcp__feishu__create_reminder("));

        // 2b. Core native tools expose deterministic return shapes via callable search.
        let read_sig = search_callable(&tools, "read", |t| t.name == "read");
        assert!(
            read_sig.contains("): string"),
            "expected native read return signature, got: {read_sig}"
        );

        // 3. CJK bigram matching finds Chinese descriptions even when words are non-contiguous.
        let cjk_hit = search(&tools, "定时任务");
        assert!(
            cjk_hit.contains("mcp__feishu__create_reminder("),
            "expected CJK bigram hit, got: {cjk_hit}"
        );

        // 4. Schema property key matching finds tools by parameter name.
        let param_hit = search(&tools, "calendar_id");
        assert!(
            param_hit.contains("mcp__feishu__create_reminder("),
            "expected schema property key hit, got: {param_hit}"
        );
        assert!(param_hit.contains("- calendar_id: string — Target calendar identifier"));

        // 5. Invalid regex query gracefully degrades to token search without erroring.
        let bad_re = search(&tools, "list_issues[unclosed");
        assert!(bad_re.contains("mcp__github__list_issues("));
    }

    #[test]
    fn setting_defaults_on_and_false_survives_roundtrip() {
        let default: crate::settings::ChatToolsConfig = serde_json::from_str("{}").unwrap();
        assert!(default.tools_on_demand);
        let disabled: crate::settings::ChatToolsConfig =
            serde_json::from_value(serde_json::json!({"toolsOnDemand":false})).unwrap();
        assert!(!disabled.tools_on_demand);
        assert_eq!(
            serde_json::to_value(disabled).unwrap()["toolsOnDemand"],
            false
        );
    }
}
