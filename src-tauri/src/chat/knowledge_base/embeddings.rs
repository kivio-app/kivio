//! Thin HTTP/failover/usage adapter over `kivio_chat_core::knowledge_base::embeddings`.

use std::{borrow::Cow, sync::Mutex};

use kivio_providers::api::send_with_failover_cancelable;
use serde_json::Value;

use crate::api::with_standard_request_timeout;
use crate::settings::ModelProvider;
use crate::state::AppState;
use crate::usage::{self, UsageRecordInput};

pub use kivio_chat_core::knowledge_base::embeddings::{
    apply_retrieval_role, parse_embeddings_response, EmbeddingRole,
};

const EMBED_USAGE_SOURCE: &str = "knowledge_base";

/// Embed a batch of inputs in one request, applying the retrieval `role`.
#[cfg(test)]
pub async fn embed_batch(
    state: &AppState,
    provider: &ModelProvider,
    model: &str,
    inputs: &[String],
    role: EmbeddingRole,
    attempts: usize,
) -> Result<Vec<Vec<f32>>, String> {
    embed_batch_with_connection(state, provider, model, inputs, role, attempts, None).await
}

pub async fn embed_batch_with_connection(
    state: &AppState,
    provider: &ModelProvider,
    model: &str,
    inputs: &[String],
    role: EmbeddingRole,
    attempts: usize,
    connection_id: Option<&str>,
) -> Result<Vec<Vec<f32>>, String> {
    if inputs.is_empty() {
        return Ok(Vec::new());
    }
    if model.trim().is_empty() {
        return Err("Embedding model is not set".to_string());
    }
    // 模型目录属于连接时，必须把连接级地址、协议和 Key 一起带入请求；否则知识库
    // 会退回供应商级首个 Key，导致同一供应商的多连接配置无法用于 embedding。
    let routed_provider = provider.resolve_connection_for_model_id(model, connection_id);
    if let Some(id) = connection_id.filter(|_| !routed_provider.enabled) {
        return Err(format!(
            "Embedding connection '{id}' is unavailable for model '{model}'"
        ));
    }
    routed_provider.require_authentication(|| {
        format!("Please log in to provider '{}'", routed_provider.name)
    })?;
    let url = format!(
        "{}/embeddings",
        routed_provider.base_url.trim_end_matches('/')
    );
    let (inputs, extra) = apply_retrieval_role(&routed_provider.base_url, model, role, inputs);
    let mut body = serde_json::json!({ "model": model, "input": inputs });
    if let Some(obj) = body.as_object_mut() {
        obj.extend(extra);
    }

    let started_at = chrono::Local::now().timestamp();
    let clock = std::time::Instant::now();
    let keys = routed_provider.request_keys()?;
    let key_contexts = routed_provider.key_contexts_for(
        &keys,
        routed_provider
            .connections
            .first()
            .map(|connection| connection.id.as_str()),
    );
    let last_connection = Mutex::new(None);
    let response = send_with_failover_cancelable(
        state.provider_runtime(),
        "Embeddings API",
        attempts,
        &routed_provider.id,
        &key_contexts,
        || false,
        |context| {
            *last_connection
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = context.connection_id.clone();
            with_standard_request_timeout(
                crate::provider_request::apply(
                    crate::provider_request::apply_api_key_auth(
                        state.client_for(&routed_provider).post(url.clone()),
                        crate::settings::ProviderApiFormat::OpenAiChat,
                        &context.key,
                    ),
                    &routed_provider,
                    None,
                )
                .json(&body),
            )
            .send()
        },
    )
    .await;

    // 切换到备用连接时，用量账本读取该连接的身份及定价配置。
    let last_connection = last_connection
        .into_inner()
        .unwrap_or_else(|error| error.into_inner());
    let usage_provider = match routed_provider
        .connections
        .iter()
        .position(|connection| Some(&connection.id) == last_connection.as_ref())
    {
        Some(index) if index != 0 => Cow::Owned(
            provider.for_connection_with_model(&routed_provider.connections[index], Some(model)),
        ),
        _ => Cow::Borrowed(&routed_provider),
    };
    let record = |status: &str,
                  status_code: Option<u16>,
                  usage: Option<crate::chat::model::ModelUsage>,
                  error_kind: Option<String>| {
        usage::record_model_call(
            state,
            UsageRecordInput {
                provider: &usage_provider,
                model,
                source: EMBED_USAGE_SOURCE,
                operation: "embed",
                status,
                status_code,
                usage,
                usage_source: "provider_reported",
                started_at,
                duration_ms: clock.elapsed().as_millis() as u64,
                first_token_ms: None,
                reasoning_effort: None,
                conversation_id: None,
                message_id: None,
                error_kind,
            },
        );
    };

    let response = match response {
        Ok(resp) => resp,
        Err(error) => {
            let message = error.message;
            record(
                "error",
                crate::api::extract_status_code(&message),
                None,
                Some(usage::error_kind_from_message(&message)),
            );
            return Err(message);
        }
    };

    let value: Value = response
        .json()
        .await
        .map_err(|e| format!("embeddings response not JSON: {e}"))?;

    record(
        "success",
        Some(200),
        usage::model_usage_from_openai_value(&value),
        None,
    );

    let vectors = parse_embeddings_response(&value)?;
    if vectors.len() != inputs.len() {
        return Err(format!(
            "embeddings count mismatch: got {}, expected {}",
            vectors.len(),
            inputs.len()
        ));
    }
    Ok(vectors)
}

pub async fn embed_query_with_connection(
    state: &AppState,
    provider: &ModelProvider,
    model: &str,
    query: &str,
    attempts: usize,
    connection_id: Option<&str>,
) -> Result<Vec<f32>, String> {
    let mut v = embed_batch_with_connection(
        state,
        provider,
        model,
        &[query.to_string()],
        EmbeddingRole::Query,
        attempts,
        connection_id,
    )
    .await?;
    v.pop()
        .ok_or_else(|| "embeddings: empty result for query".to_string())
}

#[cfg(test)]
mod tests {
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    use std::time::Duration;

    use axum::{
        http::{header::AUTHORIZATION, HeaderMap, StatusCode},
        routing::post,
        Json, Router,
    };
    use serde_json::json;

    use super::*;

    #[tokio::test]
    async fn embedding_failover_records_the_actual_connection_with_a_shared_key() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let request_count = Arc::clone(&requests);
        let app = Router::new().route(
            "/v1/embeddings",
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let requests = Arc::clone(&requests);
                async move {
                    assert_eq!(headers[AUTHORIZATION], "Bearer shared-test-key");
                    assert_eq!(body, json!({"model": "embed", "input": ["query"]}));
                    if requests.fetch_add(1, Ordering::Relaxed) == 0 {
                        return (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({"error": {"message": "unauthorized"}})),
                        );
                    }
                    (
                        StatusCode::OK,
                        Json(json!({
                            "data": [{"index": 0, "embedding": [1.0, 0.5]}],
                            "usage": {"prompt_tokens": 3, "total_tokens": 3},
                        })),
                    )
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let provider: ModelProvider = serde_json::from_value(json!({
            "id": "embedding-test", "name": "Embedding Test",
            "baseUrl": format!("http://{address}/v1"),
            "apiFormat": "openai_chat",
            "request": {"proxyMode": "direct"},
            "connections": [
                {
                    "id": "primary", "apiKey": "shared-test-key", "availableModels": ["embed"],
                    "modelOverrides": {"embed": {"pricing": {"input": 2, "output": 0}}}
                },
                {
                    "id": "backup", "apiKey": "shared-test-key", "availableModels": ["embed"],
                    "modelOverrides": {"embed": {"pricing": {"input": 4, "output": 0}}}
                }
            ],
        }))
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::new_headless(Default::default(), dir.path().join("usage"));

        let vector = tokio::time::timeout(
            Duration::from_secs(10),
            embed_query_with_connection(&state, &provider, "embed", "query", 1, Some("primary")),
        )
        .await;
        server.abort();
        assert_eq!(vector.unwrap().unwrap(), vec![1.0, 0.5]);
        assert_eq!(request_count.load(Ordering::Relaxed), 2);

        let query = serde_json::from_value(json!({})).unwrap();
        let report = state.usage_ledger.stats(&state.usage_dir, query).unwrap();
        assert_eq!(report.logs.len(), 1);
        assert_eq!(report.logs[0].connection_id.as_deref(), Some("backup"));
        assert_eq!(report.logs[0].input_tokens, Some(3));
        assert_eq!(report.logs[0].cost_usd, Some(0.000012));
    }
}
