use std::collections::BTreeMap;

use serde_json::json;

use super::*;
use crate::model_database::{DatabaseStore, BUNDLED, USER_FILE};

// 固定库中缺少 modelType 的记录按产品家族复核。这里使用家族分组给出预期，
// 分类器从实际能力和输出元数据推断，测试不引用推断规则，也不把 318 个 ID 存成结果表。
fn untyped_expected(id: &str) -> ModelKind {
    use ModelKind::*;

    if [
        "bge-",
        "embed-",
        "gemini-embedding-",
        "jina-embeddings-",
        "mxbai-",
        "nomic-embed-",
        "qwen3-embedding-",
        "text-embedding-",
        "voyage-",
    ]
    .iter()
    .any(|family| id.starts_with(family))
    {
        Embedding
    } else if [
        "doubao-seedance-",
        "grok-imagine-video",
        "minimax-h3",
        "wan2.",
    ]
    .iter()
    .any(|family| id.starts_with(family))
    {
        VideoGeneration
    } else if [
        "doubao-seedream-",
        "flux.2-",
        "glm-image",
        "gemini-2.5-flash-image",
        "gemini-3-pro-image",
        "gemini-3.1-flash-image",
        "gemini-3.1-flash-lite-image",
        "gpt-image-",
        "grok-imagine-image",
        "hy-image-",
        "krea-2-",
        "mai-image-",
        "muse-image",
        "nano-banana",
        "openai/gpt-5-image",
        "openai/gpt-5.4-image",
        "qwen-image",
        "recraft-",
        "riverflow-",
        "seedream-",
        "x-ai/grok-imagine-image",
    ]
    .iter()
    .any(|family| id.starts_with(family))
    {
        ImageGeneration
    } else if id.starts_with("hy-mt2") {
        Translation
    } else {
        Chat
    }
}

// 导入源的 chat 常是通用标签。下表只记录复核后需要修正的家族或模型，
// 同名路径的供应商别名共享预期。NV-Embed/Nemotron Rerank、Gemini Embedding、
// Gemini Live、OpenAI 转录、DashScope OCR 用各自 API 的输出用途区分。
fn expected_catalog_kind(id: &str, entry: &Value) -> ModelKind {
    use ModelKind::*;

    let name = id.rsplit('/').next().unwrap();
    match entry["modelType"].as_str() {
        // 4.2.0 收录的 Live 与 Live Translate 走实时音频接口，不能当成普通聊天候选。
        Some("chat") if name == "gemini-4-live" => Realtime,
        Some("chat") if name == "gemini-4-live-translate" => Translation,
        Some("chat") => {
            let overrides: &[(ModelKind, &[&str])] = &[
                (
                    Embedding,
                    &[
                        "gemini-embedding-",
                        "llama-3_2-nemoretriever-300m-embed-",
                        "llama-nemotron-embed-vl-",
                        "mistral-embed",
                        "nv-embed-",
                        "nv-embedcode-",
                    ],
                ),
                (Rerank, &["llama-nemotron-rerank-", "rerank-qa-mistral-"]),
                (
                    AudioTranscription,
                    &[
                        "gpt-realtime-whisper",
                        "grok-voice-stt-",
                        "qwen3-asr-",
                        "whisper-large-",
                    ],
                ),
                (SpeechSynthesis, &["gemini-2.5-pro-preview-tts"]),
                (AudioGeneration, &["lyria-"]),
                (AudioProcessing, &["studiovoice"]),
                (
                    Realtime,
                    &[
                        "gemini-3.1-flash-live-",
                        "gpt-realtime-2.",
                        "qwen-omni-turbo-realtime",
                        "qwen3-omni-flash-realtime",
                    ],
                ),
                (
                    Ocr,
                    &[
                        "deepseek-ocr",
                        "firesearch-ocr-",
                        "lightonocr-",
                        "olmocr-",
                        "paddleocr-",
                        "qwen-vl-ocr",
                        "rolm-ocr",
                    ],
                ),
                (
                    Translation,
                    &[
                        "command-a-translate-",
                        "gemini-3.5-live-translate-",
                        "hy-mt2-",
                        "north-small-translate-",
                        "qwen3-livetranslate-",
                        "riva-translate-",
                    ],
                ),
                (
                    Moderation,
                    &[
                        "llama-guard-",
                        "llama-prompt-guard-",
                        "llama-3.1-nemotron-safety-guard-",
                        "nemotron-3-content-safety",
                        "nemotron-3.5-content-safety",
                        "nemotron-content-safety-",
                    ],
                ),
                (Classification, &["tongyi-intent-detect-"]),
                (Perception, &["bevformer", "sparsedrive", "streampetr"]),
                (
                    Completion,
                    &[
                        "deepseek-coder-1b-base",
                        "deepseek-coder-7b-base",
                        "deepseek-coder-v2-lite-base",
                        "mistral-nemo-base-",
                        "qwen3.5-35b-a3b-base",
                        "qwen3.5-9b-base",
                    ],
                ),
                (VideoGeneration, &["gemini-omni-1.2-flash"]),
            ];
            overrides
                .iter()
                .find(|(_, families)| families.iter().any(|family| name.starts_with(family)))
                .map_or(Chat, |(kind, _)| *kind)
        }
        Some("responses") => Chat,
        Some("completion") => Completion,
        Some("embedding") => Embedding,
        Some("image_edit") => ImageEdit,
        Some("image_generation") => match name {
            "flux-kontext-max" | "flux-kontext-pro" | "flux_1-kontext-dev" | "k3-edit"
            | "qwen-image-edit" => ImageEdit,
            _ => ImageGeneration,
        },
        Some("video_generation") => VideoGeneration,
        None => untyped_expected(id),
        Some(other) => panic!("{id} 的目录类型 {other} 需要补充验收依据"),
    }
}

#[test]
fn bundled_database_classifies_every_entry() {
    let snapshot = Snapshot::new(model_database::validate(BUNDLED).unwrap(), None, 0);
    let mut total = 0;
    let mut aliases = 0;
    let mut untyped = 0;
    let mut mismatches = Vec::new();
    let mut counts = BTreeMap::new();
    let mut untyped_counts = BTreeMap::new();

    for (id, entry) in snapshot.database.iter().filter(|(id, _)| *id != "_meta") {
        let expected = expected_catalog_kind(id, entry);
        let actual = classify_in_snapshot(&snapshot, id);
        total += 1;
        aliases += usize::from(entry["aliasOf"].is_string());
        let kind = format!("{:?}", actual.kind);
        *counts.entry(kind.clone()).or_insert(0) += 1;
        if entry["modelType"].is_null() {
            untyped += 1;
            *untyped_counts.entry(kind).or_insert(0) += 1;
        }
        if actual.kind != expected
            || !actual.is_known()
            || actual.supports_chat() != (expected == ModelKind::Chat)
        {
            mismatches.push(format!("{id}: 预期 {expected:?}，实际 {actual:?}"));
        }
    }

    if snapshot.version == "2026-12-03.1" {
        assert_eq!((total, aliases, untyped), (3017, 980, 318));
    } else if snapshot.version == "2026-12-22.1" {
        assert_eq!((total, aliases, untyped), (3093, 1001, 318));
    }
    eprintln!("{} · {total} 条 · {aliases} 个别名 · {untyped} 条缺类型\n全部 {counts:?}\n缺类型 {untyped_counts:?}", snapshot.version);
    assert!(
        mismatches.is_empty(),
        "{}\n{}",
        snapshot.version,
        mismatches.join("\n")
    );
}

#[test]
fn preserves_operation_and_chat_protocol_hints_on_aliases_and_versions() {
    let snapshot = Snapshot::new(model_database::validate(BUNDLED).unwrap(), None, 0);
    for (id, kind, hint) in [
        (
            "gpt-6.2-sol",
            ModelKind::Chat,
            Some(ProviderApiFormat::OpenAiResponses),
        ),
        (
            "deepseek-v4.1-flash-1214",
            ModelKind::Chat,
            Some(ProviderApiFormat::OpenAiResponses),
        ),
        (
            "deepseek-ai/DeepSeek-R1-0528",
            ModelKind::Chat,
            Some(ProviderApiFormat::OpenAiResponses),
        ),
        (
            "deepseek-reasoner",
            ModelKind::Chat,
            Some(ProviderApiFormat::OpenAiResponses),
        ),
        ("deepseek-ocr-2", ModelKind::Ocr, None),
        ("deepseek-coder-v2-base", ModelKind::Completion, None),
        ("deepseek-v4.1-flash-0231", ModelKind::Unknown, None),
        ("private-unknown-1214", ModelKind::Unknown, None),
        (
            "models/CLAUDE-SONNET-4-6-20261225",
            ModelKind::Chat,
            Some(ProviderApiFormat::AnthropicMessages),
        ),
        (
            "google/gemini-3.1-pro",
            ModelKind::Chat,
            Some(ProviderApiFormat::Gemini),
        ),
        (
            "gpt-5-pro-2025-10-06",
            ModelKind::Chat,
            Some(ProviderApiFormat::OpenAiResponses),
        ),
        (
            "grok-4.20-multi-agent",
            ModelKind::Chat,
            Some(ProviderApiFormat::XaiResponses),
        ),
        (
            "openai-codex/gpt-6-sol",
            ModelKind::Chat,
            Some(ProviderApiFormat::OpenAiResponses),
        ),
        (
            "gpt-5.3-codex-spark",
            ModelKind::Chat,
            Some(ProviderApiFormat::OpenAiResponses),
        ),
        (
            "accounts/fireworks/models/flux-kontext-pro",
            ModelKind::ImageEdit,
            None,
        ),
        (
            "google/gemini-3.1-flash-image",
            ModelKind::ImageGeneration,
            None,
        ),
        ("qwen3-asr-flash", ModelKind::AudioTranscription, None),
        (
            "gpt-4o-mini-audio-preview-2024-12-17",
            ModelKind::Chat,
            None,
        ),
        ("gemini-3.1-flash-live-preview", ModelKind::Realtime, None),
        ("custom/bge-reranker-v3", ModelKind::Rerank, None),
        ("provider/private-opaque", ModelKind::Unknown, None),
        ("gpt-5.99-special", ModelKind::Unknown, None),
        ("service-gpt-4o-deployment", ModelKind::Unknown, None),
        ("_meta", ModelKind::Unknown, None),
    ] {
        let purpose = classify_in_snapshot(&snapshot, id);
        assert_eq!(
            (purpose.kind, purpose.protocol_hint()),
            (kind, hint),
            "{id}"
        );
    }
    let claude = classify_in_snapshot(&snapshot, "claude-sonnet-4.6");
    assert!(claude.reasoning && claude.multimodal);
    assert!(!classify_in_snapshot(&snapshot, "text-embedding-3-small").supports_chat());
}

#[test]
fn follows_installed_snapshots_and_local_overrides_through_aliases() {
    let catalog = |revision, base| {
        json!({
        "_meta": {"schemaVersion": 1, "version": revision},
        "base-2.1": {"displayName": "Base", "contextWindow": 100, "capabilities": {}, "modelType": base},
        "alias": {"displayName": "Alias", "contextWindow": 100, "capabilities": {}, "modelType": "chat", "aliasOf": "base-2.1"},
        "cycle-a": {"displayName": "Cycle A", "contextWindow": 0, "capabilities": {}, "aliasOf": "cycle-b"},
        "cycle-b": {"displayName": "Cycle B", "contextWindow": 0, "capabilities": {}, "aliasOf": "cycle-a"}
    }).to_string()
    };
    let dir = tempfile::tempdir().unwrap();
    let store = DatabaseStore::load(&catalog("2026-12-03.1", "chat"), Some(dir.path()));
    let old = store.snapshot();
    assert!(classify_in_snapshot(&old, "Alias").supports_chat());
    assert!(!classify_in_snapshot(&old, "cycle-a").is_known());

    let next = store
        .install(&catalog("2026-12-03.2", "video_generation"), dir.path())
        .unwrap();
    assert_eq!(
        classify_in_snapshot(&next, "alias").kind,
        ModelKind::VideoGeneration
    );
    assert!(classify_in_snapshot(&old, "alias").supports_chat());

    std::fs::write(
        dir.path().join(USER_FILE),
        r#"{"base-2.1":{"modelType":"embedding"},"alias":{"aliasOf":null,"modelType":"rerank"}}"#,
    )
    .unwrap();
    let updated = store
        .install(&catalog("2026-12-03.3", "video_generation"), dir.path())
        .unwrap();
    assert_eq!(
        classify_in_snapshot(&updated, "models/BASE-2-1-20261225").kind,
        ModelKind::Embedding
    );
    assert_eq!(
        classify_in_snapshot(&updated, "alias").kind,
        ModelKind::Rerank
    );
    assert!(!classify_in_snapshot(&updated, "base-2-9-20261225").is_known());
}
