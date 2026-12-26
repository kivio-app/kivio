//! 连接是请求和目录的归属单位。只在此处把持久配置投影为一次调用可用的凭据池。
use super::{ModelInfo, ModelProvider, ProviderApiFormat, ProviderConnection};
use crate::model_purpose::{classify, ModelKind, ModelPurpose};
use std::collections::HashMap;

impl ProviderApiFormat {
    /// 手动选择始终优先。只比较解析后的主机名，不把路径或第三方域名中的关键字当作原生接口。
    pub fn resolve(raw: &str, base_url: &str, model: Option<&str>) -> Self {
        if !raw.trim().eq_ignore_ascii_case("auto") {
            return Self::from_raw(raw);
        }
        Self::automatic(base_url, model.map(classify))
    }

    // 显式端点约定不可破坏；普通网关使用已识别的模型协议，最后才回落到 Chat。
    fn automatic(base_url: &str, purpose: Option<ModelPurpose>) -> Self {
        let url = url::Url::parse(base_url.trim()).ok();
        let host = url
            .as_ref()
            .and_then(url::Url::host_str)
            .unwrap_or_default();
        let path = url.as_ref().map_or("", |u| u.path().trim_end_matches('/'));
        if path.ends_with("/openai") || path.ends_with("/chat/completions") {
            return Self::OpenAiChat;
        }
        match host {
            "generativelanguage.googleapis.com" => Self::Gemini,
            "api.anthropic.com" => Self::AnthropicMessages,
            "api.x.ai" => Self::XaiResponses,
            "api.openai.com" if purpose.is_none_or(|p| p.supports_chat()) => Self::OpenAiResponses,
            _ if path.ends_with("/v1beta") => Self::Gemini,
            _ if path.ends_with("/messages") => Self::AnthropicMessages,
            _ if path.ends_with("/responses") => Self::OpenAiResponses,
            _ => purpose
                .and_then(|p| p.protocol_hint())
                .unwrap_or(Self::OpenAiChat),
        }
    }
}

impl ModelInfo {
    /// advertised_protocols 仅来自相应连接返回的目录；别名识别不改动请求 ID。
    pub fn from_catalog(model: &str, advertised_protocols: Option<Vec<String>>) -> Self {
        Self::for_catalog_endpoint(model, advertised_protocols, "")
    }

    /// 在宿主生成完整的自动协议结果，管理页面和调用侧使用相同决策。
    pub fn for_catalog_endpoint(
        model: &str,
        advertised_protocols: Option<Vec<String>>,
        base_url: &str,
    ) -> Self {
        let purpose = classify(model);
        let preferred = ProviderApiFormat::automatic(base_url, Some(purpose)).as_str();
        let protocol_hint = match &advertised_protocols {
            // 先保留地址约定；目录不支持该协议时，才在声明范围内按模型和兼容顺序选择。
            Some(formats) => formats
                .iter()
                .find(|f| *f == preferred)
                .or_else(|| {
                    purpose
                        .protocol_hint()
                        .and_then(|hint| formats.iter().find(|f| *f == hint.as_str()))
                })
                .or_else(|| formats.iter().find(|f| *f == "openai_chat"))
                .or_else(|| formats.first())
                .cloned(),
            None => purpose.supports_chat().then(|| preferred.to_owned()),
        };
        let chat = match &advertised_protocols {
            Some(formats) => {
                !formats.is_empty() && (!purpose.is_known() || purpose.supports_chat())
            }
            None => purpose.supports_chat(),
        };
        let kind = match purpose.kind {
            ModelKind::Chat => "chat",
            ModelKind::Completion => "completion",
            ModelKind::ImageGeneration => "imageGeneration",
            ModelKind::ImageEdit => "imageEdit",
            ModelKind::VideoGeneration => "videoGeneration",
            ModelKind::SpeechSynthesis => "speechSynthesis",
            ModelKind::AudioTranscription => "audioTranscription",
            ModelKind::AudioGeneration => "audioGeneration",
            ModelKind::AudioProcessing => "audioProcessing",
            ModelKind::Realtime => "realtime",
            ModelKind::Embedding => "embedding",
            ModelKind::Rerank => "rerank",
            ModelKind::Ocr => "ocr",
            ModelKind::Translation => "translation",
            ModelKind::Moderation => "moderation",
            ModelKind::Classification => "classification",
            ModelKind::Perception => "perception",
            ModelKind::Unknown if chat => "chat",
            ModelKind::Unknown => "unknown",
        };
        Self {
            purpose: Some(kind.into()),
            supports_chat: Some(chat),
            advertised_protocols,
            protocol_hint,
            ..Default::default()
        }
    }
}

fn refresh(
    info: &mut HashMap<String, ModelInfo>,
    available: &[String],
    enabled: &[String],
    base_url: &str,
) {
    let mut next = HashMap::new();
    for id in available.iter().chain(enabled) {
        next.entry(id.clone()).or_insert_with(|| {
            let previous = info.remove(id).unwrap_or_default();
            let mut item =
                ModelInfo::for_catalog_endpoint(id, previous.advertised_protocols, base_url);
            item.verified_protocol = previous.verified_protocol;
            item
        });
    }
    *info = next;
}

impl ProviderConnection {
    fn has_model(&self, model: &str) -> bool {
        !model.is_empty()
            && self.enabled
            && (self.enabled_models.iter().any(|m| m == model)
                || self.available_models.iter().any(|m| m == model))
    }
    fn base<'a>(&'a self, provider: &'a ModelProvider) -> &'a str {
        self.base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&provider.base_url)
    }
    fn format(&self, provider: &ModelProvider, model: Option<&str>) -> ProviderApiFormat {
        if self.api_format.eq_ignore_ascii_case("auto") {
            if let Some(id) = model {
                let info = self.model_info.get(id);
                if let Some(hint) = self
                    .model_overrides
                    .get(id)
                    .and_then(|m| m.protocol_hint.as_deref())
                    .or_else(|| {
                        provider
                            .model_overrides
                            .get(id)
                            .and_then(|m| m.protocol_hint.as_deref())
                    })
                    .or_else(|| info.and_then(|m| m.verified_protocol.as_deref()))
                    .or_else(|| info.and_then(|m| m.protocol_hint.as_deref()))
                {
                    return ProviderApiFormat::from_raw(hint);
                }
            }
        }
        ProviderApiFormat::resolve(&self.api_format, self.base(provider), model)
    }
}

impl ModelProvider {
    pub(super) fn refresh_model_info(&mut self) {
        refresh(
            &mut self.model_info,
            &self.available_models,
            &self.enabled_models,
            &self.base_url,
        );
        for c in &mut self.connections {
            let base = c
                .base_url
                .as_deref()
                .map(str::trim)
                .filter(|url| !url.is_empty())
                .unwrap_or_else(|| {
                    self.request
                        .api_key_base_url
                        .as_deref()
                        .unwrap_or(&self.base_url)
                });
            refresh(
                &mut c.model_info,
                &c.available_models,
                &c.enabled_models,
                base,
            );
        }
    }
    /// 旧设置切换到 OAuth 时可能还带有 API Key 行。保留配置，但不能拿来选模或发送。
    fn active_sources(&self) -> &[ProviderConnection] {
        if self.request.oauth.is_some() {
            &[]
        } else {
            &self.connections
        }
    }
    pub fn connection_by_id(&self, connection_id: &str) -> Option<&ProviderConnection> {
        let id = connection_id.trim();
        self.active_sources()
            .iter()
            .find(|c| !id.is_empty() && c.enabled && c.id == id)
    }
    /// 连接投影已把显式来源放到首位。不要再次按勾选状态重排，否则可能将历史引用换到另一把 Key。
    pub fn connection_for_model(&self, model: &str) -> Option<&ProviderConnection> {
        self.active_sources()
            .iter()
            .find(|c| c.has_model(model.trim()))
    }

    /// 自动选模只取已勾选、可对话的项目，不能将手动清空理解成从未勾选。
    /// 兼容旧版仅在供应商层勾选的目录；来源和原始 ID 始终一起返回。
    pub fn chat_candidates(&self) -> impl Iterator<Item = (&str, Option<&str>)> {
        let sources = self
            .active_sources()
            .iter()
            .filter(|c| c.enabled)
            .map(Some)
            .chain(self.active_sources().is_empty().then_some(None));
        sources
            .filter(move |_| self.enabled)
            .flat_map(move |source| {
                let (selected, available, configured, info) = match source {
                    Some(c) => (
                        &c.enabled_models,
                        &c.available_models,
                        c.enabled_models_configured,
                        &c.model_info,
                    ),
                    None => (
                        &self.enabled_models,
                        &self.available_models,
                        self.enabled_models_configured,
                        &self.model_info,
                    ),
                };
                let legacy = !configured && selected.is_empty();
                let inherited = legacy
                    && source.is_some()
                    && (self.enabled_models_configured || !self.enabled_models.is_empty());
                let ids = if legacy { available } else { selected };
                ids.iter().filter_map(move |id| {
                    if id.trim().is_empty() || (inherited && !self.enabled_models.contains(id)) {
                        return None;
                    }
                    let chat = source
                        .and_then(|c| c.model_overrides.get(id))
                        .and_then(|i| i.supports_chat)
                        .or_else(|| self.model_overrides.get(id).and_then(|i| i.supports_chat))
                        .or_else(|| info.get(id).and_then(|i| i.supports_chat))
                        .unwrap_or_else(|| classify(id).supports_chat());
                    chat.then_some((id.as_str(), source.map(|c| c.id.as_str())))
                })
            })
    }
    /// 仅在未绑定的旧聊天记录上补来源，优先使用选择器可见的首项。
    /// 没有勾选记录的旧手动模型保留原路由；已投影的请求池不能重新按勾选排序。
    pub fn legacy_chat_connection_id(&self, model: &str) -> Option<&str> {
        let model = model.trim();
        self.chat_candidates()
            .find(|(id, _)| *id == model)
            .and_then(|(_, source)| source)
            .or_else(|| self.connection_for_model(model).map(|c| c.id.as_str()))
    }

    pub fn resolve_chat_connection(&self, model: &str, connection_id: Option<&str>) -> Self {
        self.resolve_connection_for_model_id(
            model,
            connection_id.or_else(|| self.legacy_chat_connection_id(model)),
        )
    }

    pub fn connection_for_model_id(
        &self,
        model: &str,
        connection_id: &str,
    ) -> Option<&ProviderConnection> {
        self.connection_by_id(connection_id)
            .filter(|c| c.has_model(model.trim()))
    }
    /// 目录刷新可能只写入视频能力或显示名。连接仅覆盖明确设置的字段，
    /// 不从其他来源继承目录声明、实测协议，也不将有效值写回持久设置。
    fn connection_override(&self, connection: &ProviderConnection, model: &str) -> ModelInfo {
        let mut info = connection
            .model_overrides
            .get(model)
            .cloned()
            .unwrap_or_default();
        if info.overrides_resolved {
            return info;
        }
        info.overrides_resolved = true;
        let Some(parent) = self.model_overrides.get(model) else {
            return info;
        };
        info.supports_chat = info.supports_chat.or(parent.supports_chat);
        info.protocol_hint = info.protocol_hint.or_else(|| parent.protocol_hint.clone());
        info.display_name = info.display_name.or_else(|| parent.display_name.clone());
        info.context_window = info.context_window.or(parent.context_window);
        info.max_output = info.max_output.or(parent.max_output);
        info.reasoning_efforts = info
            .reasoning_efforts
            .or_else(|| parent.reasoning_efforts.clone());
        info.extra_body = info.extra_body.or_else(|| parent.extra_body.clone());
        if let Some(defaults) = &parent.capabilities {
            let caps = info.capabilities.get_or_insert_default();
            caps.vision = caps.vision.or(defaults.vision);
            caps.video_input = caps.video_input.or(defaults.video_input);
            caps.function_calling = caps.function_calling.or(defaults.function_calling);
            caps.reasoning = caps.reasoning.or(defaults.reasoning);
            caps.streaming = caps.streaming.or(defaults.streaming);
            caps.web_search = caps.web_search.or(defaults.web_search);
            caps.image_generation = caps.image_generation.or(defaults.image_generation);
            caps.video_generation = caps.video_generation.or(defaults.video_generation);
        }
        // 清空温度和给出温度互斥；自定义费率和价格表别名也必须按组继承。
        if info.temperature.is_none() && info.omit_temperature.is_none() {
            info.temperature = parent.temperature;
            info.omit_temperature = parent.omit_temperature;
        }
        if info.pricing.is_none() && info.pricing_model.is_none() {
            info.pricing.clone_from(&parent.pricing);
            info.pricing_model.clone_from(&parent.pricing_model);
        }
        info
    }
    pub fn for_connection(&self, connection: &ProviderConnection) -> Self {
        self.for_connection_with_model(connection, None)
    }
    pub fn for_connection_with_model(
        &self,
        connection: &ProviderConnection,
        model: Option<&str>,
    ) -> Self {
        let mut routed = self.clone();
        routed.enabled &= connection.enabled;
        routed.base_url = connection.base(self).to_owned();
        routed.api_format = connection.format(self, model).as_str().into();
        routed.active_key_index = 0;
        routed.disabled_key_indices.clear();
        routed.api_key_legacy = None;
        routed.api_keys.clear();
        if !connection.api_key.trim().is_empty() {
            routed.api_keys.push(connection.api_key.trim().to_string());
        }
        routed.connections = vec![connection.clone()];
        routed.available_models = connection.available_models.clone();
        routed.enabled_models = connection.enabled_models.clone();
        routed.enabled_models_configured = connection.enabled_models_configured;
        routed.model_info = connection.model_info.clone();
        for id in connection.model_overrides.keys() {
            routed
                .model_overrides
                .insert(id.clone(), self.connection_override(connection, id));
        }
        routed
    }
    pub fn resolve_connection_for_model(&self, model: &str) -> Self {
        self.resolve_connection_for_model_id(model, None)
    }
    pub fn resolve_connection_for_model_id(
        &self,
        model: &str,
        connection_id: Option<&str>,
    ) -> Self {
        let model = model.trim();
        if self.request.oauth.is_some() {
            let mut routed = self.clone();
            routed.enabled &= connection_id.is_none();
            routed.connections.clear();
            routed.api_keys.clear();
            routed.disabled_key_indices.clear();
            routed.api_key_legacy = None;
            return routed;
        }
        let selected = match connection_id {
            Some(id) => self.connection_for_model_id(model, id),
            None => self.connection_for_model(model),
        };
        let Some(selected) = selected else {
            let mut routed = self.clone();
            // 旧记录可按供应商配置解析。失效的显式来源绝不退回池首或匿名请求。
            if connection_id.is_some()
                || self.connections.iter().any(|c| {
                    !c.enabled
                        && c.available_models
                            .iter()
                            .chain(&c.enabled_models)
                            .any(|m| m == model)
                })
            {
                routed.enabled = false;
                routed.api_keys.clear();
                routed.connections.clear();
            } else if let Some(c) = self.connections.iter().find(|c| c.enabled) {
                // 旧会话可能指定未发现的手动模型。兼容单个默认来源，不能跨协议轮询整个池。
                return self.for_connection_with_model(c, Some(model));
            } else if !self.connections.is_empty() {
                routed.enabled = false;
                routed.api_keys.clear();
            }
            return routed;
        };
        let mut routed = self.for_connection_with_model(selected, Some(model));
        if routed.api_keys.is_empty() {
            return routed;
        }
        // 首项必须是显式选择。只允许相同地址、协议、模型和请求参数的后备连接。
        for other in &self.connections {
            if other.id == selected.id
                || other.api_key.trim().is_empty()
                || !other.has_model(model)
                || other.base(self).trim_end_matches('/') != routed.base_url.trim_end_matches('/')
                || other.format(self, Some(model)) != routed.api_format_kind()
                || (other.enabled_models_configured
                    && !other.enabled_models.iter().any(|m| m == model))
                || other
                    .model_overrides
                    .get(model)
                    .is_some_and(|i| i.supports_chat == Some(false))
                || other.model_info.get(model).and_then(|i| i.supports_chat)
                    != selected.model_info.get(model).and_then(|i| i.supports_chat)
            {
                continue;
            }
            // 比较实际生效的请求参数。备用行会固化继承值，直接比较两行原始值会在
            // 下次投影时把继承相同 extraBody 的备用行误判为不兼容。
            let effective = self.connection_override(other, model);
            if effective.extra_body.as_ref()
                != routed
                    .model_overrides
                    .get(model)
                    .and_then(|m| m.extra_body.as_ref())
            {
                continue;
            }
            routed.api_keys.push(other.api_key.trim().to_string());
            let mut candidate = other.clone();
            // 二次投影时顶层参数已属于主连接。显式保留备用连接原先继承的参数（含无定价），
            // 防止同名模型切换后错误使用主连接的费率或定价别名。
            candidate
                .model_overrides
                .insert(model.to_owned(), effective);
            routed.connections.push(candidate);
        }
        routed
    }
}

#[cfg(test)]
mod tests {
    use crate::settings::{sanitize_settings, settings_for_persistence, Settings};
    use serde_json::json;

    fn sample() -> Settings {
        sanitize_settings(serde_json::from_value(json!({
            "providers":[{"id":"p","name":"Provider","baseUrl":"https://gateway.test/v1",
                "apiKeys":["fixture-a", "fixture-b"], "connections":[
                    {"id":"a","apiKey":"fixture-a","apiFormat":"openai_chat","enabledModels":["gpt-4o"],"enabled":true},
                    {"id":"b","apiKey":"fixture-b","apiFormat":"auto","enabledModels":["gpt-4o","gpt-4.1"],"enabled":true},
                    {"id":"c","apiKey":"fixture-b","apiFormat":"gemini","enabledModels":["gpt-4o"],"enabled":true}
                ]}],
            "defaultModels":{"chat":{"providerId":"p","model":"gpt-4o","connectionId":"b"}},
            "favoriteProviders":["p"],"favoriteModels":["[\"p\",\"b\",\"gpt-4o\"]","p:gpt-4o"]
        })).unwrap())
    }

    #[test]
    fn catalog_refresh_respects_endpoints_among_advertised_protocols() {
        let model = "claude-sonnet-4.6";
        let mut settings = sample();
        let p = &mut settings.providers[0];
        p.connections[1].enabled_models = vec![model.into()];
        for (suffix, expected) in [
            ("/openai", "openai_chat"),
            ("/chat/completions/", "openai_chat"),
            ("/responses", "openai_responses"),
            ("/v1", "anthropic_messages"),
        ] {
            p.connections[1].base_url = Some(format!("https://gateway.test{suffix}"));
            for formats in [
                None,
                Some(vec![
                    "anthropic_messages".into(),
                    "openai_chat".into(),
                    "openai_responses".into(),
                ]),
            ] {
                p.connections[1]
                    .model_info
                    .entry(model.into())
                    .or_default()
                    .advertised_protocols = formats;
                p.refresh_model_info();
                assert_eq!(
                    p.connections[1].model_info[model].protocol_hint.as_deref(),
                    Some(expected)
                );
                assert_eq!(
                    p.resolve_chat_connection(model, Some("b")).api_format,
                    expected
                );
            }
        }
        p.connections[1].base_url = Some("https://gateway.test/openai".into());
        p.connections[1]
            .model_info
            .get_mut(model)
            .unwrap()
            .verified_protocol = Some("openai_responses".into());
        p.refresh_model_info();
        assert_eq!(
            p.resolve_chat_connection(model, Some("b")).api_format,
            "openai_responses"
        );
        p.connections[1].api_format = "anthropic_messages".into();
        assert_eq!(
            p.resolve_chat_connection(model, Some("b")).api_format,
            "anthropic_messages"
        );
    }

    #[test]
    fn sparse_catalog_overrides_preserve_request_parameters_across_projections() {
        let mut settings = sample();
        let model = "gpt-4o";
        let p = &mut settings.providers[0];
        p.model_overrides.insert(
            model.into(),
            serde_json::from_value(json!({
                "extraBody": {"flag": true}, "contextWindow":44444, "maxOutput":1200,
                "temperature":0.25, "reasoningEfforts":["high"], "displayName":"Existing",
                "capabilities":{"vision":true, "functionCalling":true}, "pricingModel":"reference"
            }))
            .unwrap(),
        );
        p.connections[0].model_overrides.insert(
            model.into(),
            serde_json::from_value(json!({
                "advertisedVideoInput":true, "advertisedDisplayName":"Discovered"
            }))
            .unwrap(),
        );
        let settings = sanitize_settings(settings);
        let mut p = settings.providers[0].clone();
        let projected = p
            .resolve_chat_connection(model, Some("a"))
            .resolve_connection_for_model(model);
        let info = &projected.model_overrides[model];
        assert_eq!(info.extra_body, Some(json!({"flag":true})));
        assert_eq!(info.context_window, Some(44444));
        assert_eq!(info.max_output, Some(1200));
        assert_eq!(info.temperature, Some(0.25));
        assert_eq!(info.display_name.as_deref(), Some("Existing"));
        assert_eq!(info.advertised_video_input, Some(true));
        assert_eq!(info.capabilities.as_ref().unwrap().vision, Some(true));
        assert_eq!(info.reasoning_efforts.as_ref().unwrap(), &["high"]);
        assert_eq!(projected.connections.len(), 2);
        let backup = &projected.connections[1].model_overrides[model];
        assert_eq!(backup.extra_body, info.extra_body);
        assert_eq!(backup.advertised_video_input, None);
        assert!(p.connections[0].model_overrides[model].extra_body.is_none());
        p.connections[0].model_overrides.insert(model.into(), serde_json::from_value(json!({
            "extraBody":{}, "omitTemperature":true, "reasoningEfforts":[], "maxOutput":777,
            "capabilities":{"vision":false,"functionCalling":null}, "pricing":{"input":1, "output":2}
        })).unwrap());
        let projected = p.resolve_chat_connection(model, Some("a"));
        let local = &projected.model_overrides[model];
        assert_eq!(local.extra_body, Some(json!({})));
        assert_eq!(local.max_output, Some(777));
        assert_eq!(local.temperature, None);
        assert_eq!(local.omit_temperature, Some(true));
        assert_eq!(local.reasoning_efforts.as_deref(), Some([].as_slice()));
        assert_eq!(local.pricing_model, None);
        let caps = local.capabilities.as_ref().unwrap();
        assert_eq!(caps.vision, Some(false));
        assert_eq!(caps.function_calling, Some(true));
        assert_eq!(projected.connections.len(), 1);
        p.connections[0].model_overrides.remove(model);
        assert_eq!(
            p.resolve_chat_connection(model, Some("a")).model_overrides[model].extra_body,
            Some(json!({"flag":true}))
        );
    }

    #[test]
    fn deepseek_auto_prefers_responses_but_respects_connection_limits() {
        let model = "deepseek/deepseek-v4.1-flash-1214";
        let mut settings = sample();
        let provider = &mut settings.providers[0];
        let source = &mut provider.connections[1];
        source.enabled_models = vec![model.into()];
        // 模拟升级前缓存的普通推断值，不是已测试的协议。
        source
            .model_info
            .entry(model.into())
            .or_default()
            .protocol_hint = Some("openai_chat".into());
        for (advertised, expected) in [
            (None, "openai_responses"),
            (
                Some(vec!["openai_chat".into(), "openai_responses".into()]),
                "openai_responses",
            ),
            (Some(vec!["openai_chat".into()]), "openai_chat"),
        ] {
            provider.connections[1]
                .model_info
                .get_mut(model)
                .unwrap()
                .advertised_protocols = advertised;
            provider.refresh_model_info();
            assert_eq!(
                provider.connections[1].model_info[model]
                    .protocol_hint
                    .as_deref(),
                Some(expected)
            );
            assert_eq!(
                provider
                    .resolve_connection_for_model_id(model, Some("b"))
                    .api_format,
                expected
            );
        }
        provider.connections[1].model_info.clear();
        provider.connections[1].api_format = "openai_chat".into();
        provider.refresh_model_info();
        assert_eq!(
            provider
                .resolve_connection_for_model_id(model, Some("b"))
                .api_format,
            "openai_chat"
        );
    }

    #[test]
    fn source_identity_survives_reordering_reopening_and_removal() {
        let mut settings = sample();
        let provider = &mut settings.providers[0];
        assert_eq!(provider.connection_for_model("gpt-4.1").unwrap().id, "b");
        provider.connections.reverse();
        provider.connections[1].label = "renamed".into();
        let (_, saved) = settings_for_persistence(&settings);
        let mut settings = sanitize_settings(
            serde_json::from_slice(&serde_json::to_vec(&saved).unwrap()).unwrap(),
        );
        assert_eq!(settings.favorite_models, saved.favorite_models);
        assert_eq!(settings.favorite_providers, ["p"]);
        let mut projected =
            settings.providers[0].resolve_connection_for_model_id("gpt-4o", Some("b"));
        for _ in 0..2 {
            assert_eq!(projected.api_keys, ["fixture-b", "fixture-a"]);
            assert_eq!(projected.connections[0].id, "b");
            assert_eq!(projected.connections.len(), 2);
            projected = projected.resolve_connection_for_model("gpt-4o");
        }
        settings.providers[0].connections[1].enabled = false;
        for deleted in [false, true] {
            if deleted {
                settings.providers[0].connections.remove(1);
            }
            settings = sanitize_settings(settings);
            assert_eq!(
                settings.default_models.chat.connection_id.as_deref(),
                Some("b")
            );
            let missing =
                settings.providers[0].resolve_connection_for_model_id("gpt-4o", Some("b"));
            assert!(!missing.enabled);
            assert!(missing.api_keys.is_empty());
        }
    }

    #[test]
    fn repeated_routing_preserves_inherited_extra_body_and_excludes_incompatible_backups() {
        let settings = sanitize_settings(
            serde_json::from_value(json!({
                "providers":[{"id":"p","name":"Provider","baseUrl":"https://gateway.test/v1",
                    "apiKeys":["fixture-a", "fixture-b", "fixture-c"], "enabledModels":["gpt-4o"],
                    "modelOverrides":{"gpt-4o":{"extraBody":{"format":"fixture"}}}}]
            }))
            .unwrap(),
        );
        let mut p = settings.providers[0].clone();
        p.connections[2]
            .model_overrides
            .entry("gpt-4o".into())
            .or_default()
            .extra_body = Some(json!({"format":"different"}));
        let mut routed = p.resolve_chat_connection("gpt-4o", Some(&p.connections[0].id));
        for _ in 0..3 {
            assert_eq!(routed.api_keys, ["fixture-a", "fixture-b"]);
            assert_eq!(
                routed.model_extra_body("gpt-4o"),
                &json!({"format":"fixture"})
            );
            assert_eq!(routed.connections[1].id, p.connections[1].id);
            routed = routed.resolve_connection_for_model("gpt-4o");
        }
        // 仅主连接有独立参数时，也不得借供应商默认值接纳不同的备用行。
        p.connections[0]
            .model_overrides
            .entry("gpt-4o".into())
            .or_default()
            .extra_body = Some(json!({"format":"primary"}));
        assert_eq!(
            p.resolve_connection_for_model("gpt-4o").api_keys,
            ["fixture-a"]
        );
    }

    #[test]
    fn oauth_roundtrip_preserves_shared_key_address_and_inheritance() {
        for shared in ["https://gateway.test/v1", ""] {
            let mut settings = sample();
            let p = &mut settings.providers[0];
            p.connections[0].base_url = Some("https://other.test/v1".into());
            p.request.api_key_base_url = Some(shared.into());
            p.request.oauth = Some(
                serde_json::from_value(json!({"provider":"chatgpt","credentialId":"fixture"}))
                    .unwrap(),
            );
            p.base_url = "https://account.test".into();
            let (_, saved) = settings_for_persistence(&settings);
            let mut reopened = sanitize_settings(
                serde_json::from_value(serde_json::to_value(saved).unwrap()).unwrap(),
            );
            let p = &mut reopened.providers[0];
            assert_eq!(p.request.api_key_base_url.as_deref(), Some(shared));
            assert_eq!(
                p.connections[0].base_url.as_deref(),
                Some("https://other.test/v1")
            );
            assert!(p.connections[1].base_url.is_none());
            assert!(p.resolve_connection_for_model("gpt-4o").api_keys.is_empty());
            p.request.oauth = None;
            p.base_url = shared.into();
            let mut reopened = sanitize_settings(reopened);
            let p = &mut reopened.providers[0];
            assert!(p.request.api_key_base_url.is_none());
            p.base_url = "https://updated.test/v1".into();
            assert_eq!(
                p.resolve_chat_connection("gpt-4o", Some("b")).base_url,
                p.base_url
            );
            assert_eq!(
                p.resolve_chat_connection("gpt-4o", Some("a")).base_url,
                "https://other.test/v1"
            );
        }
    }

    #[test]
    fn backup_rate_uses_provider_default_not_previously_projected_primary() {
        for default in [Some("provider-price"), None] {
            let mut settings = sample();
            let p = &mut settings.providers[0];
            p.model_overrides
                .entry("gpt-4o".into())
                .or_default()
                .pricing_model = default.map(str::to_owned);
            p.connections[0]
                .model_overrides
                .entry("gpt-4o".into())
                .or_default()
                .pricing_model = Some("primary-price".into());
            p.connections[1]
                .model_overrides
                .entry("gpt-4o".into())
                .or_default()
                .display_name = Some("Backup".into());
            let direct = p.resolve_connection_for_model_id("gpt-4o", Some("b"));
            assert_eq!(
                direct.model_overrides["gpt-4o"].pricing_model.as_deref(),
                default
            );
            assert_eq!(
                direct.model_overrides["gpt-4o"].display_name.as_deref(),
                Some("Backup")
            );
            let projected = p
                .resolve_connection_for_model("gpt-4o")
                .resolve_connection_for_model("gpt-4o");
            assert_eq!(
                projected.connections[1].model_overrides["gpt-4o"]
                    .pricing_model
                    .as_deref(),
                default
            );
        }
    }

    #[test]
    fn legacy_catalog_is_inherited_only_before_explicit_selection() {
        let mut settings = sample();
        let p = &mut settings.providers[0];
        for c in &mut p.connections {
            c.enabled_models.clear();
        }
        p.available_models = vec![
            "gpt-4o".into(),
            "text-embedding-3-small".into(),
            "private-test-unknown".into(),
        ];
        p.enabled_models = p.available_models.clone();
        let mut settings = sanitize_settings(settings);
        let p = &mut settings.providers[0];
        assert_eq!(
            p.chat_candidates().collect::<Vec<_>>(),
            [
                ("gpt-4o", Some("a")),
                ("gpt-4o", Some("b")),
                ("gpt-4o", Some("c"))
            ]
        );
        for c in &mut p.connections {
            c.enabled_models_configured = true;
            c.enabled_models.clear();
        }
        p.enabled_models.clear();
        p.enabled_models_configured = true;
        let mut settings = sanitize_settings(settings);
        let p = &mut settings.providers[0];
        assert_eq!(p.chat_candidates().count(), 0);
        p.connections[1]
            .enabled_models
            .push("private-test-unknown".into());
        p.connections[1]
            .model_overrides
            .entry("private-test-unknown".into())
            .or_default()
            .supports_chat = Some(true);
        assert_eq!(
            p.chat_candidates().collect::<Vec<_>>(),
            [("private-test-unknown", Some("b"))]
        );
    }

    #[test]
    fn oauth_ignores_dormant_key_rows_and_preserves_explicit_stale_auxiliary_choices() {
        let mut settings = sample();
        let p = &mut settings.providers[0];
        p.request.oauth = Some(
            serde_json::from_value(json!({"provider":"chatgpt","credentialId":"fixture"})).unwrap(),
        );
        p.enabled_models = vec!["gpt-4o".into()];
        let mut settings = sanitize_settings(settings);
        let p = &settings.providers[0];
        assert_eq!(p.chat_candidates().collect::<Vec<_>>(), [("gpt-4o", None)]);
        assert!(
            !p.resolve_connection_for_model_id("gpt-4o", Some("a"))
                .enabled
        );
        assert!(p.resolve_connection_for_model("gpt-4o").api_keys.is_empty());
        settings.translator_provider_id = "p".into();
        settings.translator_model = "m".into();
        settings.translator_connection_id = Some("b".into());
        settings.screenshot_translation.provider_id = "p".into();
        settings.screenshot_translation.model = "m".into();
        settings.screenshot_translation.connection_id = Some("b".into());
        settings.lens.provider_id = "p".into();
        settings.lens.model = "m".into();
        settings.lens.connection_id = Some("b".into());
        settings.providers.clear();
        let settings = sanitize_settings(settings);
        assert_eq!(settings.translator_provider_id, "p");
        assert_eq!(settings.translator_model, "m");
        assert_eq!(settings.screenshot_translation.provider_id, "p");
        assert_eq!(settings.screenshot_translation.model, "m");
        assert_eq!(settings.lens.provider_id, "p");
        assert_eq!(settings.lens.model, "m");
    }
}
