//! Thin provider adapter over `kivio_chat_core::knowledge_base::retrieval`.

use std::future::Future;
use std::pin::Pin;

use crate::host::AppHandle;
use crate::settings::{KnowledgeBaseConfig, Settings};
use crate::state::AppState;

pub use kivio_chat_core::knowledge_base::retrieval::*;

struct AppRetrievalBackend<'a> {
    state: &'a AppState,
    settings: &'a Settings,
    attempts: usize,
}

impl RetrievalBackend for AppRetrievalBackend<'_> {
    fn embed_query<'a>(
        &'a self,
        provider_id: &'a str,
        model: &'a str,
        connection_id: Option<&'a str>,
        query: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<f32>, String>> + Send + 'a>> {
        Box::pin(async move {
            let Some(provider) = self.settings.get_provider(provider_id) else {
                return Err(format!("Embedding provider {provider_id} is unavailable"));
            };
            super::embeddings::embed_query_with_connection(
                self.state,
                provider,
                model,
                query,
                self.attempts,
                connection_id,
            )
            .await
        })
    }

    fn rerank<'a>(
        &'a self,
        config: &'a RerankConfig,
        query: &'a str,
        documents: &'a [String],
        top_n: usize,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<(usize, f32)>, String>> + Send + 'a>> {
        Box::pin(async move {
            let provider = self
                .settings
                .get_provider(&config.provider_id)
                .ok_or_else(|| format!("Rerank provider {} is unavailable", config.provider_id))?;
            super::rerank::rerank(
                self.state,
                provider,
                &config.model,
                query,
                documents,
                top_n,
                self.attempts,
                config.connection_id.as_deref(),
            )
            .await
        })
    }
}

/// 构造检索测试与知识库工具共用的重排模型选择。
pub(crate) fn rerank_config(config: &KnowledgeBaseConfig) -> Option<RerankConfig> {
    (!config.rerank_provider_id.trim().is_empty() && !config.rerank_model.trim().is_empty()).then(
        || RerankConfig {
            provider_id: config.rerank_provider_id.clone(),
            model: config.rerank_model.clone(),
            connection_id: config.rerank_connection_id.clone(),
        },
    )
}

/// Run the full retrieval pipeline against `AppState` & `Settings`.
pub async fn retrieve(
    app: &AppHandle,
    state: &AppState,
    settings: &Settings,
    req: &RetrievalRequest,
) -> Result<RetrievalResponse, String> {
    let backend = AppRetrievalBackend {
        state,
        settings,
        attempts: crate::api::effective_retry_attempts(settings),
    };
    retrieve_with(app, &backend, req).await
}
