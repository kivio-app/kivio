//! Host runtime transaction, persistence, and post-commit side-effect orchestration for settings.
use crate::host::{AppHandle, Emitter, Manager};
use crate::settings::{
    decode_stored_settings, external_cli_agents_changed, read_settings_bytes,
    read_settings_document, sanitize_settings, settings_for_persistence,
    validate_settings_schema_version, validate_stored_schema, write_settings_document, Settings,
    SettingsChangedEvent, SettingsError, SettingsSnapshot, SettingsVersion, SETTINGS_CHANGED_EVENT,
    SETTINGS_STORE,
};
use crate::state::AppState;
use std::path::Path;

pub(crate) fn settings_snapshot(state: &AppState) -> SettingsSnapshot {
    // Writers advance the generation while holding this same write lock, so reading the value
    // and generation under a read guard produces one coherent snapshot.
    let settings = state.settings_read();
    let revision = state.settings_revision();
    SettingsSnapshot {
        settings: settings.clone(),
        version: state.settings_version_at(revision),
    }
}

fn commit_settings_with(
    state: &AppState,
    expected_version: SettingsVersion,
    next: Settings,
    persist: impl FnOnce(&Settings) -> Result<(), String>,
) -> Result<SettingsSnapshot, SettingsError> {
    state.publish_settings_transaction(
        Some(expected_version),
        |_| {
            crate::network_proxy::validate(&next.network_proxy)?;
            Ok(sanitize_settings(next))
        },
        persist,
    )
}

fn update_settings_with(
    state: &AppState,
    update: impl FnOnce(&mut Settings) -> Result<(), String>,
    persist: impl FnOnce(&Settings) -> Result<(), String>,
) -> Result<SettingsSnapshot, SettingsError> {
    state.publish_settings_transaction(
        None,
        |current| {
            let mut next = current.clone();
            update(&mut next)?;
            crate::network_proxy::validate(&next.network_proxy)?;
            Ok(sanitize_settings(next))
        },
        persist,
    )
}

/// Canonical in-memory update for headless/runtime paths that intentionally have no AppHandle.
/// It still participates in the same revisioned serial history as durable settings writes.
pub(crate) fn update_settings_in_memory(
    state: &AppState,
    update: impl FnOnce(&mut Settings) -> Result<(), String>,
) -> Result<SettingsSnapshot, SettingsError> {
    update_settings_with(state, update, |_| Ok(()))
}

fn emit_settings_changed(app: &AppHandle, version: &SettingsVersion) {
    // Notification failure must not roll back a durable commit. Consumers recover by fetching the
    // latest snapshot when their webview is activated; the event intentionally carries no values
    // or credentials.
    let _ = app.emit(
        SETTINGS_CHANGED_EVENT,
        SettingsChangedEvent {
            version: version.clone(),
        },
    );
}

/// Atomically canonicalize, persist, and publish a settings mutation. Every writer that both
/// changes AppState and saves settings must use this interface so disk and memory advance as one
/// serial history.
pub(crate) fn update_settings(
    app: &AppHandle,
    state: &AppState,
    update: impl FnOnce(&mut Settings) -> Result<(), String>,
) -> Result<SettingsSnapshot, SettingsError> {
    let before_proxy = crate::network_proxy::generation();
    let snapshot =
        update_settings_with(state, update, |canonical| persist_settings(app, canonical))?;
    if crate::network_proxy::generation() != before_proxy {
        crate::im::on_network_proxy_changed(app);
    }
    emit_settings_changed(app, &snapshot.version);
    Ok(snapshot)
}

/// Publish a full settings snapshot only if no side writer committed since the client's original
/// read. Callers may safely do asynchronous preparation between [`settings_snapshot`] and this
/// call; the process epoch plus revision rejects both concurrent writes and pre-restart tokens.
pub(crate) fn commit_settings(
    app: &AppHandle,
    state: &AppState,
    expected_version: SettingsVersion,
    next: Settings,
) -> Result<SettingsSnapshot, SettingsError> {
    let before_proxy = crate::network_proxy::generation();
    let snapshot = commit_settings_with(state, expected_version, next, |canonical| {
        persist_settings(app, canonical)
    })?;
    if crate::network_proxy::generation() != before_proxy {
        crate::im::on_network_proxy_changed(app);
    }
    emit_settings_changed(app, &snapshot.version);
    Ok(snapshot)
}

#[derive(Default)]
struct StoredSettings {
    document: serde_json::Map<String, serde_json::Value>,
    decoded: Settings,
    damaged: Option<Vec<u8>>,
}

/// 损坏的文档先留在原处，只有实际覆盖时才备份。读取、版本及迁移错误必须向上传递。
fn read_for_update(path: &Path) -> Result<StoredSettings, String> {
    let Some(bytes) = read_settings_bytes(path)? else {
        return Ok(StoredSettings::default());
    };
    let Ok(serde_json::Value::Object(document)) = serde_json::from_slice(&bytes) else {
        return Ok(StoredSettings {
            damaged: Some(bytes),
            ..Default::default()
        });
    };
    let Some(raw) = document.get("settings") else {
        return Ok(StoredSettings {
            document,
            ..Default::default()
        });
    };
    validate_stored_schema(raw)?;
    let (decoded, damaged) = if !raw.is_object() {
        (Settings::default(), Some(bytes))
    } else if let Ok(settings) = serde_json::from_value(raw.clone()) {
        (settings, None)
    } else {
        (decode_stored_settings(raw.clone())?, Some(bytes))
    };
    Ok(StoredSettings {
        document,
        decoded,
        damaged,
    })
}

fn preserve_damaged_settings(path: &Path, damaged: Option<&[u8]>) -> Result<(), String> {
    if let Some(bytes) = damaged {
        let backup =
            path.with_file_name(format!("settings-recovery-{}.json", uuid::Uuid::new_v4()));
        kivio_host_core::storage::write_private_bytes(&backup, bytes, "settings recovery")?;
        eprintln!(
            "[settings] preserved incompatible settings at {}",
            backup.display()
        );
    }
    Ok(())
}

pub fn persist_settings(app: &AppHandle, settings: &Settings) -> Result<(), String> {
    validate_settings_schema_version(settings)?;
    let (canonical, to_persist) = settings_for_persistence(settings);
    let path = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join(SETTINGS_STORE);
    let StoredSettings {
        document: mut next,
        decoded,
        damaged,
    } = read_for_update(&path)?;
    preserve_damaged_settings(&path, damaged.as_deref())?;
    let previous_settings = sanitize_settings(decoded);
    next.insert(
        "settings".into(),
        serde_json::to_value(&to_persist).map_err(|e| e.to_string())?,
    );
    let external_agents_changed = external_cli_agents_changed(&previous_settings, &canonical);
    crate::external_agents::provider_profile::retry_profile_recovery()?;
    let _resource = if external_agents_changed {
        Some(
            crate::external_agents::session::live::ResourceLease::acquire(
                crate::external_agents::provider_profile::settings_resource_keys(
                    &previous_settings,
                    &canonical,
                ),
                true,
            )?,
        )
    } else {
        None
    };
    let _launch_update =
        crate::external_agents::overrides::begin_launch_update(&previous_settings, &canonical);
    let result = if external_agents_changed {
        crate::external_agents::session::live::MAINTENANCE_OWNER.sync_scope(
            _resource.as_ref().expect("profile resource").clone(),
            || {
                crate::external_agents::provider_profile::persist_with_profiles(
                    &previous_settings,
                    &canonical,
                    || write_settings_document(&path, &next),
                )
            },
        )
    } else {
        write_settings_document(&path, &next)
    };
    result?;
    crate::external_agents::overrides::sync_from_settings(&canonical);

    // Only CLI configuration changes invalidate discovery; unrelated preferences keep the cache warm.
    if external_agents_changed {
        if let Some(state) = app.try_state::<AppState>() {
            state
                .external_discovery()
                .clear_all_external_agent_models_cache();
            state.external_discovery().clear_detected_agents_cache();
        }
    }
    Ok(())
}

/// 只有数据目录的写入者可以发布新生成的连接 ID。失败时中止启动，避免让会话保存临时 ID。
/// 只修补来源字段，不能在启动时用已清洗的默认值覆盖旧文档的未知字段或不兼容段落。
pub(crate) fn load_owned_settings(
    app: &AppHandle,
    check_owner: impl Fn() -> Result<(), String>,
) -> Result<Settings, String> {
    check_owner()?;
    let path = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join(SETTINGS_STORE);
    let StoredSettings {
        mut document,
        decoded,
        damaged,
    } = read_for_update(&path)?;
    let Some(serde_json::Value::Object(raw)) = document.get_mut("settings") else {
        return Ok(sanitize_settings(decoded));
    };
    // 只移除已成功解析的迁移来源；新旧字段混存的文档也不能在删空供应商时复活旧 Key。
    let mut changed = false;
    if decoded.openai.is_some() {
        raw.remove("openai");
        changed = true;
    }
    if decoded.screenshot_translation.openai.is_some() {
        if let Some(screenshot) = raw
            .get_mut("screenshotTranslation")
            .and_then(serde_json::Value::as_object_mut)
        {
            screenshot.remove("openai");
            changed = true;
        }
    }
    let canonical = sanitize_settings(decoded);
    if let Some(providers) = raw
        .get_mut("providers")
        .and_then(serde_json::Value::as_array_mut)
        .filter(|items| !items.is_empty())
    {
        for provider in providers {
            let Some(current) = canonical
                .providers
                .iter()
                .find(|p| provider["id"].as_str() == Some(&p.id))
            else {
                continue;
            };
            if current.connections.is_empty() || current.request.oauth.is_some() {
                continue;
            }
            if let Some(rows) = provider
                .get_mut("connections")
                .and_then(serde_json::Value::as_array_mut)
                .filter(|rows| !rows.is_empty())
            {
                if rows.len() != current.connections.len() {
                    return Err("Connection migration mismatch".into());
                }
                for (row, source) in rows.iter_mut().zip(&current.connections) {
                    if row["id"].as_str() != Some(&source.id) {
                        row.as_object_mut()
                            .ok_or("Invalid connection migration target")?
                            .insert("id".into(), source.id.clone().into());
                        changed = true;
                    }
                }
            } else {
                provider["connections"] =
                    serde_json::to_value(&current.connections).map_err(|e| e.to_string())?;
                changed = true;
            }
        }
    } else if !canonical.providers.is_empty()
        && raw.get("providers").is_none_or(serde_json::Value::is_array)
    {
        // 最旧的翻译与 OCR 配置没有 providers 数组，必须把转换后的来源一起固定下来。
        raw.insert(
            "providers".into(),
            serde_json::to_value(&canonical.providers).map_err(|e| e.to_string())?,
        );
        // 下次启动已有 providers，不再触发旧字段转换。两个用途的引用须和来源一起提交，
        // 否则截图翻译会在重启后继承第一个翻译服务商。保留其他未知配置。
        if canonical.get_provider("default-translator").is_some() {
            raw.insert(
                "translatorProviderId".into(),
                canonical.translator_provider_id.clone().into(),
            );
            raw.insert(
                "translatorModel".into(),
                canonical.translator_model.clone().into(),
            );
        }
        if canonical.get_provider("default-ocr").is_some() {
            let screenshot = &canonical.screenshot_translation;
            let target = raw
                .get_mut("screenshotTranslation")
                .and_then(serde_json::Value::as_object_mut)
                .ok_or("Invalid screenshot translation migration target")?;
            target.insert("providerId".into(), screenshot.provider_id.clone().into());
            target.insert("model".into(), screenshot.model.clone().into());
        }
        changed = true;
    }
    if changed {
        raw.insert(
            "settingsSchemaVersion".into(),
            canonical.settings_schema_version.into(),
        );
        check_owner()?;
        if damaged.is_some() {
            preserve_damaged_settings(&path, damaged.as_deref())?;
            check_owner()?;
        }
        write_settings_document(&path, &document)?;
    }
    Ok(canonical)
}

/// 旧目录迁移只在持锁宿主启动时执行。桌面客户端和普通读取不得触发整目录复制。
pub fn load_settings(app: &AppHandle) -> Settings {
    let settings = app
        .path()
        .app_data_dir()
        .ok()
        .and_then(|root| {
            let path = root.join(SETTINGS_STORE);
            read_settings_document(&path)
                .map_err(|error| eprintln!("[settings] {}: {error}", path.display()))
                .ok()
        })
        .and_then(|mut document| document.remove("settings"))
        .and_then(|value| decode_stored_settings(value).ok())
        .unwrap_or_default();
    sanitize_settings(settings)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::settings::ChatMcpServer;
    use crate::state::test_app_state;

    #[test]
    fn only_an_owner_can_publish_and_reopen_new_connection_ids() {
        let dir = tempfile::tempdir().unwrap();
        let app = AppHandle::new(dir.path().to_path_buf());
        let path = dir.path().join(SETTINGS_STORE);
        let original = serde_json::json!({"outside":"ok","settings":{"settingsSchemaVersion":1,"futureField":123,
            "providers":[{"id":"p","name":"Legacy","baseUrl":"https://example.test/v1","apiKeys":["fixture-a","fixture-b"],"enabledModels":["gpt-4o"],"custom":"unchanged"}]}});
        let bytes = serde_json::to_vec(&original).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        let _read_only = load_settings(&app);
        let first = std::cell::Cell::new(true);
        assert!(load_owned_settings(&app, || if first.replace(false) {
            Ok(())
        } else {
            Err("ownership lost".to_string())
        })
        .is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        let migrated = load_owned_settings(&app, || Ok(())).unwrap();
        let id = &migrated.providers[0].connections[1].id;
        let saved = std::fs::read(&path).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&saved).unwrap();
        assert_eq!(
            value["settings"]["providers"][0]["connections"][1]["id"],
            *id
        );
        assert_eq!(value["settings"]["providers"][0]["custom"], "unchanged");
        assert_eq!(value["settings"]["futureField"], 123);
        assert_eq!(value["outside"], "ok");
        let reopened = load_owned_settings(&app, || Ok(())).unwrap();
        assert_eq!(
            reopened.providers[0]
                .connection_for_model_id("gpt-4o", id)
                .unwrap()
                .api_key,
            "fixture-b"
        );
        assert_eq!(std::fs::read(&path).unwrap(), saved);
    }

    #[test]
    fn oauth_restart_restores_the_original_shared_address_and_independent_key_rows() {
        let dir = tempfile::tempdir().unwrap();
        let app = AppHandle::new(dir.path().to_path_buf());
        let settings: Settings = serde_json::from_value(serde_json::json!({"providers":[{
            "id":"p", "name":"Fixture", "baseUrl":"https://account.invalid",
            "request":{"apiKeyBaseUrl":"https://shared.invalid/v1", "oauth":{"provider":"chatgpt", "credentialId":"fixture"}},
            "connections":[
                {"id":"a", "apiKey":"fixture-a", "baseUrl":"https://independent.invalid/v1", "enabledModels":["gpt-4o"]},
                {"id":"b", "apiKey":"fixture-b", "enabledModels":["gpt-4o"]}
            ]
        }]})).unwrap();
        persist_settings(&app, &settings).unwrap();
        let mut reopened = load_owned_settings(&app, || Ok(())).unwrap();
        let provider = &mut reopened.providers[0];
        assert!(provider.request.oauth.is_some());
        provider.request.oauth = None;
        provider.base_url = provider.request.api_key_base_url.take().unwrap();
        persist_settings(&app, &reopened).unwrap();
        let saved = load_owned_settings(&app, || Ok(())).unwrap();
        let provider = &saved.providers[0];
        assert!(provider.connections[1].base_url.is_none());
        assert_eq!(
            provider
                .resolve_chat_connection("gpt-4o", Some("b"))
                .base_url,
            "https://shared.invalid/v1"
        );
        assert_eq!(
            provider
                .resolve_chat_connection("gpt-4o", Some("a"))
                .base_url,
            "https://independent.invalid/v1"
        );
    }

    #[test]
    fn legacy_translation_and_ocr_keep_independent_sources_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let app = AppHandle::new(dir.path().to_path_buf());
        let path = dir.path().join(SETTINGS_STORE);
        let legacy = serde_json::json!({"settings": {
            "openai": {"apiKey":"fixture-translation", "model":"translate"},
            "screenshotTranslation": {"untouched":true, "openai": {"apiKey":"fixture-ocr", "model":"vision"}}
        }});
        std::fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        let initial = load_owned_settings(&app, || Ok(())).unwrap();
        let saved = std::fs::read(&path).unwrap();
        let mut restored = load_owned_settings(&app, || Ok(())).unwrap();
        assert_eq!(restored.translator_provider_id, "default-translator");
        assert_eq!(restored.translator_model, "translate");
        assert_eq!(restored.screenshot_translation.provider_id, "default-ocr");
        assert_eq!(restored.screenshot_translation.model, "vision");
        for id in ["default-translator", "default-ocr"] {
            assert_eq!(
                initial.get_provider(id).unwrap().connections[0].id,
                restored.get_provider(id).unwrap().connections[0].id
            );
        }
        let raw: serde_json::Value = serde_json::from_slice(&saved).unwrap();
        assert_eq!(raw["settings"]["screenshotTranslation"]["untouched"], true);
        assert!(raw["settings"].get("openai").is_none());
        assert!(raw["settings"]["screenshotTranslation"]
            .get("openai")
            .is_none());
        assert_eq!(std::fs::read(&path).unwrap(), saved);

        // 升级后未保存即重启，再删除所有供应商，旧来源不能重新导入。
        restored.providers.clear();
        persist_settings(&app, &restored).unwrap();
        assert!(load_owned_settings(&app, || Ok(()))
            .unwrap()
            .providers
            .is_empty());
    }

    #[test]
    fn mixed_legacy_fields_cannot_revive_keys_or_replace_an_existing_connection() {
        let dir = tempfile::tempdir().unwrap();
        let app = AppHandle::new(dir.path().to_path_buf());
        let path = dir.path().join(SETTINGS_STORE);
        let mixed = serde_json::json!({"settings": {
            "openai":{"apiKey":"obsolete"}, "screenshotTranslation":{"openai":{"apiKey":"obsolete-ocr"}},
            "providers":[{"id":"p","name":"P","baseUrl":"https://example.test",
                "connections":[{"id":"stable","apiKey":"active","custom":true}]}]
        }});
        std::fs::write(&path, serde_json::to_vec(&mixed).unwrap()).unwrap();
        let mut settings = load_owned_settings(&app, || Ok(())).unwrap();
        assert_eq!(settings.providers[0].connections[0].id, "stable");
        let saved = read_settings_document(&path).unwrap();
        assert_eq!(
            saved["settings"]["providers"],
            mixed["settings"]["providers"]
        );
        assert!(!std::fs::read_to_string(&path).unwrap().contains("obsolete"));
        settings.providers.clear();
        assert!(sanitize_settings(settings).providers.is_empty());
    }

    fn recovery_file(dir: &Path) -> std::path::PathBuf {
        let mut backups = std::fs::read_dir(dir).unwrap().flatten().filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("settings-recovery-")
        });
        let path = backups.next().unwrap().path();
        assert!(backups.next().is_none());
        path
    }

    #[test]
    fn partial_recovery_backs_up_before_migrating_and_rechecks_ownership() {
        let dir = tempfile::tempdir().unwrap();
        let app = AppHandle::new(dir.path().to_path_buf());
        let path = dir.path().join(SETTINGS_STORE);
        let bytes = br#"{ "settings": {"theme":42,"openai":{"apiKey":"fixture"}} }"#;
        std::fs::write(&path, bytes).unwrap();
        let checks = std::cell::Cell::new(0);
        let result = load_owned_settings(&app, || {
            checks.set(checks.get() + 1);
            if checks.get() < 3 {
                Ok(())
            } else {
                Err("ownership lost".into())
            }
        });
        assert!(result.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(std::fs::read(recovery_file(dir.path())).unwrap(), bytes);
    }

    #[test]
    fn damaged_store_starts_and_preserves_exact_bytes_before_first_save() {
        for bytes in [
            "",
            r#"{"settings":"#,
            "[]",
            "null",
            r#"{"settings":42}"#,
            r#"{"settings":{"providers":false,"openai":{"apiKey":"obsolete"},"theme":"dark"}}"#,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let app = AppHandle::new(dir.path().to_path_buf());
            let path = dir.path().join(SETTINGS_STORE);
            std::fs::write(&path, bytes).unwrap();
            let mut settings = load_owned_settings(&app, || Ok(())).unwrap();
            assert!(settings.providers.is_empty());
            if bytes.contains("dark") {
                assert_eq!(settings.theme, "dark");
            }
            assert_eq!(std::fs::read_to_string(&path).unwrap(), bytes);
            settings.theme = "light".into();
            persist_settings(&app, &settings).unwrap();
            assert_eq!(load_owned_settings(&app, || Ok(())).unwrap().theme, "light");
            let backup = recovery_file(dir.path());
            assert_eq!(std::fs::read_to_string(&backup).unwrap(), bytes);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                for file in [&path, &backup] {
                    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
                }
                assert_eq!(
                    dir.path().metadata().unwrap().permissions().mode() & 0o777,
                    0o700
                );
            }
        }
    }

    #[test]
    fn read_errors_are_not_treated_as_damaged_json() {
        let dir = tempfile::tempdir().unwrap();
        let app = AppHandle::new(dir.path().to_path_buf());
        let path = dir.path().join(SETTINGS_STORE);
        std::fs::create_dir(&path).unwrap();
        assert!(load_owned_settings(&app, || Ok(())).is_err());
        assert!(persist_settings(&app, &Settings::default()).is_err());
        assert!(path.is_dir());
    }

    #[test]
    fn future_schema_is_never_replaced_by_migration_or_save() {
        let dir = tempfile::tempdir().unwrap();
        let app = AppHandle::new(dir.path().to_path_buf());
        let path = dir.path().join(SETTINGS_STORE);
        let bytes = br#"{"settings":{"settingsSchemaVersion":999,"untouched":true}}"#;
        std::fs::write(&path, bytes).unwrap();
        assert!(load_owned_settings(&app, || Ok(())).is_err());
        assert!(persist_settings(&app, &Settings::default()).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }

    #[test]
    fn reading_translation_language_migrates_once_and_stays_independent() {
        for (legacy, expected, prompt_language) in [
            ("auto", "zh", "Simplified Chinese"),
            ("ja", "ja", "Japanese"),
            ("zh-Hant", "zh-Hant", "Traditional Chinese"),
            ("es", "es", "Spanish"),
            ("ar", "ar", "Arabic"),
            ("th", "th", "Thai"),
        ] {
            let old: Settings =
                serde_json::from_value(serde_json::json!({"targetLang": legacy})).unwrap();
            let migrated = sanitize_settings(old);
            let mut saved = serde_json::to_value(migrated).unwrap();
            assert_eq!(saved["readingTargetLang"], expected);
            saved["targetLang"] = serde_json::json!("ko");
            let reopened = sanitize_settings(serde_json::from_value(saved).unwrap());
            assert_eq!(
                crate::utils::language_name(&reopened.reading_target_lang),
                prompt_language
            );
            let saved = serde_json::to_value(reopened).unwrap();
            assert_eq!(saved["readingTargetLang"], expected);
            assert_eq!(saved["targetLang"], "ko");
        }
    }

    #[test]
    fn settings_side_write_commits_the_same_canonical_value_that_is_persisted() {
        let state = test_app_state();
        let persisted = RefCell::new(None);

        let committed = update_settings_with(
            &state,
            |settings| {
                settings.chat_tools.servers.push(ChatMcpServer {
                    id: " spaced ".into(),
                    name: " Spaced server ".into(),
                    command: " npx ".into(),
                    args: vec!["  package-name  ".into()],
                    ..Default::default()
                });
                Ok(())
            },
            |canonical| {
                *persisted.borrow_mut() = Some(canonical.clone());
                Ok(())
            },
        )
        .expect("side write should commit");

        let in_memory = state.settings_read().clone();
        let persisted = persisted.into_inner().expect("persist called");
        assert_eq!(committed.settings.chat_tools.servers[0].id, "spaced");
        assert_eq!(committed.settings.chat_tools.servers[0].command, "npx");
        assert_eq!(
            committed.settings.chat_tools.servers[0].args,
            ["package-name"]
        );
        assert_eq!(in_memory.chat_tools.servers[0].id, "spaced");
        assert_eq!(persisted.chat_tools.servers[0].id, "spaced");
    }

    #[test]
    fn settings_reads_remain_available_until_durable_commit() {
        let state = test_app_state();
        let before = settings_snapshot(&state);
        let committed = update_settings_with(
            &state,
            |settings| {
                settings.theme = "light".into();
                Ok(())
            },
            |_| {
                let current = state
                    .try_settings_read()
                    .expect("slow persistence must not block snapshot readers");
                assert_eq!(current.theme, before.settings.theme);
                assert_eq!(state.settings_revision(), before.version.revision);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(settings_snapshot(&state).settings.theme, "light");
        assert_eq!(committed.version.revision, before.version.revision + 1);
    }

    #[test]
    fn failed_settings_persist_does_not_publish_or_advance_the_version() {
        let state = test_app_state();
        let before = settings_snapshot(&state);

        let error = update_settings_with(
            &state,
            |settings| {
                settings.theme = "light".into();
                Ok(())
            },
            |_| Err("disk full".into()),
        )
        .expect_err("a failed durable action must abort the transaction");

        assert!(matches!(error, SettingsError::OperationFailed { .. }));
        let after = settings_snapshot(&state);
        assert_eq!(after.version, before.version);
        assert_eq!(after.settings.theme, before.settings.theme);
    }

    #[test]
    fn settings_change_event_contains_only_the_version() {
        let version = SettingsVersion {
            epoch: "process-epoch".into(),
            revision: 7,
        };
        let payload = serde_json::to_value(SettingsChangedEvent {
            version: version.clone(),
        })
        .expect("event payload should serialize");

        assert_eq!(payload, serde_json::json!({ "version": version }));
        assert!(payload.get("settings").is_none());
    }

    #[test]
    fn settings_conflict_error_has_a_stable_tagged_wire_shape() {
        let expected = SettingsVersion {
            epoch: "old-process".into(),
            revision: 3,
        };
        let actual = SettingsVersion {
            epoch: "new-process".into(),
            revision: 1,
        };
        let payload = serde_json::to_value(SettingsError::version_conflict(
            expected.clone(),
            actual.clone(),
        ))
        .expect("settings errors should serialize");

        assert_eq!(payload["code"], "versionConflict");
        assert_eq!(payload["expectedVersion"], serde_json::json!(expected));
        assert_eq!(payload["actualVersion"], serde_json::json!(actual));
        assert!(payload["message"]
            .as_str()
            .is_some_and(|text| !text.is_empty()));
    }

    #[test]
    fn stale_full_save_cannot_overwrite_a_newer_side_write() {
        let state = test_app_state();
        let full_save = settings_snapshot(&state);
        let persisted = RefCell::new(Settings::default());

        update_settings_with(
            &state,
            |settings| {
                settings.favorite_models = vec!["provider:newer".into()];
                Ok(())
            },
            |canonical| {
                *persisted.borrow_mut() = canonical.clone();
                Ok(())
            },
        )
        .expect("side write should commit first");

        let mut stale = full_save.settings;
        stale.theme = "light".into();
        let error = commit_settings_with(&state, full_save.version, stale, |canonical| {
            *persisted.borrow_mut() = canonical.clone();
            Ok(())
        })
        .expect_err("stale full save must report a conflict");

        assert!(matches!(error, SettingsError::VersionConflict { .. }));
        assert_eq!(
            state.settings_read().favorite_models,
            ["provider:newer"],
            "the newer in-memory side write must survive"
        );
        assert_eq!(
            persisted.borrow().favorite_models,
            ["provider:newer"],
            "the newer persisted side write must survive"
        );
    }

    #[test]
    fn two_full_saves_from_the_same_client_version_cannot_both_commit() {
        let state = test_app_state();
        let first = settings_snapshot(&state);
        let second = first.clone();

        let mut first_settings = first.settings;
        first_settings.theme = "light".into();
        let committed = commit_settings_with(&state, first.version, first_settings, |_| Ok(()))
            .expect("the first full save should commit");

        let mut second_settings = second.settings;
        second_settings.target_lang = "ja".into();
        let error =
            commit_settings_with(&state, second.version.clone(), second_settings, |_| Ok(()))
                .expect_err("the queued stale full save must conflict");

        assert!(matches!(
            error,
            SettingsError::VersionConflict {
                expected_version,
                actual_version,
                ..
            } if expected_version == second.version && actual_version == committed.version
        ));
        assert_eq!(state.settings_read().theme, "light");
        assert_ne!(state.settings_read().target_lang, "ja");
    }

    #[test]
    fn settings_version_rejects_a_snapshot_from_another_process_epoch() {
        let previous_process = test_app_state();
        let restarted_process = test_app_state();
        let foreign = settings_snapshot(&previous_process);
        let current = settings_snapshot(&restarted_process);
        assert_eq!(foreign.version.revision, current.version.revision);
        assert_ne!(foreign.version.epoch, current.version.epoch);

        let error = commit_settings_with(
            &restarted_process,
            foreign.version.clone(),
            foreign.settings,
            |_| Ok(()),
        )
        .expect_err("a previous process snapshot must not be accepted");

        assert!(matches!(
            error,
            SettingsError::VersionConflict {
                expected_version,
                actual_version,
                ..
            } if expected_version == foreign.version && actual_version == current.version
        ));
    }

    #[test]
    fn saving_an_invalid_custom_proxy_is_rejected_and_keeps_the_old_route() {
        let state = crate::state::test_app_state();
        let error = update_settings_in_memory(&state, |settings| {
            settings.network_proxy.mode = crate::network_proxy::MODE_CUSTOM.into();
            settings.network_proxy.url = "127.0.0.1:7890".into();
            Ok(())
        })
        .expect_err("invalid proxy must not save");
        assert!(error.to_string().contains("proxy"), "{error}");
        assert_eq!(
            state.settings_read().network_proxy.mode,
            crate::network_proxy::MODE_SYSTEM
        );

        let saved = update_settings_in_memory(&state, |settings| {
            settings.network_proxy.mode = crate::network_proxy::MODE_CUSTOM.into();
            settings.network_proxy.url = " socks5://127.0.0.1:1080 ".into();
            Ok(())
        })
        .expect("valid proxy saves");
        assert_eq!(saved.settings.network_proxy.url, "socks5://127.0.0.1:1080");
        // Leave the process on the default route for other tests.
        update_settings_in_memory(&state, |settings| {
            settings.network_proxy = Default::default();
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn hidden_retry_settings_use_the_fixed_budget_after_upgrade() {
        use crate::api::effective_retry_attempts;

        assert_eq!(effective_retry_attempts(&Settings::default()), 11);
        for stored in [
            serde_json::json!({"retryEnabled": true, "retryAttempts": 3}),
            serde_json::json!({"retryEnabled": false, "retryAttempts": 6}),
        ] {
            let legacy = decode_stored_settings(stored).unwrap();
            let loaded = sanitize_settings(legacy.clone());
            assert_eq!(effective_retry_attempts(&loaded), 11);

            let (canonical, persisted) = settings_for_persistence(&legacy);
            assert_eq!(effective_retry_attempts(&canonical), 11);
            let reopened =
                decode_stored_settings(serde_json::to_value(persisted).unwrap()).unwrap();
            assert_eq!(effective_retry_attempts(&reopened), 11);
        }
    }

    #[test]
    fn persist_settings_recovers_from_non_object_stored_settings_without_leaking_backups() {
        let dir = tempfile::tempdir().unwrap();
        let app = AppHandle::new(dir.path().to_path_buf());
        let path = dir.path().join(SETTINGS_STORE);
        std::fs::write(&path, r#"{"settings":"corrupt"}"#).unwrap();

        // load_settings falls back to defaults instead of crashing.
        let loaded = load_settings(&app);
        assert_eq!(loaded.theme, Settings::default().theme);

        // First persist must back up the incompatible payload once and repair settings.json.
        let mut updated = loaded;
        updated.theme = "dark".into();
        persist_settings(&app, &updated).expect("persist_settings should recover non-object store");
        assert_eq!(load_settings(&app).theme, "dark");

        let recovery_count = || {
            std::fs::read_dir(dir.path())
                .unwrap()
                .filter_map(Result::ok)
                .filter(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with("settings-recovery-")
                })
                .count()
        };
        assert_eq!(recovery_count(), 1, "expected exactly one recovery backup");

        // Second persist must not create additional recovery backups.
        updated.theme = "light".into();
        persist_settings(&app, &updated).expect("subsequent persist should succeed cleanly");
        assert_eq!(load_settings(&app).theme, "light");
        assert_eq!(
            recovery_count(),
            1,
            "repaired settings.json must not trigger more recovery backups"
        );
    }
}
