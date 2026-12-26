//! Adapter-side request debug capture types and header credential masking.
//!
//! `kivio-providers` emits sanitized capture payloads via callback; `src-tauri`
//! owns the ring buffer and disk mirror in `chat::request_debug`.

use std::collections::BTreeMap;

use kivio_agent_sdk::model::{GenerateOutput, GenerateRequest};
use kivio_host_core::settings::ModelProvider;
use serde_json::Value;

/// Header keys (lower-cased) whose values carry credentials and must be masked.
const SENSITIVE_HEADER_KEYS: &[&str] = &[
    "authorization",
    "x-api-key",
    "api-key",
    "x-goog-api-key",
    "x-api-token",
];

pub enum DebugResponseCapture<'a> {
    Output {
        output: &'a GenerateOutput,
        status_code: Option<u16>,
    },
    Error {
        error: &'a str,
        status_code: Option<u16>,
    },
}

pub struct DebugCaptureArgs<'a> {
    pub provider: &'a ModelProvider,
    pub request: &'a GenerateRequest,
    pub label: &'a str,
    pub started_at: i64,
    pub duration_ms: u64,
    pub status: &'a str,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub body: Value,
    pub stream: bool,
    pub response: DebugResponseCapture<'a>,
}

/// 调试记录保留服务地址和模型路径。查询参数及 URL 凭据可能包含鉴权信息。
pub(super) fn sanitize_url(raw: &str) -> String {
    let Ok(mut url) = reqwest::Url::parse(raw) else {
        return String::new();
    };
    let _ = url.set_username("");
    let _ = url.set_password(None);
    let gemini_sse = url
        .query_pairs()
        .any(|(key, value)| key == "alt" && value == "sse");
    url.set_query(gemini_sse.then_some("alt=sse"));
    url.set_fragment(None);
    url.into()
}

/// Return a copy of `headers` with credential values masked. Non-sensitive headers pass
/// through unchanged. Comparison is case-insensitive on the header name.
pub fn sanitize_headers(headers: BTreeMap<String, String>) -> BTreeMap<String, String> {
    headers
        .into_iter()
        .map(|(name, value)| {
            if SENSITIVE_HEADER_KEYS.contains(&name.to_ascii_lowercase().as_str()) {
                (name, mask_secret(&value))
            } else {
                (name, value)
            }
        })
        .collect()
}

/// Mask a credential to a short preview. Keeps an optional `Bearer ` scheme prefix and the
/// first 4 chars of the secret (matching the capture-proxy convention `sk-xxxx…`).
pub fn mask_secret(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let (prefix, secret) = match trimmed.split_once(' ') {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("bearer") => {
            (format!("{scheme} "), rest)
        }
        _ => (String::new(), trimmed),
    };
    let preview: String = secret.chars().take(4).collect();
    format!("{prefix}{preview}…")
}
