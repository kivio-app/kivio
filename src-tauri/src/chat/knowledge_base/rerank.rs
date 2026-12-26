//! Thin HTTP/failover adapter over `kivio_chat_core::knowledge_base::rerank`.

use serde_json::Value;

use crate::api::{send_model_with_failover_contexts, with_standard_request_timeout};
use crate::settings::ModelProvider;
use crate::state::AppState;

pub use kivio_chat_core::knowledge_base::rerank::parse_rerank_response;

pub async fn rerank(
    state: &AppState,
    provider: &ModelProvider,
    model: &str,
    query: &str,
    documents: &[String],
    top_n: usize,
    attempts: usize,
    connection_id: Option<&str>,
) -> Result<Vec<(usize, f32)>, String> {
    if documents.is_empty() {
        return Ok(Vec::new());
    }
    if model.trim().is_empty() {
        return Err("Rerank model is not set".to_string());
    }
    // Rerank 与 embedding 一样是按模型选择连接；不能只使用供应商级首个 Key。
    let routed_provider = provider.resolve_connection_for_model_id(model, connection_id);
    if let Some(id) = connection_id.filter(|_| !routed_provider.enabled) {
        return Err(format!(
            "Rerank connection '{id}' is unavailable for model '{model}'"
        ));
    }
    routed_provider.require_authentication(|| {
        format!("Please log in to provider '{}'", routed_provider.name)
    })?;
    let url = format!("{}/rerank", routed_provider.base_url.trim_end_matches('/'));
    let body = serde_json::json!({
        "model": model,
        "query": query,
        "documents": documents,
        "top_n": top_n,
    });

    let response = send_model_with_failover_contexts(
        state.provider_runtime(),
        "Rerank API",
        attempts,
        &routed_provider.id,
        &routed_provider.key_contexts_for(&routed_provider.request_keys()?, None),
        |key| {
            with_standard_request_timeout(
                crate::provider_request::apply(
                    crate::provider_request::apply_api_key_auth(
                        state.client_for(&routed_provider).post(url.clone()),
                        crate::settings::ProviderApiFormat::OpenAiChat,
                        key,
                    ),
                    &routed_provider,
                    None,
                )
                .json(&body),
            )
            .send()
        },
    )
    .await
    .map_err(|error| error.message)?;

    let value: Value = response
        .json()
        .await
        .map_err(|e| format!("rerank response not JSON: {e}"))?;

    parse_rerank_response(&value, documents.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_rerank_model_keeps_the_selected_or_legacy_connection() {
        let provider: ModelProvider = serde_json::from_value(serde_json::json!({
            "id": "provider",
            "name": "Provider",
            "baseUrl": "https://primary.example/v1",
            "apiKeys": ["primary-key"],
            "connections": [
                {
                    "id": "primary",
                    "label": "Primary",
                    "apiKey": "primary-key",
                    "baseUrl": "https://primary.example/v1",
                    "availableModels": [],
                    "enabledModels": ["shared-rerank"],
                    "enabled": true,
                    "apiFormat": "openai_chat"
                },
                {
                    "id": "secondary",
                    "label": "Secondary",
                    "apiKey": "secondary-key",
                    "baseUrl": "https://secondary.example/v1",
                    "availableModels": ["shared-rerank"],
                    "enabledModels": [],
                    "enabled": true,
                    "apiFormat": "openai_chat"
                }
            ]
        }))
        .unwrap();

        let legacy = provider.resolve_connection_for_model_id("shared-rerank", None);
        assert_eq!(legacy.base_url, "https://primary.example/v1");
        let routed = provider.resolve_connection_for_model_id("shared-rerank", Some("secondary"));
        assert_eq!(routed.base_url, "https://secondary.example/v1");
        assert_eq!(routed.request_keys().unwrap(), ["secondary-key"]);
        assert!(provider
            .resolve_connection_for_model_id("shared-rerank", Some("removed"))
            .request_keys()
            .is_err());
    }
}
