//! WebRouter search: keyless, runs the open-source WebRouter CLI through `uvx`.
//!
//! The child process gets only an allowlist of environment variables, so no
//! provider API key from Kivio's environment reaches it. Proxy variables are
//! on the list, so the app's network proxy setting (written into the process
//! environment by `network_proxy`) applies to it like to other child tools.

use std::time::Duration;

use serde::Deserialize;

use super::WebSearchResult;

/// The WebRouter release `uvx` installs and runs.
const WEBROUTER_PACKAGE: &str = "webrouter==0.19.0";

/// Covers the first run too, when `uvx` downloads WebRouter.
const WEBROUTER_TIMEOUT: Duration = Duration::from_secs(60);

/// Page text per result can be long; keep the excerpt short.
const WEBROUTER_MAX_CONTENT_CHARS: usize = 1000;

/// Everything the WebRouter process may see. API keys are left out on purpose.
const ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "PATHEXT",
    "HOME",
    "USERPROFILE",
    "TMPDIR",
    "TEMP",
    "TMP",
    "LANG",
    "LC_ALL",
    "SYSTEMROOT",
    "LOCALAPPDATA",
    "APPDATA",
    "XDG_CACHE_HOME",
    "XDG_DATA_HOME",
    "UV_CACHE_DIR",
    "UV_PYTHON_INSTALL_DIR",
    // uv's package index and TLS settings, for company mirrors and custom certificates.
    "UV_INDEX_URL",
    "UV_EXTRA_INDEX_URL",
    "UV_DEFAULT_INDEX",
    "UV_INDEX",
    "UV_NATIVE_TLS",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
];

#[derive(Debug, Deserialize)]
struct WebRouterResponse {
    #[serde(default)]
    results: Vec<WebRouterResult>,
}

#[derive(Debug, Deserialize)]
struct WebRouterResult {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    url: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    published_date: Option<String>,
}

/// `uvx` arguments. The query goes after `--`, so a query that starts with `-`
/// is never read as a flag.
pub(super) fn webrouter_args(query: &str, max_results: u8) -> Vec<String> {
    let mut args: Vec<String> = [
        "--python",
        ">=3.11",
        "--from",
        WEBROUTER_PACKAGE,
        "webrouter",
        "search",
        "-n",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    args.push(max_results.clamp(1, 10).to_string());
    args.extend(["--no-data-apis", "--timeout", "30", "--"].map(String::from));
    args.push(query.to_string());
    args
}

/// Keep only the allowlisted variables. Windows names are case-insensitive,
/// so there a variable matches in any case and is passed once under its
/// upper-case name, an exact upper-case name winning over another spelling.
pub(super) fn webrouter_env(
    vars: impl IntoIterator<Item = (String, String)>,
    windows: bool,
) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (name, value) in vars {
        if !windows {
            if ENV_ALLOWLIST.contains(&name.as_str()) {
                out.push((name, value));
            }
            continue;
        }
        let key = name.to_ascii_uppercase();
        if !ENV_ALLOWLIST.contains(&key.as_str()) {
            continue;
        }
        match out.iter_mut().find(|(existing, _)| *existing == key) {
            Some(entry) if name == key => entry.1 = value,
            Some(_) => {}
            None => out.push((key, value)),
        }
    }
    out
}

fn is_http_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"));
    rest.is_some_and(|host| !host.is_empty() && !host.starts_with('/'))
}

/// Parse `webrouter search` JSON. Only http(s) links are kept.
pub(super) fn webrouter_web_results(
    stdout: &[u8],
    max_results: usize,
) -> Result<Vec<WebSearchResult>, String> {
    let parsed: WebRouterResponse = serde_json::from_slice(stdout)
        .map_err(|_| "WebRouter search returned invalid output".to_string())?;
    Ok(parsed
        .results
        .into_iter()
        .filter(|result| is_http_url(&result.url))
        .take(max_results)
        .map(|result| {
            let url = result.url.trim().to_string();
            let title = result
                .title
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| url.clone());
            let content = result
                .content
                .filter(|c| !c.trim().is_empty())
                .or(result.description)
                .unwrap_or_default();
            WebSearchResult {
                title,
                url,
                content: content
                    .trim()
                    .chars()
                    .take(WEBROUTER_MAX_CONTENT_CHARS)
                    .collect(),
                published_date: result.published_date.filter(|d| !d.trim().is_empty()),
                score: None,
                image_url: None,
            }
        })
        .collect())
}

/// Run one keyless WebRouter search. Errors are fixed messages; the CLI's
/// stderr is never shown, so nothing from the child leaks into the chat.
pub(super) async fn search_webrouter(
    query: &str,
    max_results: u8,
) -> Result<Vec<WebSearchResult>, String> {
    let mut command = tokio::process::Command::new("uvx");
    command
        .args(webrouter_args(query, max_results))
        .env_clear()
        .envs(webrouter_env(std::env::vars(), cfg!(windows)))
        .current_dir(std::env::temp_dir())
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    let output = match tokio::time::timeout(WEBROUTER_TIMEOUT, command.output()).await {
        Err(_) => return Err("WebRouter search timed out".to_string()),
        Ok(Err(err)) if err.kind() == std::io::ErrorKind::NotFound => return Err(
            "WebRouter needs uv: install it from https://docs.astral.sh/uv/ so that uvx is on PATH"
                .to_string(),
        ),
        Ok(Err(_)) => return Err("WebRouter search could not start".to_string()),
        Ok(Ok(output)) => output,
    };
    if !output.status.success() {
        return Err("WebRouter search failed".to_string());
    }
    webrouter_web_results(&output.stdout, max_results.clamp(1, 10) as usize)
}

#[cfg(test)]
mod tests {
    use super::{webrouter_args, webrouter_env, webrouter_web_results};

    fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn sorted(mut env: Vec<(String, String)>) -> Vec<(String, String)> {
        env.sort();
        env
    }

    #[test]
    fn args_put_the_query_after_the_separator_and_cap_results() {
        let args = webrouter_args("-rf docker tutorial", 3);
        assert_eq!(
            args,
            vec![
                "--python",
                ">=3.11",
                "--from",
                "webrouter==0.19.0",
                "webrouter",
                "search",
                "-n",
                "3",
                "--no-data-apis",
                "--timeout",
                "30",
                "--",
                "-rf docker tutorial",
            ]
        );
        assert_eq!(webrouter_args("q", 50)[7], "10");
        assert_eq!(webrouter_args("q", 0)[7], "1");
    }

    #[test]
    fn env_keeps_only_the_allowlist() {
        let env = webrouter_env(
            pairs(&[
                ("PATH", "/usr/bin"),
                ("HOME", "/home/me"),
                ("HTTPS_PROXY", "http://127.0.0.1:8080"),
                ("TAVILY_API_KEY", "secret"),
                ("EXA_API_KEY", "secret"),
                ("OPENAI_API_KEY", "secret"),
                ("KEENABLE_API_KEY", "secret"),
                ("Path", "/ignored-off-windows"),
                ("UV_DEFAULT_INDEX", "https://mirror.example/simple"),
                ("UV_NATIVE_TLS", "1"),
            ]),
            false,
        );
        assert_eq!(
            sorted(env),
            pairs(&[
                ("HOME", "/home/me"),
                ("HTTPS_PROXY", "http://127.0.0.1:8080"),
                ("PATH", "/usr/bin"),
                ("UV_DEFAULT_INDEX", "https://mirror.example/simple"),
                ("UV_NATIVE_TLS", "1"),
            ])
        );
    }

    #[test]
    fn env_matches_windows_names_in_any_case() {
        let env = webrouter_env(
            pairs(&[
                ("Path", "C:\\bin"),
                ("SystemRoot", "C:\\Windows"),
                ("temp", "C:\\t"),
                ("TEMP", "C:\\T"),
                ("Https_Proxy", "http://proxy:8080"),
                ("tavily_api_key", "secret"),
            ]),
            true,
        );
        assert_eq!(
            sorted(env),
            pairs(&[
                ("HTTPS_PROXY", "http://proxy:8080"),
                ("PATH", "C:\\bin"),
                ("SYSTEMROOT", "C:\\Windows"),
                ("TEMP", "C:\\T"),
            ])
        );
    }

    #[test]
    fn results_keep_only_http_links() {
        let body = br#"{"provider": "nimble", "results": [
            {"url": "https://go.dev/blog/go1.27", "title": "Go 1.27 is released", "description": "Short.", "content": "Long page text.", "published_date": "2026-08-12"},
            {"url": "javascript:alert(1)", "title": "Bad scheme", "description": "x"},
            {"url": "ftp://files.example.com/a.txt", "title": "FTP", "description": "x"},
            {"url": "/relative/path", "title": "Relative", "description": "x"},
            {"url": "https:///no-host", "title": "No host", "description": "x"},
            {"url": "https://go.dev/doc/go1.27", "title": "", "description": "Only a description.", "content": ""},
            {"url": "https://example.com/third", "title": "Over the limit", "description": "x"}
        ]}"#;
        let results = webrouter_web_results(body, 2).expect("parses");
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].url, "https://go.dev/blog/go1.27");
        assert_eq!(results[0].content, "Long page text.");
        assert_eq!(results[0].published_date.as_deref(), Some("2026-08-12"));
        assert_eq!(results[1].title, "https://go.dev/doc/go1.27");
        assert_eq!(results[1].content, "Only a description.");
        assert!(webrouter_web_results(b"not json", 5).is_err());
    }
}
