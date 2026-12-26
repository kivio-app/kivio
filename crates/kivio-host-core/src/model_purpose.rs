//! 从宿主模型库识别用途，供模型目录和请求适配器使用。

use serde_json::Value;

use crate::model_database::{self, Snapshot};
use crate::settings::ProviderApiFormat;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModelKind {
    Chat,
    Completion,
    ImageGeneration,
    ImageEdit,
    VideoGeneration,
    SpeechSynthesis,
    AudioTranscription,
    AudioGeneration,
    AudioProcessing,
    Realtime,
    Embedding,
    Rerank,
    Ocr,
    Translation,
    Moderation,
    Classification,
    Perception,
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ModelPurpose {
    pub kind: ModelKind,
    pub reasoning: bool,
    pub multimodal: bool,
    protocol: Option<ProviderApiFormat>,
}

impl ModelPurpose {
    /// 聊天候选只接收适合当前文本对话流程的模型，实时音视频和专用任务走各自的入口。
    pub fn supports_chat(&self) -> bool {
        self.kind == ModelKind::Chat
    }

    pub fn is_known(&self) -> bool {
        self.kind != ModelKind::Unknown
    }

    /// 模型库或原生模型家族提供的聊天协议提示。实际连接可提供不同协议。
    pub fn protocol_hint(&self) -> Option<ProviderApiFormat> {
        self.protocol
    }
}

/// 每次读取当前快照，官方库更新和本地覆盖会随宿主快照切换。原始 ID 仍由调用方用于请求。
pub fn classify(model: &str) -> ModelPurpose {
    classify_in_snapshot(&model_database::snapshot(), model)
}

fn classify_in_snapshot(snapshot: &Snapshot, model: &str) -> ModelPurpose {
    let id = model.trim().to_ascii_lowercase();
    let request_id = id.strip_prefix("models/").unwrap_or(&id);
    let matched = match_entry(snapshot, &id);
    let original = matched.map_or(&Value::Null, |(_, entry)| entry);
    let (matched_id, entry) = matched.map_or((id.as_str(), &Value::Null), |pair| {
        follow_alias(snapshot, pair)
    });
    // 用途来自别名的目标；连接目录可对同一模型声明更窄的能力。
    let flag = |name| {
        original["capabilities"][name]
            .as_bool()
            .unwrap_or_else(|| enabled(&entry["capabilities"], name))
    };
    // 老版兼容接口仍用这两个固定别名。库中有条目时始终服从条目，不能靠前缀开放未知型号。
    let kind = if matched.is_none()
        && matches!(short_id(request_id), "deepseek-chat" | "deepseek-reasoner")
    {
        ModelKind::Chat
    } else {
        entry_kind(matched_id, entry)
    };
    ModelPurpose {
        kind,
        reasoning: flag("reasoning")
            || original["reasoningEfforts"]
                .as_array()
                .or_else(|| entry["reasoningEfforts"].as_array())
                .is_some_and(|levels| !levels.is_empty()),
        multimodal: ["vision", "videoInput", "audioInput", "audioOutput"]
            .into_iter()
            .any(flag)
            || ["input", "output"].into_iter().any(|side| {
                let modalities = if original["modalities"][side].is_array() {
                    original
                } else {
                    entry
                };
                ["image", "video", "audio", "file", "pdf"]
                    .into_iter()
                    .any(|mode| has_modality(modalities, side, mode))
            }),
        protocol: (kind == ModelKind::Chat)
            .then(|| chat_protocol_hint(request_id, matched_id, entry))
            .flatten(),
    }
}

fn match_entry<'a>(snapshot: &'a Snapshot, id: &str) -> Option<(&'a str, &'a Value)> {
    let exact = |name: &str| {
        if name == "_meta" {
            return None;
        }
        snapshot
            .database
            .get_key_value(name)
            .or_else(|| {
                let normalized = model_database::normalize_model_sep(name);
                let original = snapshot.exact_norm.get(&normalized)?;
                snapshot.database.get_key_value(original)
            })
            .map(|(key, value)| (key.as_str(), value))
    };

    // 查找完整 ID 和供应商常用的命名空间。模糊子串匹配会把未知版本或专用模型当成聊天。
    let exact_or_leaf = |model: &str| {
        exact(model).or_else(|| {
            let leaf = short_id(model);
            if leaf != model {
                exact(leaf)
            } else {
                None
            }
        })
    };
    exact_or_leaf(id).or_else(|| {
        let version = model_database::normalize_model_sep(id);
        let mut candidate = version.as_str();
        while let Some(parent) = strip_release_suffix(candidate) {
            candidate = parent;
            if let Some(hit) = exact_or_leaf(candidate) {
                return Some(hit);
            }
        }
        None
    })
}

fn follow_alias<'a>(
    snapshot: &'a Snapshot,
    original: (&'a str, &'a Value),
) -> (&'a str, &'a Value) {
    let mut current = original;
    // 合法别名最多经过库中条目数。缺失目标或循环时保留该条自己的有效元数据。
    for _ in 0..snapshot.database.len() {
        let Some(target) = current.1["aliasOf"].as_str() else {
            return current;
        };
        let Some((id, entry)) = snapshot.database.get_key_value(target) else {
            break;
        };
        if id == "_meta" {
            break;
        }
        current = (id, entry);
    }
    original
}

fn strip_release_suffix(id: &str) -> Option<&str> {
    for suffix in [":free", ":batch", "-latest", "-preview", "-exp"] {
        if let Some(parent) = id.strip_suffix(suffix) {
            return Some(parent);
        }
    }

    let (parent, tail) = id.rsplit_once('-')?;
    let digits = |part: &str, len| part.len() == len && part.bytes().all(|b| b.is_ascii_digit());
    let date = |year: &str, month: &str, day: &str| {
        digits(year, 4)
            && year.starts_with("20")
            && digits(month, 2)
            && matches!(month.parse::<u8>(), Ok(1..=12))
            && digits(day, 2)
            && matches!(day.parse::<u8>(), Ok(1..=31))
    };
    // 网关也会只在已知模型名后附加 MMDD。只匹配合法日期，且上层仍须精确命中模型库。
    if digits(tail, 4) {
        let month = tail[..2].parse::<usize>().ok()?;
        let day = tail[2..].parse::<u8>().ok()?;
        let last = *[0, 31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31].get(month)?;
        return (day > 0 && day <= last).then_some(parent);
    }
    if digits(tail, 8) && date(&tail[..4], &tail[4..6], &tail[6..]) {
        return Some(parent);
    }
    let (parent, month) = parent.rsplit_once('-')?;
    let (parent, year) = parent.rsplit_once('-')?;
    date(year, month, tail).then_some(parent)
}

fn short_id(id: &str) -> &str {
    id.rsplit('/').next().unwrap_or(id)
}

fn enabled(capabilities: &Value, flag: &str) -> bool {
    capabilities[flag].as_bool() == Some(true)
}

fn has_modality(entry: &Value, side: &str, mode: &str) -> bool {
    entry["modalities"][side]
        .as_array()
        .is_some_and(|modes| modes.iter().any(|m| m.as_str() == Some(mode)))
}

fn entry_kind(id: &str, entry: &Value) -> ModelKind {
    use ModelKind::*;

    let capabilities = &entry["capabilities"];
    match entry["modelType"].as_str() {
        Some("completion") => Completion,
        Some("embedding") => Embedding,
        Some("rerank" | "reranking") => Rerank,
        Some("image_edit") => ImageEdit,
        Some("image_generation") if entry["source"].is_null() => ImageGeneration,
        Some("image_generation") => match named_purpose(id) {
            Some(ImageEdit) => ImageEdit,
            _ => ImageGeneration,
        },
        Some("video_generation") => VideoGeneration,
        Some("text_to_speech" | "speech_synthesis" | "tts") => SpeechSynthesis,
        Some("speech_to_text" | "transcription" | "audio_transcription" | "stt") => {
            AudioTranscription
        }
        Some("audio_generation" | "music_generation") => AudioGeneration,
        Some("audio_processing" | "audio_enhancement") => AudioProcessing,
        Some("realtime") => Realtime,
        Some("ocr") => Ocr,
        Some("translation") => Translation,
        Some("moderation") => Moderation,
        Some("classification") => Classification,
        Some("perception") => Perception,
        Some("responses") => Chat,
        Some("chat") if entry["source"].is_null() => Chat,
        Some("chat") | None => {
            // 导入目录中的 chat 也可能只表示供应商入口。专用家族和明确输出优先。
            if let Some(kind) = named_purpose(id) {
                return kind;
            }
            if enabled(capabilities, "embedding")
                || entry["dimensions"].as_u64().is_some_and(|n| n > 0)
                || has_modality(entry, "output", "embeddings")
            {
                Embedding
            } else if enabled(capabilities, "videoGeneration")
                || has_modality(entry, "output", "video")
            {
                VideoGeneration
            } else if enabled(capabilities, "imageGeneration")
                || has_modality(entry, "output", "image")
            {
                ImageGeneration
            } else if has_modality(entry, "output", "audio")
                && !has_modality(entry, "output", "text")
            {
                if has_modality(entry, "input", "text") {
                    SpeechSynthesis
                } else {
                    AudioGeneration
                }
            } else if entry["modelType"].as_str() == Some("chat")
                || enabled(capabilities, "functionCalling")
                || enabled(capabilities, "structuredOutput")
                || has_modality(entry, "output", "text")
                || (entry["maxOutput"].as_u64().is_some_and(|n| n > 0)
                    && (enabled(capabilities, "streaming") || enabled(capabilities, "reasoning")))
            {
                Chat
            } else {
                Unknown
            }
        }
        Some(_) => Unknown,
    }
}

fn named_purpose(id: &str) -> Option<ModelKind> {
    use ModelKind::*;

    let name = short_id(id);
    let stem = name.split(':').next().unwrap_or(name);
    let token = |word| stem.split(['-', '_', '.']).any(|part| part == word);
    let starts = |prefix| {
        stem == prefix
            || stem
                .strip_prefix(prefix)
                .is_some_and(|tail| tail.starts_with(['-', '_', '.']))
    };

    // 仅从明确的任务标记或专用家族推断。视觉或语音输入、多模态输出本身仍可用于对话。
    let kind = if token("rerank") || token("reranker") {
        Rerank
    } else if token("embedding") || token("embeddings") || token("embed") || starts("nv-embedcode")
    {
        Embedding
    } else if token("stt") || token("asr") || token("transcribe") || token("whisper") {
        AudioTranscription
    } else if token("tts") || starts("text-to-speech") {
        SpeechSynthesis
    } else if starts("lyria") || starts("musicgen") {
        AudioGeneration
    } else if stem == "studiovoice" {
        AudioProcessing
    } else if token("translate") || token("livetranslate") || starts("hy-mt2") {
        Translation
    } else if token("realtime") || (starts("gemini") && token("live")) {
        Realtime
    } else if token("ocr") || starts("olmocr") || starts("paddleocr") || starts("lightonocr") {
        Ocr
    } else if token("moderation")
        || token("guard")
        || starts("nemotron-content-safety")
        || (starts("nemotron") && stem.contains("-content-safety"))
    {
        Moderation
    } else if starts("tongyi-intent-detect") {
        Classification
    } else if matches!(stem, "bevformer" | "sparsedrive" | "streampetr") {
        Perception
    } else if token("base")
        && (starts("deepseek-coder") || stem.starts_with("qwen") || starts("mistral-nemo"))
    {
        Completion
    } else if [
        "sora",
        "veo",
        "seedance",
        "doubao-seedance",
        "gemini-omni",
        "grok-imagine-video",
    ]
    .into_iter()
    .any(starts)
    {
        VideoGeneration
    } else if (starts("flux") && ["kontext", "fill", "expand"].into_iter().any(token))
        || (token("image") && token("edit"))
        || id.starts_with("krea/k3-edit")
    {
        ImageEdit
    } else if [
        "gpt-image",
        "dall-e",
        "imagen",
        "nano-banana",
        "grok-imagine-image",
        "seedream",
        "doubao-seedream",
    ]
    .into_iter()
    .any(starts)
        || (starts("gemini") && token("image"))
    {
        ImageGeneration
    } else {
        return None;
    };
    Some(kind)
}

fn chat_protocol_hint(
    request_id: &str,
    matched_id: &str,
    entry: &Value,
) -> Option<ProviderApiFormat> {
    use ProviderApiFormat::*;

    let model = short_id(matched_id).split(':').next().unwrap_or(matched_id);
    if entry["modelType"].as_str() == Some("responses") {
        return Some(
            if model.starts_with("grok-") || entry["source"]["provider"].as_str() == Some("xai") {
                XaiResponses
            } else {
                OpenAiResponses
            },
        );
    }
    if request_id.starts_with("openai-codex/")
        || matched_id.starts_with("openai-codex/")
        || (model.starts_with("gpt-") && model.split('-').any(|part| part == "codex"))
        || model.starts_with("o3-pro")
        || model.starts_with("deepseek-")
        // 仅在库里命中聊天型号时作首选提示；兼容网关只声明 Chat 时仍按网关走。
        || model.strip_prefix("gpt-").and_then(|v| v.split(['.', '-']).next()?.parse::<u8>().ok()).is_some_and(|generation| generation >= 5)
    {
        Some(OpenAiResponses)
    } else if model.starts_with("claude-") || model.starts_with("anthropic.claude-") {
        Some(AnthropicMessages)
    } else if model.starts_with("gemini-") {
        Some(Gemini)
    } else {
        None
    }
}

#[cfg(test)]
#[path = "model_purpose_tests.rs"]
mod tests;
