//! Provider-agnostic Chat model contracts and provider adapters.
//!
//! Runtime code should exchange `GenerateRequest`, `GenerateOutput`, and `StreamPart`.
//! Provider-specific JSON belongs inside this module's adapters.

pub mod context_usage;

pub mod anthropic;
pub mod debug;
mod error;
pub mod gemini;
mod legacy;
pub mod openai;
pub mod responses;
pub mod types;
pub mod video;

use kivio_host_core::settings::{
    CacheRetention, ModelProvider, ProviderApiFormat, ProviderKeyContext,
};

use std::{borrow::Cow, future::Future, sync::Mutex};

use crate::host::ProviderRuntime;
use crate::usage::UsageRecordInput;

use anthropic::AnthropicMessagesProvider;
pub use error::extract_status_code;
pub use error::is_permanent_provider_error;
pub(crate) use error::{is_client_or_group_restriction, CLIENT_OR_GROUP_RESTRICTION};
pub use error::{is_missing_stream_terminal_error, stream_read_error, ModelError, ModelErrorKind};
use gemini::GeminiProvider;
pub use legacy::{
    generate_request_from_model_messages, generate_request_from_openai_messages,
    split_workbench_system_suffix, WORKBENCH_LOCATION_PROMPT_HEAD,
};
use openai::OpenAiChatProvider;
use responses::OpenAiResponsesProvider;
pub use types::*;

/// Host-injected runtime, HTTP client selector, debug capture, and usage ledger hooks
/// for executing a model call without coupling to the host `AppState`.
pub struct ModelCallContext<'a> {
    pub runtime: &'a dyn ProviderRuntime,
    pub client_for: &'a (dyn Fn(&ModelProvider) -> reqwest::Client + Sync),
    pub debug_enabled: bool,
    pub record_debug: &'a (dyn Fn(debug::DebugCaptureArgs<'_>) + Sync),
    pub record_usage: &'a (dyn Fn(UsageRecordInput<'_>) + Sync),
}

impl<'a> ModelCallContext<'a> {
    pub fn with_shared_http(
        runtime: &'a dyn ProviderRuntime,
        client_for: &'a (dyn Fn(&ModelProvider) -> reqwest::Client + Sync),
    ) -> Self {
        Self {
            runtime,
            client_for,
            debug_enabled: false,
            record_debug: &|_| (),
            record_usage: &|_| (),
        }
    }
}

pub(crate) struct ModelTransport<'a> {
    pub(crate) client: reqwest::Client,
    last_connection: Mutex<Option<String>>,
    pub(crate) runtime: &'a dyn ProviderRuntime,
    pub(crate) retry_attempts: usize,
    pub(crate) debug_enabled: bool,
    pub(crate) record_debug: &'a (dyn Fn(debug::DebugCaptureArgs<'_>) + Sync),
    pub(crate) record_usage: &'a (dyn Fn(UsageRecordInput<'_>) + Sync),
}

impl<'a> ModelTransport<'a> {
    async fn send<F, Fut>(
        &self,
        provider: ProviderConfig<'_>,
        label: &str,
        send: F,
    ) -> Result<reqwest::Response, ModelError>
    where
        F: Fn(&str) -> Fut,
        Fut: Future<Output = Result<reqwest::Response, reqwest::Error>>,
    {
        let contexts = provider.key_contexts();
        crate::api::send_with_failover_cancelable(
            self.runtime,
            label,
            self.retry_attempts,
            provider.id,
            &contexts,
            || false,
            |context| {
                *self
                    .last_connection
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()) = context.connection_id.clone();
                send(&context.key)
            },
        )
        .await
    }

    /// 路由池保存各连接的有效模型覆盖，用量以本次实际尝试的连接和定价入账。
    fn usage_provider(&self, provider: &'a ModelProvider) -> Cow<'a, ModelProvider> {
        let connection_id = self
            .last_connection
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let Some(index) = provider
            .connections
            .iter()
            .position(|connection| Some(&connection.id) == connection_id.as_ref())
        else {
            return Cow::Borrowed(provider);
        };
        if index == 0 {
            return Cow::Borrowed(provider);
        }
        let mut actual = provider.clone();
        actual
            .model_overrides
            .extend(provider.connections[index].model_overrides.clone());
        actual.connections.swap(0, index);
        Cow::Owned(actual)
    }

    #[cfg(test)]
    pub(crate) fn for_test(runtime: &'a dyn ProviderRuntime, provider: &ModelProvider) -> Self {
        let shared = crate::api::shared_http_client();
        Self {
            client: crate::api::client_for_provider(&shared, provider),
            last_connection: Mutex::new(None),
            runtime,
            retry_attempts: 1,
            debug_enabled: false,
            record_debug: &|_| (),
            record_usage: &|_| (),
        }
    }
}

#[derive(Clone, Copy)]
struct ProviderConfig<'a> {
    source: &'a ModelProvider,
    id: &'a str,
    connection_id: Option<&'a str>,
    base_url: &'a str,
    api_keys: &'a [String],
    preferred_api_key: Option<&'a str>,
    api_format: ProviderApiFormat,
    cache_retention: CacheRetention,
    compress_request_body: bool,
    claude_code: bool,
    codex_identity: bool,
    codex_oauth: bool,
    chatgpt_plan: bool,
    antigravity: bool,
    opencode_free: bool,
}

impl<'a> ProviderConfig<'a> {
    fn from_settings(provider: &'a ModelProvider) -> Self {
        Self {
            source: provider,
            id: &provider.id,
            connection_id: provider
                .connections
                .first()
                .map(|connection| connection.id.as_str()),
            base_url: &provider.base_url,
            api_keys: &provider.api_keys,
            preferred_api_key: provider.preferred_api_key(),
            api_format: provider.api_format_kind(),
            cache_retention: provider.cache_retention(),
            compress_request_body: provider.compress_request_body,
            claude_code: crate::provider_request::is_claude_code_identity(provider),
            codex_identity: crate::provider_request::is_codex_identity(provider),
            codex_oauth: crate::provider_oauth::is_codex(provider),
            chatgpt_plan: crate::provider_oauth::is_chatgpt(provider),
            antigravity: crate::provider_oauth::antigravity::is_provider(provider),
            opencode_free: provider.is_opencode_free(),
        }
    }

    fn key_contexts(&self) -> Vec<ProviderKeyContext> {
        self.source
            .key_contexts_for(self.api_keys, self.connection_id)
    }
}

fn adapt_request_protocol(
    provider: &mut ModelProvider,
    request: &mut GenerateRequest,
) -> Result<(), ModelError> {
    // 旧版供应商的 Chat 只是基础协议，物化 Key 后仍需按官方端点的工具能力转换请求。
    // 新配置（含已锁定的手动协议）已经完成逐模型选路，不能被二次转换。
    if provider
        .connections
        .first()
        .is_some_and(|source| !source.legacy_chat_routing)
    {
        return Ok(());
    }
    let deepseek_search = request.options.builtin_web_search
        && request.options.tool_choice != ToolChoice::None
        && crate::util::is_official_deepseek_api(&provider.base_url);
    if deepseek_search && crate::util::is_official_deepseek_anthropic_api(&provider.base_url) {
        set_adapted_protocol(provider, ProviderApiFormat::AnthropicMessages);
        return Ok(());
    }
    if provider.api_format_kind() != ProviderApiFormat::OpenAiChat {
        return Ok(());
    }
    let defaults = provider.model_extra_body(&request.model);
    let use_responses = deepseek_search
        || reqwest::Url::parse(&provider.base_url)
            .ok()
            .is_some_and(|endpoint| {
                kivio_agent_sdk::model::openai::chat_requires_responses(
                    request, &endpoint, defaults,
                )
            });
    if use_responses {
        let defaults =
            kivio_agent_sdk::model::responses::translate_chat_route_options(request, defaults)?;
        if let Some(info) = provider.model_overrides.get_mut(&request.model) {
            info.extra_body = Some(defaults);
        }
        set_adapted_protocol(provider, ProviderApiFormat::OpenAiResponses);
    }
    Ok(())
}

fn set_adapted_protocol(provider: &mut ModelProvider, protocol: ProviderApiFormat) {
    provider.api_format = protocol.as_str().into();
    // 请求协议已变，不能让同池内手动锁定 Chat 的 Key 接收转换后的请求。
    if provider.connections.iter().any(|c| !c.legacy_chat_routing) {
        provider.connections.retain(|c| c.legacy_chat_routing);
        provider.api_keys = provider
            .connections
            .iter()
            .map(|c| c.api_key.trim())
            .filter(|key| !key.is_empty())
            .map(str::to_owned)
            .collect();
    }
}

pub async fn generate_with_chat_provider(
    ctx: &ModelCallContext<'_>,
    provider: &ModelProvider,
    retry_attempts: usize,
    request: GenerateRequest,
) -> Result<GenerateOutput, ModelError> {
    call_chat_provider(ctx, provider, retry_attempts, request, None).await
}

pub async fn stream_with_chat_provider(
    ctx: &ModelCallContext<'_>,
    provider: &ModelProvider,
    retry_attempts: usize,
    request: GenerateRequest,
    sink: &mut (dyn StreamSink + Send),
) -> Result<GenerateOutput, ModelError> {
    call_chat_provider(ctx, provider, retry_attempts, request, Some(sink)).await
}

pub async fn generate_via_stream_collect(
    ctx: &ModelCallContext<'_>,
    provider: &ModelProvider,
    retry_attempts: usize,
    request: GenerateRequest,
) -> Result<GenerateOutput, ModelError> {
    let mut sink = |_: StreamPart| Ok(());
    stream_with_chat_provider(ctx, provider, retry_attempts, request, &mut sink).await
}

async fn call_chat_provider(
    ctx: &ModelCallContext<'_>,
    provider: &ModelProvider,
    retry_attempts: usize,
    mut request: GenerateRequest,
    sink: Option<&mut (dyn StreamSink + Send)>,
) -> Result<GenerateOutput, ModelError> {
    // 使用所选连接的有效模型配置、Key 与协议，通过同一个入口发送两种响应模式。
    let routed = provider.resolve_connection_for_model(&request.model);
    if !routed.enabled {
        return Err(ModelError::with_kind(
            "Provider or selected model connection is disabled or unavailable",
            ModelErrorKind::ProviderUnavailable,
        ));
    }
    video::validate_request(&routed, &request)?;
    let mut resolved = crate::provider_oauth::resolve_provider(&routed)
        .await
        .map_err(ModelError::new)?;
    adapt_request_protocol(&mut resolved, &mut request)?;
    let config = ProviderConfig::from_settings(&resolved);
    let record_debug = |mut args: debug::DebugCaptureArgs<'_>| {
        args.url = debug::sanitize_url(&args.url);
        (ctx.record_debug)(args);
    };
    let transport = ModelTransport {
        client: (ctx.client_for)(&resolved),
        last_connection: Mutex::new(None),
        runtime: ctx.runtime,
        retry_attempts,
        debug_enabled: ctx.debug_enabled,
        record_debug: &record_debug,
        record_usage: ctx.record_usage,
    };

    let openai;
    let anthropic;
    let responses;
    let gemini;
    let adapter: &(dyn LanguageModelProvider + Sync) = match config.api_format {
        ProviderApiFormat::OpenAiChat => {
            openai = OpenAiChatProvider::new(transport, config);
            &openai
        }
        ProviderApiFormat::AnthropicMessages => {
            anthropic = AnthropicMessagesProvider::new(transport, config);
            &anthropic
        }
        ProviderApiFormat::OpenAiResponses | ProviderApiFormat::XaiResponses => {
            responses = OpenAiResponsesProvider::new(transport, config);
            &responses
        }
        ProviderApiFormat::Gemini => {
            gemini = GeminiProvider::new(transport, config);
            &gemini
        }
    };
    match sink {
        Some(sink) => adapter.stream(request, sink).await,
        None => adapter.generate(request).await,
    }
    .map_err(error::normalize_client_restriction)
}

#[cfg(test)]
mod anonymous_http_tests {
    use super::*;
    use crate::host::{DefaultProviderRuntime, ProviderRuntime};
    use kivio_host_core::settings::{
        ModelInfo, ModelPricing, ModelProvider, ProviderConnection, ProviderCustomHeader,
        ProviderProxyMode,
    };
    use std::path::PathBuf;
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    struct CapturedDebug {
        provider_id: String,
        provider_name: String,
        api_format: String,
        body: serde_json::Value,
    }

    struct TestEnv {
        runtime: DefaultProviderRuntime,
        http: crate::network_proxy::SharedHttp,
        usage_dir: Option<PathBuf>,
        usage_ledger: crate::usage::UsageLedger,
        debug_enabled: bool,
        debug_records: Mutex<Vec<CapturedDebug>>,
        usage_connections: Mutex<Vec<Option<String>>>,
    }

    impl TestEnv {
        fn new() -> Self {
            Self {
                runtime: DefaultProviderRuntime::default(),
                http: crate::api::shared_http_client(),
                usage_dir: None,
                usage_ledger: crate::usage::UsageLedger::default(),
                debug_enabled: false,
                debug_records: Mutex::new(Vec::new()),
                usage_connections: Mutex::new(Vec::new()),
            }
        }

        fn with_debug_and_usage(usage_dir: PathBuf) -> Self {
            Self {
                usage_dir: Some(usage_dir),
                debug_enabled: true,
                ..Self::new()
            }
        }

        fn client_for(&self, provider: &ModelProvider) -> reqwest::Client {
            crate::api::client_for_provider(&self.http, provider)
        }

        fn record_debug(&self, args: debug::DebugCaptureArgs<'_>) {
            let mut records = self.debug_records.lock().unwrap();
            records.insert(
                0,
                CapturedDebug {
                    provider_id: args.provider.id.clone(),
                    provider_name: args.provider.name.clone(),
                    api_format: args.provider.api_format.clone(),
                    body: args.body,
                },
            );
        }

        fn record_usage(&self, input: UsageRecordInput<'_>) {
            self.usage_connections.lock().unwrap().push(
                input
                    .provider
                    .connections
                    .first()
                    .map(|connection| connection.id.clone()),
            );
            if let Some(dir) = &self.usage_dir {
                crate::usage::record_model_call(dir, &self.usage_ledger, input);
            }
        }

        fn debug_snapshot(&self) -> Vec<CapturedDebug> {
            self.debug_records
                .lock()
                .unwrap()
                .iter()
                .map(|r| CapturedDebug {
                    provider_id: r.provider_id.clone(),
                    provider_name: r.provider_name.clone(),
                    api_format: r.api_format.clone(),
                    body: r.body.clone(),
                })
                .collect()
        }
    }

    async fn generate_in_env(
        env: &TestEnv,
        provider: &ModelProvider,
        retry_attempts: usize,
        request: GenerateRequest,
    ) -> Result<GenerateOutput, ModelError> {
        let client_for = |p: &ModelProvider| env.client_for(p);
        let record_debug = |args: debug::DebugCaptureArgs<'_>| env.record_debug(args);
        let record_usage = |input: UsageRecordInput<'_>| env.record_usage(input);
        let ctx = ModelCallContext {
            runtime: &env.runtime,
            client_for: &client_for,
            debug_enabled: env.debug_enabled,
            record_debug: &record_debug,
            record_usage: &record_usage,
        };
        generate_with_chat_provider(&ctx, provider, retry_attempts, request).await
    }

    async fn stream_in_env(
        env: &TestEnv,
        provider: &ModelProvider,
        retry_attempts: usize,
        request: GenerateRequest,
        sink: &mut (dyn StreamSink + Send),
    ) -> Result<GenerateOutput, ModelError> {
        let client_for = |p: &ModelProvider| env.client_for(p);
        let record_debug = |args: debug::DebugCaptureArgs<'_>| env.record_debug(args);
        let record_usage = |input: UsageRecordInput<'_>| env.record_usage(input);
        let ctx = ModelCallContext {
            runtime: &env.runtime,
            client_for: &client_for,
            debug_enabled: env.debug_enabled,
            record_debug: &record_debug,
            record_usage: &record_usage,
        };
        stream_with_chat_provider(&ctx, provider, retry_attempts, request, sink).await
    }

    const FORMATS: [&str; 5] = [
        "openai_chat",
        "openai_responses",
        "xai_responses",
        "anthropic_messages",
        "gemini",
    ];

    async fn endpoint(
        responses: Vec<(&'static str, String)>,
        hold_open: bool,
    ) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let mut captured = Vec::new();
            for (status, response) in responses {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut buffer = [0u8; 4096];
                let header_end = loop {
                    let count = socket.read(&mut buffer).await.unwrap();
                    assert!(count > 0, "request ended before headers");
                    request.extend_from_slice(&buffer[..count]);
                    if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                        break end + 4;
                    }
                };
                let headers = String::from_utf8(request[..header_end].to_vec()).unwrap();
                let length = headers
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|value| value.trim().parse::<usize>().unwrap())
                    })
                    .unwrap_or(0);
                while request.len() < header_end + length {
                    let count = socket.read(&mut buffer).await.unwrap();
                    assert!(count > 0, "request ended before body");
                    request.extend_from_slice(&buffer[..count]);
                }
                let body: serde_json::Value =
                    serde_json::from_slice(&request[header_end..header_end + length]).unwrap();
                assert!(body.is_object());
                captured.push(String::from_utf8(request[..header_end + length].to_vec()).unwrap());
                let content_type = if response.starts_with("data:") {
                    "text/event-stream"
                } else {
                    "application/json"
                };
                let wire = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
                    response.len() + usize::from(hold_open)
                );
                socket.write_all(wire.as_bytes()).await.unwrap();
                if hold_open {
                    // Advertise one more byte but never send it: completion must
                    // release the body without waiting for transport EOF.
                    assert_eq!(socket.read(&mut buffer).await.unwrap(), 0);
                }
            }
            captured
        });
        (url, server)
    }

    fn provider(format: &str, url: String, keys: Vec<String>) -> ModelProvider {
        let mut provider = ModelProvider {
            id: "anonymous-http-regression".into(),
            name: "Local model endpoint".into(),
            api_keys: keys,
            api_key_legacy: None,
            base_url: url,
            available_models: vec!["local-model".into()],
            enabled_models: vec!["local-model".into()],
            enabled: true,
            api_format: format.into(),
            model_overrides: Default::default(),
            compress_request_body: false,
            request: Default::default(),
            active_key_index: 0,
            disabled_key_indices: Vec::new(),
            connections: Vec::new(),
            enabled_models_configured: false,
            model_info: Default::default(),
        };
        provider.request.custom_headers.push(ProviderCustomHeader {
            key: "X-Local-Routing".into(),
            value: "preserved".into(),
        });
        provider
    }

    #[test]
    fn provider_config_keeps_the_selected_connection_scope() {
        let mut provider = provider("openai_chat", "https://example.invalid/v1".into(), vec![]);
        provider.connections.push(
            serde_json::from_value(serde_json::json!({
                "id": "connection-secondary",
                "label": "Secondary",
                "apiKey": "key",
                "baseUrl": "https://example.invalid/v1",
                "availableModels": ["local-model"],
                "enabledModels": [],
                "enabled": true,
                "apiFormat": "openai_chat"
            }))
            .unwrap(),
        );

        let config = ProviderConfig::from_settings(&provider);
        assert_eq!(config.connection_id, Some("connection-secondary"));
    }

    #[tokio::test]
    async fn codex_oauth_generation_uses_its_account_and_requires_streaming() {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
        use serde_json::{json, Value};

        let reply = format!(
            "data: {}\n\ndata: {}\n\n",
            json!({"type":"response.output_text.delta","delta":"answer"}),
            json!({"type":"response.completed","response":{"status":"completed","output":[]}})
        );
        let (url, server) = endpoint(vec![("200 OK", reply)], false).await;
        let claims = json!({"https://api.openai.com/auth":{"chatgpt_account_id":"workspace"}});
        let key = format!("test.{}.sig", URL_SAFE_NO_PAD.encode(claims.to_string()));
        let mut provider = provider("openai_responses", url, vec![key.clone()]);
        provider.request.oauth = Some(serde_json::from_value(json!({"provider":"codex"})).unwrap());
        provider.request.cli_identity = "codex".into();
        let state = DefaultProviderRuntime::default();
        let adapter = OpenAiResponsesProvider::new(
            ModelTransport::for_test(&state, &provider),
            ProviderConfig::from_settings(&provider),
        );
        let result = adapter
            .generate(GenerateRequest {
                model: "local-model".into(),
                system: "Answer briefly.".into(),
                messages: vec![ModelMessage::text(ModelRole::User, "hello")],
                tools: vec![],
                options: GenerateOptions {
                    max_tokens: 64,
                    provider_options: json!({"store":true,"temperature":0.8,"previous_response_id":"stale"}),
                    ..Default::default()
                },
                metadata: RequestMetadata::default(),
            })
            .await
            .unwrap();
        assert_eq!(result.text, "answer");
        let requests = server.await.unwrap();
        let (headers, body) = requests[0].split_once("\r\n\r\n").unwrap();
        let headers = headers.to_ascii_lowercase();
        assert!(headers.contains("chatgpt-account-id: workspace"));
        assert!(headers.contains("originator: kivio"));
        assert!(headers.contains("accept: text/event-stream"));
        assert!(headers.contains(&format!(
            "authorization: bearer {}",
            key.to_ascii_lowercase()
        )));
        assert!(!headers.contains("\r\nversion:"));
        let body: Value = serde_json::from_str(body).unwrap();
        assert_eq!(body["stream"], true);
        assert_eq!(body["store"], false);
        assert_eq!(body["instructions"], "Answer briefly.");
        for field in ["max_output_tokens", "temperature", "previous_response_id"] {
            assert!(body.get(field).is_none());
        }
    }

    #[tokio::test]
    async fn chatgpt_plan_replays_local_tool_results_and_requires_completed_inference() {
        use serde_json::{json, Value};

        let call = json!({"type":"function_call","namespace":"kivio","id":"fc_1",
            "name":"read","call_id":"call_1","arguments":"{\"path\":\"a\"}","status":"completed"});
        let event = |event: Value| format!("data: {event}\n\n");
        let done = |output: Value| {
            event(
                json!({"type":"response.completed","response":{"status":"completed","output":output}}),
            )
        };
        let delta = event(json!({"type":"response.output_text.delta","delta":"partial"}));
        let responses = vec![
            (
                "200 OK",
                event(json!({"type":"response.output_item.done","item":call})) + &done(json!([])),
            ),
            (
                "200 OK",
                done(
                    json!([{"type":"message","content":[{"type":"output_text","text":"answer"}]}]),
                ),
            ),
            (
                "200 OK",
                delta.clone()
                    + &event(json!({"type":"response.failed","response":{"error":{
                "code":"subscription_sharing_usage_limit_exceeded","message":"app limit","param":"model"}}})),
            ),
            (
                "200 OK",
                event(
                    json!({"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"}}}),
                ),
            ),
            ("200 OK", delta),
            (
                "200 OK",
                event(json!({"type":"response.failed","response":{"error":{
                    "code":"server_is_overloaded","type":"service_unavailable_error","param":null,
                    "headers":{"retry-after":"358","retry-after-ms":"358000"},
                    "message":"Our servers are currently overloaded. Please try again later."}}})),
            ),
            (
                "403 Forbidden",
                json!({"detail":"region unavailable"}).to_string(),
            ),
        ];
        let (url, server) = endpoint(responses, false).await;
        let mut provider = provider("openai_responses", url, vec!["test-oauth".into()]);
        provider.request.oauth =
            Some(serde_json::from_value(json!({"provider":"chatgpt"})).unwrap());
        provider.request.cli_identity = "codex".into();
        let state = DefaultProviderRuntime::default();
        let adapter = OpenAiResponsesProvider::new(
            ModelTransport::for_test(&state, &provider),
            ProviderConfig::from_settings(&provider),
        );
        let mut request = GenerateRequest {
            model: "account-model".into(),
            system: "Read the requested file.".into(),
            messages: vec![ModelMessage::text(ModelRole::User, "read a")],
            tools: vec![ModelTool {
                name: "read".into(),
                description: "Read a file".into(),
                input_schema: json!({"type":"object"}),
            }],
            options: GenerateOptions {
                max_tokens: 64,
                builtin_web_search: true,
                provider_options: json!({"temperature":0.9,"previous_response_id":"stale","metadata":{},"prompt_cache_options":{"ttl":"30m"},"store":true}),
                ..Default::default()
            },
            metadata: RequestMetadata {
                conversation_id: Some("conv_plan".into()),
                ..Default::default()
            },
        };
        let out = adapter
            .stream(request.clone(), &mut |_: StreamPart| Ok(()))
            .await
            .unwrap();
        assert_eq!(out.tool_calls[0].function_name, "read");
        assert_eq!(out.tool_calls[0].arguments, json!({"path":"a"}));
        request.messages.push(out.replay_message());
        request.messages.push(ModelMessage {
            role: ModelRole::Tool,
            content: vec![MessagePart::ToolResult {
                tool_call_id: out.tool_calls[0].id.clone(),
                content: "file contents".into(),
                is_error: false,
                artifacts: vec![],
            }],
        });
        assert_eq!(
            adapter.generate(request.clone()).await.unwrap().text,
            "answer"
        );
        let limit = adapter.generate(request.clone()).await.unwrap_err();
        assert_eq!(
            limit.provider_code.as_deref(),
            Some("subscription_sharing_usage_limit_exceeded")
        );
        assert!(!limit.is_retryable_stream_error());
        for detail in ["app limit", "model", "https://chatgpt.com/settings/usage"] {
            assert!(limit.message.contains(detail));
        }
        assert!(adapter
            .generate(request.clone())
            .await
            .unwrap_err()
            .message
            .contains("max_output_tokens"));
        assert!(adapter
            .generate(request.clone())
            .await
            .unwrap_err()
            .is_retryable_stream_error());
        let overload = adapter.generate(request.clone()).await.unwrap_err();
        assert!(overload.is_retryable_stream_error(), "{overload}");
        assert_eq!(overload.kind, ModelErrorKind::ProviderUnavailable);
        assert_eq!(
            overload.provider_code.as_deref(),
            Some("server_is_overloaded")
        );
        assert_eq!(
            overload.retry_after,
            Some(std::time::Duration::from_secs(358))
        );
        let admission = adapter.generate(request).await.unwrap_err();
        assert_eq!(admission.status, Some(403));
        assert!(admission.message.contains("region unavailable"));

        let requests = server.await.unwrap();
        for wire in &requests {
            let (headers, json) = wire.split_once("\r\n\r\n").unwrap();
            let headers = headers.to_ascii_lowercase();
            assert!(headers.starts_with("post /v1/responses "));
            assert!(headers.contains("authorization: bearer test-oauth"));
            assert!(headers.contains("accept: text/event-stream"));
            for obsolete in [
                "chatgpt-account-id:",
                "originator:",
                "openai-beta:",
                "x-local-routing:",
                "x-session-id:",
            ] {
                assert!(!headers.contains(obsolete), "{headers}");
            }
            let body: Value = serde_json::from_str(json).unwrap();
            assert_eq!(body["stream"], true);
            assert_eq!(body["store"], false);
            for field in [
                "max_output_tokens",
                "prompt_cache_options",
                "previous_response_id",
                "temperature",
                "metadata",
            ] {
                assert!(body.get(field).is_none());
            }
            assert_eq!(body["tools"][0]["type"], "namespace");
            assert_eq!(body["tools"][0]["tools"][0]["name"], "read");
            assert_eq!(body["tools"][1]["type"], "web_search");
        }
        let next: Value =
            serde_json::from_str(requests[1].split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(next["input"][0]["role"], "user");
        assert_eq!(next["input"][1]["namespace"], "kivio");
        assert_eq!(next["input"][1]["call_id"], "call_1");
        assert_eq!(
            next["input"][2],
            json!({"type":"function_call_output","call_id":"call_1","output":"file contents"})
        );
    }

    async fn call(
        state: &TestEnv,
        provider: &ModelProvider,
        stream: bool,
    ) -> Result<GenerateOutput, ModelError> {
        call_with_retries(state, provider, stream, 1).await
    }

    async fn call_with_retries(
        state: &TestEnv,
        provider: &ModelProvider,
        stream: bool,
        retry_attempts: usize,
    ) -> Result<GenerateOutput, ModelError> {
        call_model_with_retries(state, provider, "local-model", stream, retry_attempts).await
    }

    async fn call_model_with_retries(
        state: &TestEnv,
        provider: &ModelProvider,
        model: &str,
        stream: bool,
        retry_attempts: usize,
    ) -> Result<GenerateOutput, ModelError> {
        let request = GenerateRequest {
            model: model.into(),
            system: String::new(),
            messages: vec![ModelMessage::text(ModelRole::User, "hello")],
            tools: Vec::new(),
            options: Default::default(),
            metadata: Default::default(),
        };
        struct DiscardSink;
        impl StreamSink for DiscardSink {
            fn emit(&mut self, _: StreamPart) -> Result<(), ModelError> {
                Ok(())
            }
        }
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            if stream {
                stream_in_env(state, provider, retry_attempts, request, &mut DiscardSink).await
            } else {
                generate_in_env(state, provider, retry_attempts, request).await
            }
        })
        .await
        .expect("local model request timed out")
    }

    fn success(format: &str, stream: bool) -> String {
        let json = match format {
            "openai_chat" => {
                r#"{"choices":[{"message":{"role":"assistant","content":"anonymous ok"},"finish_reason":"stop"}]}"#
            }
            "openai_responses" | "xai_responses" => {
                r#"{"status":"completed","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"anonymous ok"}]}]}"#
            }
            "anthropic_messages" => {
                r#"{"type":"message","role":"assistant","content":[{"type":"text","text":"anonymous ok"}],"stop_reason":"end_turn","usage":{"input_tokens":1,"output_tokens":1}}"#
            }
            "gemini" => {
                r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"anonymous ok"}]},"finishReason":"STOP"}]}"#
            }
            _ => unreachable!(),
        };
        if !stream {
            return json.into();
        }
        match format {
            "openai_chat" => "data: {\"choices\":[{\"delta\":{\"content\":\"anonymous ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".into(),
            "openai_responses" | "xai_responses" => format!(
                "data: {{\"type\":\"response.output_text.delta\",\"delta\":\"anonymous ok\"}}\n\ndata: {{\"type\":\"response.completed\",\"response\":{json}}}\n\n"
            ),
            "anthropic_messages" => concat!(
                "data: {\"type\":\"message_start\",\"message\":{\"role\":\"assistant\",\"content\":[],\"usage\":{\"input_tokens\":1,\"output_tokens\":0}}}\n\n",
                "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"anonymous ok\"}}\n\n",
                "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":1}}\n\n",
                "data: {\"type\":\"message_stop\"}\n\n"
            ).into(),
            "gemini" => format!("data: {json}\n\n"),
            _ => unreachable!(),
        }
    }

    fn finish_response(format: &str, finish: &str, stream: bool) -> String {
        use serde_json::json;
        let tool = finish == "tool_calls";
        let length = finish == "length";
        let body = match format {
            "openai_chat" => json!({"choices": [{
                "message": {"role":"assistant", "content":"answer"},
                "finish_reason": finish
            }]}),
            "openai_responses" | "xai_responses" => json!({
                "status": if length { "incomplete" } else { "completed" },
                "incomplete_details": if length { json!({"reason":"max_output_tokens"}) } else { serde_json::Value::Null },
                "output": if tool {
                    vec![json!({"type":"function_call","id":"fc_1","call_id":"call_1","name":"read","arguments":"{}"})]
                } else {
                    vec![json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"answer"}]})]
                }
            }),
            "anthropic_messages" => json!({
                "role":"assistant",
                "content":[{"type":"text","text":"answer"}],
                "stop_reason": if tool { "tool_use" } else if length { "max_tokens" } else { "end_turn" },
                "usage":{"input_tokens":1,"output_tokens":1}
            }),
            "gemini" => json!({
                "candidates":[{"content":{"role":"model","parts": if tool {
                    vec![json!({"functionCall":{"name":"read","args":{}}})]
                } else { vec![json!({"text":"answer"})] }},
                "finishReason": if length { "MAX_TOKENS" } else { "STOP" }}]
            }),
            _ => unreachable!(),
        };
        if !stream {
            return body.to_string();
        }
        let events = match format {
            "openai_chat" => {
                vec![json!({"choices":[{"delta":{"content":"answer"},"finish_reason":finish}]})]
            }
            "openai_responses" | "xai_responses" => {
                let mut events =
                    vec![json!({"type":"response.output_text.delta","delta":"answer"})];
                if tool {
                    events.push(json!({"type":"response.output_item.added","output_index":0,
                        "item":{"id":"fc_1","type":"function_call","call_id":"call_1","name":"read","arguments":"{}"}}));
                    events.push(json!({"type":"response.output_item.done","output_index":0,
                        "item":{"id":"fc_1","type":"function_call","call_id":"call_1","name":"read","arguments":"{}"}}));
                }
                events.push(json!({"type":if length { "response.incomplete" } else { "response.completed" },"response":body}));
                events
            }
            "anthropic_messages" => vec![
                json!({"type":"message_start","message":{"role":"assistant","content":[],"usage":{"input_tokens":1,"output_tokens":0}}}),
                json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"answer"}}),
                json!({"type":"message_delta","delta":{"stop_reason":body["stop_reason"]},"usage":{"output_tokens":1}}),
                json!({"type":"message_stop"}),
            ],
            "gemini" => vec![body],
            _ => unreachable!(),
        };
        events
            .into_iter()
            .map(|event| format!("data: {event}\n\n"))
            .collect()
    }

    #[tokio::test]
    async fn no_tools_and_finish_reason_survive_provider_wire() {
        for format in FORMATS {
            for stream in [false, true] {
                for finish in ["stop", "length", "tool_calls"] {
                    let (url, server) = endpoint(
                        vec![("200 OK", finish_response(format, finish, stream))],
                        false,
                    )
                    .await;
                    let state = TestEnv::new();
                    let provider = provider(format, url, Vec::new());
                    let request = GenerateRequest {
                        model: "local-model".into(),
                        system: String::new(),
                        messages: vec![ModelMessage::text(ModelRole::User, "hello")],
                        tools: vec![ModelTool {
                            name: "read".into(),
                            description: String::new(),
                            input_schema: serde_json::json!({"type":"object"}),
                        }],
                        options: GenerateOptions {
                            tool_choice: ToolChoice::None,
                            builtin_web_search: true,
                            provider_options: serde_json::json!({
                                "tools":[{"type":"web_search"}], "tool_choice":"auto",
                                "toolConfig":{"functionCallingConfig":{"mode":"AUTO"}}
                            }),
                            ..Default::default()
                        },
                        metadata: Default::default(),
                    };
                    let output = if stream {
                        let mut sink = |_: StreamPart| Ok(());
                        stream_in_env(&state, &provider, 1, request, &mut sink)
                            .await
                            .unwrap()
                    } else {
                        generate_in_env(&state, &provider, 1, request)
                            .await
                            .unwrap()
                    };
                    assert_eq!(
                        output.finish_reason.as_ref().unwrap().legacy_name(),
                        finish,
                        "{format} stream={stream}"
                    );
                    let captured = server.await.unwrap();
                    let (_, body) = captured[0].split_once("\r\n\r\n").unwrap();
                    let body: serde_json::Value = serde_json::from_str(body).unwrap();
                    assert!(
                        body.get("tools").is_none(),
                        "{format} stream={stream}: {body}"
                    );
                    match format {
                        "gemini" => assert!(
                            body.get("toolConfig").is_none(),
                            "{format} stream={stream}: {body}"
                        ),
                        _ => assert!(
                            body.get("tool_choice").is_none(),
                            "{format} stream={stream}: {body}"
                        ),
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn developer_delivery_survives_replay_and_provider_wire() {
        let delivery = "<async-result>worker output &lt;unsafe&gt;</async-result>";
        let history = vec![
            serde_json::json!({"role":"system", "content":"application policy"}),
            serde_json::json!({"role":"user", "content":"start"}),
            serde_json::json!({"role":"assistant", "content":"working"}),
            serde_json::json!({"role":"developer", "content":delivery}),
        ];
        let request = generate_request_from_openai_messages(
            "local-model",
            history,
            Vec::new(),
            GenerateOptions::default(),
            "delivery",
            GenerateRequestContext::default(),
        );
        assert_eq!(request.messages[2].role, ModelRole::Developer);
        let stored = serde_json::to_vec(&request.messages).unwrap();
        let replayed: Vec<ModelMessage> = serde_json::from_slice(&stored).unwrap();
        assert_eq!(replayed[2].role, ModelRole::Developer);
        assert_eq!(
            openai_messages_from_model_messages(&replayed)[2]["role"],
            "developer"
        );

        for format in FORMATS {
            let (url, server) = endpoint(vec![("200 OK", success(format, false))], false).await;
            let state = TestEnv::new();
            let provider = provider(format, url, Vec::new());
            generate_in_env(&state, &provider, 1, request.clone())
                .await
                .unwrap();
            let captured = server.await.unwrap();
            let (_, body) = captured[0].split_once("\r\n\r\n").unwrap();
            let body: serde_json::Value = serde_json::from_str(body).unwrap();
            match format {
                "openai_chat" => {
                    assert_eq!(body["messages"][3]["role"], "developer");
                    assert_eq!(body["messages"][3]["content"], delivery);
                }
                "openai_responses" | "xai_responses" => {
                    let item = body["input"].as_array().unwrap().last().unwrap();
                    assert_eq!(item["role"], "developer");
                    assert_eq!(item["content"][0]["text"], delivery);
                }
                "anthropic_messages" => {
                    assert_eq!(body["messages"][2]["role"], "user");
                    assert_eq!(body["messages"][2]["content"][0]["text"], delivery);
                }
                "gemini" => {
                    assert_eq!(body["contents"][2]["role"], "user");
                    assert_eq!(body["contents"][2]["parts"][0]["text"], delivery);
                }
                _ => unreachable!(),
            }
        }
    }

    fn header<'a>(headers: &'a str, name: &str) -> Option<&'a str> {
        headers.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name).then(|| value.trim())
        })
    }

    fn assert_anonymous(headers: &str) {
        for name in ["authorization", "x-api-key", "x-goog-api-key"] {
            assert_eq!(header(headers, name), None, "{headers}");
        }
        assert_eq!(header(headers, "x-local-routing"), Some("preserved"));
    }

    #[tokio::test]
    async fn anthropic_server_pause_continues_native_history_and_accumulates_usage() {
        let before = serde_json::json!([
            {"type":"thinking", "thinking":"plan", "signature":"opaque-signature"},
            {"type":"server_tool_use", "id":"srvtoolu_search", "name":"web_search", "input":{"query":"fixture"}},
            {"type":"web_search_tool_result", "tool_use_id":"srvtoolu_search", "content":[]},
            {"type":"text", "text":"Before "}
        ]);
        let after = serde_json::json!([{"type":"text", "text":"After"}]);
        for streaming in [false, true] {
            let response = |blocks: &serde_json::Value, reason: &str, input: u64, output: u64| {
                if !streaming {
                    return serde_json::json!({"content":blocks, "stop_reason":reason, "usage":{"input_tokens":input, "output_tokens":output}}).to_string();
                }
                let mut events = vec![
                    serde_json::json!({"type":"message_start", "message":{"usage":{"input_tokens":input, "output_tokens":0}}}),
                ];
                for (index, block) in blocks.as_array().unwrap().iter().enumerate() {
                    let mut start = block.clone();
                    if block["type"] == "text" {
                        start["text"] = serde_json::json!("");
                    }
                    events.push(serde_json::json!({"type":"content_block_start", "index":index, "content_block":start}));
                    if block["type"] == "text" {
                        events.push(serde_json::json!({"type":"content_block_delta", "index":index, "delta":{"type":"text_delta", "text":block["text"]}}));
                    }
                    events.push(serde_json::json!({"type":"content_block_stop", "index":index}));
                }
                events.push(serde_json::json!({"type":"message_delta", "delta":{"stop_reason":reason}, "usage":{"output_tokens":output}}));
                events
                    .iter()
                    .map(|event| format!("data: {event}\n\n"))
                    .collect::<String>()
            };
            let (url, server) = endpoint(
                vec![
                    ("200 OK", response(&before, "pause_turn", 3, 1)),
                    ("200 OK", response(&after, "end_turn", 5, 2)),
                ],
                false,
            )
            .await;
            let provider = provider("anthropic_messages", url, Vec::new());
            let state = TestEnv::new();
            #[derive(Default)]
            struct RecordingSink(Vec<StreamPart>);
            impl StreamSink for RecordingSink {
                fn emit(&mut self, part: StreamPart) -> Result<(), ModelError> {
                    self.0.push(part);
                    Ok(())
                }
            }
            let mut sink = RecordingSink::default();
            let output = if streaming {
                let request = GenerateRequest {
                    model: "local-model".into(),
                    system: String::new(),
                    messages: vec![ModelMessage::text(ModelRole::User, "hello")],
                    tools: Vec::new(),
                    options: Default::default(),
                    metadata: Default::default(),
                };
                tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    stream_in_env(&state, &provider, 1, request, &mut sink),
                )
                .await
                .expect("local continuation timed out")
                .unwrap()
            } else {
                call(&state, &provider, false).await.unwrap()
            };
            if streaming {
                let finishes: Vec<_> = sink
                    .0
                    .iter()
                    .filter_map(|part| match part {
                        StreamPart::Finish { reason, full } => {
                            Some((reason.legacy_name(), full.as_str()))
                        }
                        _ => None,
                    })
                    .collect();
                assert_eq!(finishes, vec![("stop", "Before After")]);
                let usage: Vec<_> = sink
                    .0
                    .iter()
                    .filter_map(|part| match part {
                        StreamPart::ContextUsage {
                            input_tokens,
                            output_tokens,
                        } => Some((*input_tokens, *output_tokens)),
                        _ => None,
                    })
                    .collect();
                assert!(usage.contains(&(3, 1)));
                assert_eq!(usage.last(), Some(&(5, 2)));
                assert!(
                    !usage.contains(&(8, 3)),
                    "billing must not become live context usage"
                );
            }
            assert_eq!(output.text, "Before After");
            assert_eq!(
                output.finish_reason.as_ref().map(FinishReason::legacy_name),
                Some("stop")
            );
            assert_eq!(output.usage.as_ref().unwrap().input_tokens, Some(5));
            assert_eq!(output.usage.as_ref().unwrap().output_tokens, Some(2));
            assert_eq!(output.billing_usage.as_ref().unwrap().input_tokens, Some(8));
            assert_eq!(
                output.billing_usage.as_ref().unwrap().output_tokens,
                Some(3)
            );
            let requests = server.await.unwrap();
            assert_eq!(requests.len(), 2);
            let second: serde_json::Value =
                serde_json::from_str(requests[1].split_once("\r\n\r\n").unwrap().1).unwrap();
            assert_eq!(second["messages"][1]["content"], before);
            assert_eq!(output.canonical_message.as_ref().unwrap().content.len(), 5);
        }
    }

    #[tokio::test]
    async fn anthropic_stream_signatures_reach_the_next_tool_round_after_reload() {
        let expected = serde_json::json!([
            {"type":"thinking", "thinking":" plan ", "signature":"sig-part-one"},
            {"type":"redacted_thinking", "data":"opaque-redacted"},
            {"type":"thinking", "thinking":"", "signature":"sig-empty"},
            {"type":"text", "text":"Checking", "citations":[{"type":"web_search_result_location", "url":"https://example.test/source", "title":"Source", "encrypted_index":"opaque-citation"}]},
            {"type":"tool_use", "id":"toolu_1", "name":"read", "input":{"path":"a"}}
        ]);
        let mut events = Vec::new();
        for (index, block) in expected.as_array().unwrap().iter().enumerate() {
            let mut start = block.clone();
            match block["type"].as_str().unwrap() {
                "thinking" => {
                    start["thinking"] = serde_json::json!("");
                    start["signature"] = serde_json::json!("");
                }
                "text" => {
                    start["text"] = serde_json::json!("");
                    start["citations"] = serde_json::json!([]);
                }
                "tool_use" => start["input"] = serde_json::json!({}),
                _ => {}
            }
            events.push(serde_json::json!({"type":"content_block_start", "index":index, "content_block":start}));
            let deltas = match block["type"].as_str().unwrap() {
                "thinking" => vec![
                    serde_json::json!({"type":"thinking_delta", "thinking":block["thinking"]}),
                    serde_json::json!({"type":"signature_delta", "signature":"sig-"}),
                    serde_json::json!({"type":"signature_delta", "signature":block["signature"].as_str().unwrap().strip_prefix("sig-").unwrap()}),
                ],
                "text" => vec![
                    serde_json::json!({"type":"text_delta", "text":block["text"]}),
                    serde_json::json!({"type":"citations_delta", "citation":block["citations"][0]}),
                ],
                "tool_use" => vec![
                    serde_json::json!({"type":"input_json_delta", "partial_json":block["input"].to_string()}),
                ],
                _ => Vec::new(),
            };
            for delta in deltas {
                events.push(
                    serde_json::json!({"type":"content_block_delta", "index":index, "delta":delta}),
                );
            }
            events.push(serde_json::json!({"type":"content_block_stop", "index":index}));
        }
        events
            .push(serde_json::json!({"type":"message_delta", "delta":{"stop_reason":"tool_use"}}));
        let body = events
            .iter()
            .map(|event| format!("data: {event}\n\n"))
            .collect::<String>();
        let (url, server) = endpoint(
            vec![
                ("200 OK", body),
                ("200 OK", success("anthropic_messages", false)),
                ("200 OK", success("anthropic_messages", false)),
                ("200 OK", success("anthropic_messages", false)),
            ],
            false,
        )
        .await;
        let provider = provider("anthropic_messages", url, Vec::new());
        let state = TestEnv::new();
        let output = call(&state, &provider, true).await.unwrap();
        let mut messages = vec![
            output.replay_message(),
            ModelMessage {
                role: ModelRole::Tool,
                content: vec![MessagePart::ToolResult {
                    tool_call_id: "toolu_1".into(),
                    content: "found".into(),
                    is_error: false,
                    artifacts: Vec::new(),
                }],
            },
        ];
        messages = serde_json::from_slice(&serde_json::to_vec(&messages).unwrap()).unwrap();
        generate_in_env(
            &state,
            &provider,
            1,
            GenerateRequest {
                model: "local-model".into(),
                system: String::new(),
                messages: messages.clone(),
                tools: Vec::new(),
                options: Default::default(),
                metadata: Default::default(),
            },
        )
        .await
        .unwrap();
        for (model, provider_id) in [
            ("changed-model", provider.id.as_str()),
            ("local-model", "changed-provider"),
        ] {
            let mut changed_provider = provider.clone();
            changed_provider.id = provider_id.to_string();
            generate_in_env(
                &state,
                &changed_provider,
                1,
                GenerateRequest {
                    model: model.to_string(),
                    system: String::new(),
                    messages: messages.clone(),
                    tools: Vec::new(),
                    options: Default::default(),
                    metadata: Default::default(),
                },
            )
            .await
            .unwrap();
        }
        let captured = server.await.unwrap();
        let (_, body) = captured[1].split_once("\r\n\r\n").unwrap();
        let request: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(request["messages"][0]["content"], expected);
        assert_eq!(
            request["messages"][1]["content"][0]["tool_use_id"],
            "toolu_1"
        );
        for captured in &captured[2..] {
            let (_, body) = captured.split_once("\r\n\r\n").unwrap();
            let request: serde_json::Value = serde_json::from_str(body).unwrap();
            assert!(request["messages"][0]["content"]
                .as_array()
                .unwrap()
                .iter()
                .all(|block| !matches!(
                    block["type"].as_str(),
                    Some("thinking" | "redacted_thinking")
                )));
        }
    }

    #[tokio::test]
    async fn interrupted_anthropic_thinking_is_not_a_replayable_completed_output() {
        let partial = concat!(
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"unfinished\"}}\n\n"
        );
        let (url, server) = endpoint(
            vec![
                ("200 OK", partial.into()),
                ("200 OK", success("anthropic_messages", true)),
            ],
            false,
        )
        .await;
        let provider = provider("anthropic_messages", url, Vec::new());
        let state = TestEnv::new();
        let error = call(&state, &provider, true).await.unwrap_err();
        assert!(error.is_retryable_stream_error());
        let fresh = call(&state, &provider, true).await.unwrap();
        assert_eq!(fresh.text, "anonymous ok");
        assert!(fresh.reasoning.is_none());
        assert!(!serde_json::to_string(&fresh.replay_message())
            .unwrap()
            .contains("unfinished"));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn model_streams_complete_multiline_events_without_transport_eof() {
        for format in FORMATS {
            let wire = if format == "openai_chat" {
                success(format, true).replace("data: [DONE]", "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":7,\"completion_tokens\":2,\"total_tokens\":9}}\n\ndata: [DONE]")
            } else {
                success(format, true)
            };
            let body = wire
                .lines()
                .map(|line| {
                    if let Some((prefix, suffix)) = line.split_once(',') {
                        format!("{prefix},\r\ndata: {suffix}\r\n")
                    } else {
                        format!("{line}\r\n")
                    }
                })
                .collect::<String>();
            let (url, server) = endpoint(vec![("200 OK", body)], true).await;
            let provider = provider(format, url, Vec::new());
            let state = TestEnv::new();
            let output = call(&state, &provider, true).await.unwrap();
            assert_eq!(output.text, "anonymous ok", "{format}");
            if format == "openai_chat" {
                assert_eq!(
                    output.usage.as_ref().and_then(|usage| usage.input_tokens),
                    Some(7)
                );
            }
            tokio::time::timeout(std::time::Duration::from_secs(5), server)
                .await
                .expect("terminal model response must close the pending body")
                .unwrap();
        }
    }

    #[test]
    fn migrated_official_chat_keeps_request_adaptation_but_manual_chat_stays_fixed() {
        use kivio_host_core::settings::{sanitize_settings, Settings};
        use serde_json::json;
        for (base, model, search, expected) in [
            (
                "https://api.openai.com/v1",
                "gpt-6.2-sol",
                false,
                ProviderApiFormat::OpenAiResponses,
            ),
            (
                "https://api.deepseek.com/v1",
                "deepseek-v4-pro",
                true,
                ProviderApiFormat::OpenAiResponses,
            ),
            (
                "https://api.deepseek.com/anthropic",
                "deepseek-v4-pro",
                true,
                ProviderApiFormat::AnthropicMessages,
            ),
            (
                "https://gateway.example/v1",
                "deepseek-v4-pro",
                true,
                ProviderApiFormat::OpenAiChat,
            ),
        ] {
            let mut original = provider(
                "openai_chat",
                base.into(),
                vec!["legacy".into(), "backup".into()],
            );
            original.enabled_models = vec![model.into()];
            let mut settings = Settings::default();
            settings.providers = vec![original];
            let persisted = serde_json::to_value(sanitize_settings(settings)).unwrap();
            let settings = sanitize_settings(serde_json::from_value(persisted).unwrap());
            let mut p = settings.providers.into_iter().next().unwrap();
            p.connections
                .push(connection("manual", "manual", "openai_chat", &[model]));
            let legacy_id = p.connections[0].id.clone();
            for (id, format) in [
                (legacy_id.as_str(), expected),
                ("manual", ProviderApiFormat::OpenAiChat),
            ] {
                let mut routed = p
                    .resolve_connection_for_model_id(model, Some(id))
                    .resolve_connection_for_model(model);
                let mut request = function_tool_request(model, search);
                adapt_request_protocol(&mut routed, &mut request).unwrap();
                assert_eq!(routed.api_format_kind(), format, "{base} / {id}");
                assert_eq!(routed.connections[0].id, id);
                if format != ProviderApiFormat::OpenAiChat {
                    assert_eq!(routed.api_keys, ["legacy", "backup"]);
                    assert_eq!(routed.connections.len(), 2);
                }
                if format == ProviderApiFormat::OpenAiResponses {
                    assert_eq!(
                        request.options.provider_options["tool_choice"],
                        json!({"type":"function", "name":"lookup"})
                    );
                }
            }
        }
    }

    fn function_tool_request(model: &str, search: bool) -> GenerateRequest {
        use serde_json::json;
        GenerateRequest {
            model: model.into(),
            system: String::new(),
            messages: vec![ModelMessage::text(ModelRole::User, "Look this up.")],
            tools: vec![ModelTool {
                name: "lookup".into(),
                description: "Look up a value".into(),
                input_schema: json!({"type":"object"}),
            }],
            options: GenerateOptions {
                builtin_web_search: search,
                provider_options: json!({"tool_choice":{"type":"function","function":{"name":"lookup"}}}),
                ..Default::default()
            },
            metadata: Default::default(),
        }
    }

    #[test]
    fn official_chat_routes_function_tools_and_their_options_to_responses() {
        use serde_json::json;
        for (base, model, search, routed) in [
            ("https://api.openai.com/v1", "gpt-6.2-sol", false, true),
            ("https://api.deepseek.com/v1", "deepseek-v4-pro", true, true),
            ("https://gateway.example/v1", "gpt-6.2-sol", false, false),
        ] {
            let mut provider = provider("openai_chat", base.into(), Vec::new());
            let mut request = function_tool_request(model, search);
            adapt_request_protocol(&mut provider, &mut request).unwrap();
            let config = ProviderConfig::from_settings(&provider);
            if routed {
                assert_eq!(config.api_format, ProviderApiFormat::OpenAiResponses);
                assert_eq!(
                    request.options.provider_options["tool_choice"],
                    json!({"type":"function","name":"lookup"})
                );
            } else {
                assert_eq!(config.api_format, ProviderApiFormat::OpenAiChat);
                assert_eq!(
                    request.options.provider_options["tool_choice"]["function"]["name"],
                    "lookup"
                );
            }
        }
    }

    #[tokio::test]
    async fn model_body_defaults_reach_each_endpoint_without_changing_delivery() {
        use serde_json::{json, Value};
        let state = TestEnv::new();
        for format in FORMATS {
            for stream in [false, true] {
                let (url, server) =
                    endpoint(vec![("200 OK", success(format, stream))], false).await;
                let mut provider = provider(format, url, Vec::new());
                provider.model_overrides.insert("local-model".into(), kivio_host_core::settings::ModelInfo {
                    extra_body: Some(json!({"vendor_option": {"mode":"custom"}, "model":"wrong-route", "stream": !stream, "stream_options": {"include_usage":true}})),
                    ..Default::default()
                });
                let output = call(&state, &provider, stream).await.unwrap();
                assert_eq!(output.text, "anonymous ok");
                let captured = server.await.unwrap();
                let (headers, payload) = captured[0].split_once("\r\n\r\n").unwrap();
                let body: Value = serde_json::from_str(payload).unwrap();
                assert_eq!(body["vendor_option"], json!({"mode":"custom"}), "{format}");
                if !stream || matches!(format, "gemini" | "anthropic_messages" | "xai_responses") {
                    assert!(body.get("stream_options").is_none(), "{format}");
                }
                if format == "gemini" {
                    assert!(body.get("model").is_none());
                    assert!(body.get("stream").is_none());
                    assert_eq!(
                        headers
                            .lines()
                            .next()
                            .unwrap()
                            .contains(":streamGenerateContent"),
                        stream
                    );
                } else {
                    assert_eq!(body["model"], "local-model");
                    assert_eq!(
                        body["stream"].as_bool().unwrap_or(false),
                        stream,
                        "{format}"
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn anonymous_model_protocols_reach_endpoint_and_return_response() {
        for format in FORMATS {
            for keys in [Vec::new(), vec!["".into(), " \t ".into()]] {
                for stream in [false, true] {
                    let (url, server) =
                        endpoint(vec![("200 OK", success(format, stream))], false).await;
                    let mut provider = provider(format, url, keys.clone());
                    provider.request.proxy_mode = ProviderProxyMode::Direct;
                    let state = TestEnv::new();
                    let output = call(&state, &provider, stream).await.unwrap();
                    assert_eq!(output.text, "anonymous ok", "{format}, stream={stream}");
                    let captured = server.await.unwrap();
                    assert_eq!(captured.len(), 1);
                    assert_anonymous(&captured[0]);
                }
            }
        }
    }

    #[tokio::test]
    async fn provider_proxy_mode_selects_the_route_for_each_model_protocol() {
        for format in FORMATS {
            let (proxy_url, proxy) = endpoint(vec![("200 OK", success(format, true))], false).await;
            let (origin, direct) = endpoint(vec![("200 OK", success(format, true))], false).await;
            let mut state = TestEnv::new();
            state.http = reqwest::Client::builder()
                .no_proxy()
                .proxy(reqwest::Proxy::all(proxy_url.trim_end_matches("/v1")).unwrap())
                .build()
                .unwrap()
                .into();
            let mut provider = provider(format, "http://provider.test/v1".into(), Vec::new());
            let output = call(&state, &provider, true).await.unwrap();
            assert_eq!(output.text, "anonymous ok", "{format}");
            assert!(
                proxy.await.unwrap()[0].starts_with("POST http://provider.test/"),
                "{format}"
            );

            provider.base_url = origin;
            provider.request.proxy_mode = ProviderProxyMode::Direct;
            let output = call(&state, &provider, true).await.unwrap();
            assert_eq!(output.text, "anonymous ok", "{format}");
            assert!(
                direct.await.unwrap()[0].starts_with("POST /v1/"),
                "{format}"
            );
        }
    }

    #[tokio::test]
    async fn provider_terminal_outcomes_preserve_codes_without_masking_failures() {
        let cases = [
            (
                "anthropic_messages",
                r#"{"type":"message_delta","delta":{"stop_reason":"New_Status"}}"#,
                FinishKind::Stop,
                "New_Status",
                None,
                "stop",
            ),
            (
                "gemini",
                r#"{"candidates":[{"finishReason":"MAX_TOKENS","content":{"parts":[{"functionCall":{"name":"read","args":{}}}]}}]}"#,
                FinishKind::Length,
                "MAX_TOKENS",
                None,
                "length",
            ),
        ];
        for (format, event, kind, raw, detail, legacy) in cases {
            let (url, server) =
                endpoint(vec![("200 OK", format!("data: {event}\n\n"))], false).await;
            let provider = provider(format, url, Vec::new());
            let state = TestEnv::new();
            let output = call(&state, &provider, true).await.unwrap();
            let finish = output.finish_reason.as_ref().unwrap();
            assert_eq!(
                (finish.kind, finish.raw.as_str(), finish.detail.as_deref()),
                (kind, raw, detail),
                "{format}"
            );
            assert_eq!(finish.legacy_name(), legacy, "{format}");
            server.await.unwrap();
        }
        for (format, event) in [
            (
                "openai_chat",
                r#"{"choices":[{"delta":{"content":"answer"},"finish_reason":"New_Status"}]}"#,
            ),
            (
                "openai_responses",
                r#"{"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":"New_Status"}}}"#,
            ),
            (
                "gemini",
                r#"{"candidates":[{"finishReason":"New_Status","content":{"parts":[{"text":"answer"}]}}]}"#,
            ),
        ] {
            let (url, server) =
                endpoint(vec![("200 OK", format!("data: {event}\n\n"))], false).await;
            let provider = provider(format, url, Vec::new());
            let state = TestEnv::new();
            let error = call(&state, &provider, true).await.unwrap_err();
            assert_eq!(error.kind, ModelErrorKind::Other);
            assert_eq!(error.provider_code.as_deref(), Some("New_Status"));
            assert!(!error.is_retryable_stream_error());
            assert_eq!(
                server.await.unwrap().len(),
                1,
                "terminal error must not retry"
            );
        }
    }

    #[tokio::test]
    async fn anonymous_model_protocols_propagate_server_auth_failure() {
        for format in FORMATS {
            for (status, code) in [("401 Unauthorized", 401), ("403 Forbidden", 403)] {
                for stream in [false, true] {
                    let (url, server) = endpoint(
                        vec![(
                            status,
                            r#"{"error":{"message":"server requires authentication","code":"auth_required"}}"#.into(),
                        )],
                        false,
                    )
                    .await;
                    let provider = provider(format, url, Vec::new());
                    let state = TestEnv::new();
                    let error = call(&state, &provider, stream).await.unwrap_err();
                    assert_eq!(error.status, Some(code));
                    assert_eq!(error.kind, ModelErrorKind::Auth);
                    assert_eq!(error.provider_code.as_deref(), Some("auth_required"));
                    assert!(!error.is_retryable_stream_error());
                    assert!(error.message.contains("server requires authentication"));
                    let captured = server.await.unwrap();
                    assert_eq!(captured.len(), 1, "auth failure must not retry");
                    assert_anonymous(&captured[0]);
                }
            }
        }
    }

    #[tokio::test]
    async fn responses_retry_records_the_body_that_succeeded_and_limits_learning_to_one_model() {
        use serde_json::{json, Value};
        let temp = tempfile::tempdir().unwrap();
        let state = TestEnv::with_debug_and_usage(temp.path().join("usage"));
        let (url, server) = endpoint(
            vec![
                (
                    "400 Bad Request",
                    json!({"error":{"message":"unsupported reasoning item"}}).to_string(),
                ),
                ("200 OK", success("openai_responses", false)),
            ],
            false,
        )
        .await;
        let provider = provider("openai_responses", url.clone(), Vec::new());
        let request = GenerateRequest {
            model: "local-model".into(),
            system: String::new(),
            messages: vec![
                ModelMessage {
                    role: ModelRole::Assistant,
                    content: vec![MessagePart::ReasoningItem {
                        model: "local-model".into(),
                        source: None,
                        item: json!({"type":"reasoning","id":"rs_old","encrypted_content":"old","summary":[]}),
                    }],
                },
                ModelMessage::text(ModelRole::User, "Continue"),
            ],
            tools: vec![],
            options: Default::default(),
            metadata: Default::default(),
        };
        let output = generate_in_env(&state, &provider, 1, request)
            .await
            .unwrap();
        assert_eq!(output.text, "anonymous ok");
        let bodies: Vec<Value> = server
            .await
            .unwrap()
            .iter()
            .map(|wire| serde_json::from_str(wire.split_once("\r\n\r\n").unwrap().1).unwrap())
            .collect();
        assert_eq!(bodies.len(), 2);
        assert_eq!(bodies[0]["input"][0]["type"], "reasoning");
        assert_eq!(bodies[1]["input"].as_array().unwrap().len(), 1);
        assert_eq!(state.debug_snapshot()[0].body, bodies[1]);
        assert!(state
            .runtime
            .reasoning_replay_unsupported(&url, "local-model"));
        assert!(!state
            .runtime
            .reasoning_replay_unsupported(&url, "other-model"));
    }

    #[tokio::test]
    async fn model_protocols_use_selected_client_and_record_provider_metadata() {
        let temp = tempfile::tempdir().unwrap();
        let mut state = TestEnv::with_debug_and_usage(temp.path().join("usage"));
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            "x-client-route",
            reqwest::header::HeaderValue::from_static("shared"),
        );
        state.http = crate::network_proxy::SharedHttp::fixed(
            reqwest::Client::builder()
                .no_proxy()
                .default_headers(headers)
                .build()
                .unwrap(),
        );

        for format in FORMATS {
            let (url, server) = endpoint(vec![("200 OK", success(format, false))], false).await;
            let provider = provider(format, url, Vec::new());
            let output = call(&state, &provider, false).await.unwrap();
            assert_eq!(output.text, "anonymous ok");
            let captured = server.await.unwrap();
            assert_eq!(header(&captured[0], "x-client-route"), Some("shared"));
            assert_eq!(header(&captured[0], "x-local-routing"), Some("preserved"));

            let records = state.debug_snapshot();
            let record = records.first().unwrap();
            assert_eq!(record.provider_id, provider.id);
            assert_eq!(record.provider_name, provider.name);
            assert_eq!(record.api_format, format);
        }
        let usage = crate::usage::today_usage(state.usage_dir.as_deref().unwrap()).unwrap();
        assert_eq!(usage.summary.total_requests as usize, FORMATS.len());
    }

    fn connection(id: &str, key: &str, format: &str, models: &[&str]) -> ProviderConnection {
        ProviderConnection {
            id: id.into(),
            api_key: key.into(),
            api_format: format.into(),
            available_models: models.iter().map(|model| (*model).into()).collect(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn model_routes_preserve_explicit_source_and_switch_auto_protocol_per_model() {
        let gemini = "gemini-2.5-flash";
        let deepseek = "deepseek-chat";
        let flash = "deepseek-v4.1-flash-1214";
        let (base, server) = endpoint(
            vec![
                ("200 OK", success("gemini", false)),
                ("200 OK", success("gemini", true)),
                ("200 OK", success("openai_responses", true)),
                ("200 OK", success("openai_responses", false)),
                ("200 OK", success("openai_chat", false)),
            ],
            false,
        )
        .await;
        let base = base.strip_suffix("/v1").unwrap();
        let mut provider = provider("openai_chat", format!("{base}/proxy/"), vec![]);
        provider.connections = vec![
            connection("auto", "automatic-key", "auto", &[gemini, deepseek, flash]),
            connection("manual", "manual-key", "openai_chat", &[gemini]),
        ];
        provider.connections[0].model_info.insert(
            gemini.into(),
            kivio_host_core::settings::ModelInfo::from_catalog(gemini, Some(vec!["gemini".into()])),
        );
        let manual = provider.resolve_connection_for_model_id(gemini, Some("manual"));
        let env = TestEnv::new();
        for (provider, model, stream) in [
            (&provider, gemini, false),
            (&provider, gemini, true),
            (&provider, deepseek, true),
            (&provider, flash, false),
            (&manual, gemini, false),
        ] {
            assert_eq!(
                call_model_with_retries(&env, provider, model, stream, 1)
                    .await
                    .unwrap()
                    .text,
                "anonymous ok"
            );
        }
        let captured = server.await.unwrap();
        for (wire, path) in captured.iter().zip([
            "/proxy/v1beta/models/gemini-2.5-flash:generateContent",
            "/proxy/v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse",
            "/proxy/responses",
            "/proxy/responses",
            "/proxy/chat/completions",
        ]) {
            assert!(wire.starts_with(&format!("POST {path} HTTP/")));
        }
        assert_eq!(
            header(&captured[0], "x-goog-api-key"),
            Some("automatic-key")
        );
        assert_eq!(
            header(&captured[1], "x-goog-api-key"),
            Some("automatic-key")
        );
        assert_eq!(
            header(&captured[2], "authorization"),
            Some("Bearer automatic-key")
        );
        assert_eq!(
            header(&captured[4], "authorization"),
            Some("Bearer manual-key")
        );
        for (wire, expected) in [(&captured[2], deepseek), (&captured[3], flash)] {
            let (_, body) = wire.split_once("\r\n\r\n").unwrap();
            let payload: serde_json::Value = serde_json::from_str(body).unwrap();
            assert_eq!(payload["model"], expected);
            assert!(payload.get("input").is_some());
            assert!(payload.get("messages").is_none());
        }
        let (_, body) = captured[4].split_once("\r\n\r\n").unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(body).unwrap()["model"],
            gemini
        );
    }

    #[tokio::test]
    async fn stale_explicit_connection_returns_before_transport() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let mut provider = provider("openai_chat", url, vec![]);
        provider.connections.push(connection(
            "other",
            "other-key",
            "openai_chat",
            &["local-model"],
        ));
        let provider = provider.resolve_connection_for_model_id("local-model", Some("removed"));
        let error = call(&TestEnv::new(), &provider, false).await.unwrap_err();
        assert_eq!(error.kind, ModelErrorKind::ProviderUnavailable);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(25), listener.accept())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn model_failover_keeps_inherited_body_after_repeated_routing() {
        let model = "local-model";
        let format = "openai_chat";
        let (url, server) = endpoint(
            vec![
                (
                    "401 Unauthorized",
                    r#"{"error":{"message":"invalid key"}}"#.into(),
                ),
                ("200 OK", success(format, false)),
            ],
            false,
        )
        .await;
        let mut provider = provider(format, url, vec![]);
        provider
            .model_overrides
            .entry(model.into())
            .or_default()
            .extra_body = Some(serde_json::json!({"vendor_option":"inherit"}));
        provider.connections = vec![
            connection("a", "fixture-primary", format, &[model]),
            connection("b", "fixture-backup", format, &[model]),
        ];
        let routed = provider
            .resolve_chat_connection(model, Some("a"))
            .resolve_connection_for_model(model);
        let output = call_with_retries(&TestEnv::new(), &routed, false, 2)
            .await
            .unwrap();
        assert_eq!(output.text, "anonymous ok");
        let requests = server.await.unwrap();
        assert_eq!(
            header(&requests[0], "authorization"),
            Some("Bearer fixture-primary")
        );
        assert_eq!(
            header(&requests[1], "authorization"),
            Some("Bearer fixture-backup")
        );
        for request in requests {
            let (_, body) = request.split_once("\r\n\r\n").unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(body).unwrap()["vendor_option"],
                "inherit"
            );
        }
    }

    #[tokio::test]
    async fn model_failover_uses_only_eligible_connections_and_records_their_usage() {
        let temp = tempfile::tempdir().unwrap();
        let model = "local-model";
        let format = "openai_chat";
        let (url, server) = endpoint(
            vec![
                (
                    "401 Unauthorized",
                    r#"{"error":{"message":"invalid key failing-key"}}"#.into(),
                ),
                (
                    "200 OK",
                    r#"{"choices":[{"message":{"role":"assistant","content":"anonymous ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1000,"completion_tokens":100,"cache_creation_input_tokens":400}}"#.into(),
                ),
            ],
            false,
        )
        .await;
        let mut provider = provider(format, url.clone(), vec![]);
        let mut backup = connection("backup", "backup-key", format, &[model]);
        let mut preferred = connection("preferred", "failing-key", format, &[model]);
        for (connection, input, output, pricing_model) in [
            (&mut backup, 10.0, 30.0, "anthropic/claude-test-rate"),
            (&mut preferred, 100.0, 200.0, "preferred-test-rate"),
        ] {
            connection.model_overrides.insert(
                model.into(),
                ModelInfo {
                    pricing: Some(ModelPricing {
                        input: Some(input),
                        output: Some(output),
                        ..Default::default()
                    }),
                    pricing_model: Some(pricing_model.into()),
                    ..Default::default()
                },
            );
        }
        provider.connections = vec![
            connection(
                "wrong-protocol",
                "wrong-protocol-key",
                "anthropic_messages",
                &[model],
            ),
            ProviderConnection {
                base_url: Some(format!("{url}/another-proxy")),
                ..connection("wrong-address", "wrong-address-key", format, &[model])
            },
            connection(
                "wrong-model",
                "wrong-model-key",
                format,
                &["different-model"],
            ),
            ProviderConnection {
                enabled: false,
                ..connection("disabled", "disabled-key", format, &[model])
            },
            backup,
            preferred,
        ];
        let provider = provider.resolve_connection_for_model_id(model, Some("preferred"));
        let env = TestEnv::with_debug_and_usage(temp.path().join("usage"));
        assert_eq!(
            call_with_retries(&env, &provider, false, 2)
                .await
                .unwrap()
                .text,
            "anonymous ok"
        );
        let captured = server.await.unwrap();
        assert_eq!(
            header(&captured[0], "authorization"),
            Some("Bearer failing-key")
        );
        assert_eq!(
            header(&captured[1], "authorization"),
            Some("Bearer backup-key")
        );
        assert_eq!(
            *env.usage_connections.lock().unwrap(),
            [Some("backup".to_owned())]
        );
        let stats = env
            .usage_ledger
            .stats(
                env.usage_dir.as_deref().unwrap(),
                crate::usage::UsageStatsQuery {
                    range: "all".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(stats.logs.len(), 1);
        let log = &stats.logs[0];
        assert_eq!(log.connection_id.as_deref(), Some("backup"));
        assert_eq!(log.cost_source, "user_override");
        // 后备别名决定缓存写入倍率，费率取后备连接，发给网关的模型 ID 始终不变。
        assert!((log.cost_usd.unwrap() - 0.014).abs() < 1e-12);
        let (_, body) = captured[1].split_once("\r\n\r\n").unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(body).unwrap()["model"],
            model
        );
        assert_eq!(
            provider.model_overrides[model].pricing_model.as_deref(),
            Some("preferred-test-rate")
        );
        assert_eq!(provider.connections.first().unwrap().id, "preferred");
    }

    #[tokio::test]
    async fn client_restrictions_stop_retries_and_fallback_in_both_delivery_modes() {
        let model = "claude-sonnet-4-5";
        let format = "anthropic_messages";
        let denial = r#"{"error":{"type":"permission_error","message":"This group is restricted to Claude Code clients (/v1/messages only)"}}"#;
        let (url, server) = endpoint(
            vec![
                ("403 Forbidden", denial.into()),
                ("503 Service Unavailable", denial.into()),
            ],
            false,
        )
        .await;
        let mut provider = provider(format, url, vec![]);
        provider.connections = vec![
            connection("restricted", "restricted-key", format, &[model]),
            connection("backup", "backup-key", format, &[model]),
        ];
        let env = TestEnv::new();
        for (stream, status) in [(false, 403), (true, 503)] {
            let error = call_model_with_retries(&env, &provider, model, stream, 3)
                .await
                .unwrap_err();
            assert_eq!(error.status, Some(status));
            assert_eq!(error.kind, ModelErrorKind::Auth);
            assert!(error.message.contains(CLIENT_OR_GROUP_RESTRICTION));
            assert!(!error.is_retryable_stream_error());
            assert!(!crate::api::is_failover_error(&error.message));
        }
        let captured = server.await.unwrap();
        for request in captured {
            assert!(request.starts_with("POST /v1/messages HTTP/"));
            assert_eq!(header(&request, "x-api-key"), Some("restricted-key"));
            assert_eq!(header(&request, "anthropic-version"), Some("2023-06-01"));
        }
    }

    #[tokio::test]
    async fn stream_payload_restriction_is_permanent_even_with_a_transient_error_type() {
        let error = "data: {\"error\":{\"type\":\"overloaded_error\",\"message\":\"This group only allows Claude Code clients\"}}\n\n";
        let (url, server) = endpoint(vec![("200 OK", error.into())], false).await;
        let provider = provider("openai_chat", url, vec!["local-key".into()]);
        let error = call_with_retries(&TestEnv::new(), &provider, true, 3)
            .await
            .unwrap_err();
        assert_eq!(error.kind, ModelErrorKind::Auth);
        assert!(!error.is_retryable_stream_error());
        let _ = server.await.unwrap();
    }

    #[tokio::test]
    async fn transient_http_failure_retries_the_same_connection() {
        let format = "anthropic_messages";
        let (url, server) = endpoint(
            vec![
                (
                    "503 Service Unavailable",
                    r#"{"error":{"type":"overloaded_error","message":"try later"}}"#.into(),
                ),
                ("200 OK", success(format, true)),
            ],
            false,
        )
        .await;
        let mut provider = provider(format, url, vec![]);
        provider.connections = vec![
            connection("primary", "primary-key", format, &["local-model"]),
            connection("backup", "backup-key", format, &["local-model"]),
        ];
        assert_eq!(
            call_with_retries(&TestEnv::new(), &provider, true, 2)
                .await
                .unwrap()
                .text,
            "anonymous ok"
        );
        for request in server.await.unwrap() {
            assert_eq!(header(&request, "x-api-key"), Some("primary-key"));
        }
    }

    #[tokio::test]
    async fn model_protocols_keep_nonempty_key_auth_and_failover() {
        for format in FORMATS {
            let (url, server) = endpoint(
                vec![
                    (
                        "401 Unauthorized",
                        r#"{"error":{"message":"invalid key"}}"#.into(),
                    ),
                    ("200 OK", success(format, false)),
                ],
                false,
            )
            .await;
            let mut provider = provider(
                format,
                url,
                vec![
                    "disabled-first".into(),
                    "invalid-key".into(),
                    "disabled-backup".into(),
                    "valid-key".into(),
                ],
            );
            provider.disabled_key_indices = vec![0, 2];
            let state = TestEnv::new();
            let mut all_off = provider.clone();
            all_off.disabled_key_indices = (0..all_off.api_keys.len()).collect();
            let error = call_with_retries(&state, &all_off, false, 2)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("No enabled API keys"));
            // Unified RetryBudget counts key switches as retries; attempts=1 cannot
            // leave room to try the backup key after a 401.
            assert_eq!(
                call_with_retries(&state, &provider, false, 2)
                    .await
                    .unwrap()
                    .text,
                "anonymous ok"
            );
            let captured = server.await.unwrap();
            assert_eq!(captured.len(), 2);
            for (headers, key) in captured.iter().zip(["invalid-key", "valid-key"]) {
                let (name, expected) = match format {
                    "anthropic_messages" => ("x-api-key", key.into()),
                    "gemini" => ("x-goog-api-key", key.into()),
                    _ => ("authorization", format!("Bearer {key}")),
                };
                assert_eq!(header(headers, name), Some(expected.as_str()));
                assert_eq!(header(headers, "x-local-routing"), Some("preserved"));
            }
        }
    }
}
