pub(crate) mod chat_archive;
pub mod webdav;

#[cfg_attr(feature = "desktop", tauri::command)]
pub(crate) async fn export_chat_backup(
    app: crate::host::AppHandle,
    path: String,
) -> Result<(), String> {
    crate::chat::repository::repository(&app)
        .export_chat_backup(&app, path.into())
        .await
        .map_err(crate::chat::repository::repository_error)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) async fn restore_chat_backup(
    app: crate::host::AppHandle,
    path: String,
    download_id: Option<String>,
) -> Result<(), String> {
    apply_chat_backup(app, path, download_id, false)
        .await
        .map(|_| ())
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) async fn merge_chat_backup(
    app: crate::host::AppHandle,
    path: String,
    download_id: Option<String>,
) -> Result<usize, String> {
    apply_chat_backup(app, path, download_id, true).await
}

#[cfg(feature = "desktop")]
async fn apply_chat_backup(
    app: crate::host::AppHandle,
    path: String,
    download_id: Option<String>,
    merge: bool,
) -> Result<usize, String> {
    use crate::host::Manager;
    let desktop = app.desktop()?;
    let _barrier = crate::chat::repository::repository(&app)
        .acquire_backup_barrier()
        .await;
    if app
        .state::<crate::state::AppState>()
        .chat_runtime()
        .has_running_chats()
    {
        return Err(if merge {
            "请等待聊天完成或停止生成后再导入 / Stop active chats before importing"
        } else {
            "请等待聊天完成或停止生成后再恢复 / Stop active chats before restoring"
        }
        .into());
    }
    let _kb_backup = (!merge)
        .then(crate::chat::knowledge_base::try_lock_for_restore)
        .transpose()?;
    let root = app.path().app_data_dir().map_err(|e| e.to_string())?;
    let download = download_id
        .map(|id| webdav::take_download(&id))
        .transpose()?;
    let (count, restart) = crate::host::async_runtime::spawn_blocking(move || {
        // Keep the source alive through extraction, then remove it before restart.
        let _download = download;
        if merge {
            chat_archive::prepare_merge(&root, Path::new(&path)).map(|count| (count, count > 0))
        } else {
            chat_archive::prepare(&root, Path::new(&path)).map(|()| (0, true))
        }
    })
    .await
    .map_err(|e| e.to_string())??;
    if restart {
        desktop.restart();
    }
    Ok(count)
}

use std::io::{Read, Write};
use std::{fs, path::Path};

const CONFIG_FILES: [&str; 3] = [
    "settings.json",
    "conversations/assistants.json",
    "conversations/sets.json",
];
const MAX_CONFIG_BYTES: u64 = 64 * 1024 * 1024;
/// Version of the portable settings backup envelope shared by JSON and ZIP imports.
pub(crate) const CONFIGURATION_BACKUP_VERSION: u32 = 1;

pub(crate) fn export_configuration(root: &Path, path: &Path) -> Result<(), String> {
    let _catalog = crate::chat::storage::catalog_mutation_lock();
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipWriter::new(temporary.as_file_mut());
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for name in CONFIG_FILES {
        let bytes = match fs::read(root.join(name)) {
            Ok(bytes) => bytes,
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound && name == "settings.json" =>
            {
                serde_json::to_vec(&serde_json::json!({
                    "settings": crate::settings::Settings::default()
                }))
                .map_err(|e| e.to_string())?
            }
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound && name != "settings.json" =>
            {
                if name.ends_with("assistants.json") {
                    b"{\"assistants\":[]}".to_vec()
                } else {
                    b"{\"sets\":[]}".to_vec()
                }
            }
            Err(error) => return Err(error.to_string()),
        };
        archive
            .start_file(name, options)
            .map_err(|e| e.to_string())?;
        archive.write_all(&bytes).map_err(|e| e.to_string())?;
        if name == "settings.json" {
            let document: serde_json::Value =
                serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            let settings =
                serde_json::from_value(document["settings"].clone()).map_err(|e| e.to_string())?;
            let credentials = crate::provider_oauth::export_credentials(&settings)?;
            archive
                .start_file("provider-oauth.json", options)
                .map_err(|e| e.to_string())?;
            serde_json::to_writer(&mut archive, &credentials).map_err(|e| e.to_string())?;
        }
    }
    archive.finish().map_err(|e| e.to_string())?;
    temporary.as_file().sync_all().map_err(|e| e.to_string())?;
    temporary.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) fn read_configuration(path: &Path) -> Result<serde_json::Value, String> {
    let mut file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut signature = [0; 2];
    file.read_exact(&mut signature).map_err(|e| e.to_string())?;
    if signature != *b"PK" {
        let value: serde_json::Value = serde_json::from_reader(
            fs::File::open(path)
                .map_err(|e| e.to_string())?
                .take(MAX_CONFIG_BYTES),
        )
        .map_err(|e| e.to_string())?;
        validate_configuration_envelope(&value)?;
        return Ok(value);
    }
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    let mut remaining = MAX_CONFIG_BYTES;
    let mut read = |name: &str| -> Result<serde_json::Value, String> {
        let entry = archive.by_name(name).map_err(|e| format!("{name}: {e}"))?;
        let mut bytes = Vec::new();
        entry
            .take(remaining + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        remaining = remaining
            .checked_sub(bytes.len() as u64)
            .ok_or("配置备份超过 64 MiB")?;
        serde_json::from_slice(&bytes).map_err(|e| format!("{name}: {e}"))
    };
    let settings_document = read("settings.json")?;
    let settings = settings_document
        .get("settings")
        .cloned()
        .ok_or("settings.json 缺少 settings 字段")?;
    validate_settings_schema_value(&settings)?;
    // Read only fixed entries; archive paths are never extracted onto the filesystem.
    Ok(serde_json::json!({
        "app": "kivio", "type": "settings-backup", "version": CONFIGURATION_BACKUP_VERSION,
        "settings": settings,
        "sets": {
            "assistants": read("conversations/assistants.json")?["assistants"],
            "sets": read("conversations/sets.json")?["sets"],
        },
        "providerOAuth": read("provider-oauth.json")?,
    }))
}

fn validate_configuration_envelope(value: &serde_json::Value) -> Result<(), String> {
    let Some(version) = value.get("version").and_then(serde_json::Value::as_u64) else {
        return Ok(());
    };
    if version > CONFIGURATION_BACKUP_VERSION as u64 {
        return Err(format!(
            "不支持的配置备份版本 {version}；当前版本最高支持 {}，原文件未修改",
            CONFIGURATION_BACKUP_VERSION
        ));
    }
    Ok(())
}

fn validate_settings_schema_value(value: &serde_json::Value) -> Result<(), String> {
    let Some(version) = value
        .get("settingsSchemaVersion")
        .and_then(serde_json::Value::as_u64)
    else {
        return Ok(());
    };
    if version > crate::settings::CURRENT_SETTINGS_SCHEMA_VERSION as u64 {
        return Err(format!(
            "备份包含不支持的 settings schema 版本 {version}；当前版本最高支持 {}，原备份未修改",
            crate::settings::CURRENT_SETTINGS_SCHEMA_VERSION
        ));
    }
    Ok(())
}

pub(crate) fn recover_at_startup(root: &Path) -> Result<(), String> {
    chat_archive::restore_at_startup(root)?;
    if root.exists() {
        return Ok(());
    }
    let name = root
        .file_name()
        .ok_or("Invalid app data directory")?
        .to_string_lossy();
    let rollback = root.with_file_name(format!("{name}.before-restore"));
    if rollback.exists() {
        return fs::rename(rollback, root).map_err(|error| error.to_string());
    }
    if root
        .with_file_name(format!("{name}.restore"))
        .join("app")
        .exists()
    {
        return Err("旧版完全恢复已停用，当前数据目录缺失。请手动找回原数据目录。 / Legacy full restore is disabled and the current data directory is missing. Recover the original data directory manually.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configuration_zip_preserves_files_and_excludes_conversations() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("conversations")).unwrap();
        let settings = serde_json::json!({"settings": crate::settings::Settings::default()});
        let raw = serde_json::to_vec(&settings).unwrap();
        fs::write(root.path().join("settings.json"), &raw).unwrap();
        fs::write(
            root.path().join("conversations/private.json"),
            b"private chat",
        )
        .unwrap();
        let path = root.path().join("backup.zip");
        export_configuration(root.path(), &path).unwrap();
        let mut archive = zip::ZipArchive::new(fs::File::open(&path).unwrap()).unwrap();
        assert_eq!(archive.len(), 4);
        let mut stored = Vec::new();
        archive
            .by_name("settings.json")
            .unwrap()
            .read_to_end(&mut stored)
            .unwrap();
        assert_eq!(stored, raw);
        assert!(archive.by_name("conversations/private.json").is_err());
        let imported = read_configuration(&path).unwrap();
        assert_eq!(imported["settings"], settings["settings"]);
        assert_eq!(imported["sets"]["assistants"], serde_json::json!([]));
        let legacy = root.path().join("legacy.json");
        fs::write(&legacy, serde_json::to_vec(&imported).unwrap()).unwrap();
        assert_eq!(read_configuration(&legacy).unwrap(), imported);
        fs::write(root.path().join("settings.json"), b"broken").unwrap();
        assert!(export_configuration(root.path(), &path).is_err());
        assert_eq!(read_configuration(&path).unwrap(), imported);
    }

    #[test]
    fn configuration_zip_and_separate_usage_copy_preserve_connection_identity() {
        use crate::settings::{settings_for_persistence, write_settings_document, Settings};
        use crate::usage::{UsageLedger, UsageRecord, UsageStatsQuery};
        use kivio_providers::usage::usage_dir_from_app_data;
        use serde_json::json;

        const PROVIDER: &str = "backup-fixture-provider";
        const MODEL: &str = "gpt-4o";
        const CONNECTION_A: &str = "connection-a";
        const CONNECTION_B: &str = "connection-b";
        const KEY_A: &str = "synthetic-backup-key-a";
        const KEY_B: &str = "synthetic-backup-key-b";
        const USAGE_DB: &str = "usage.sqlite3";

        let source = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        let favorite = json!([PROVIDER, CONNECTION_B, MODEL]).to_string();
        let settings: Settings = serde_json::from_value(json!({
            "providers": [{
                "id": PROVIDER, "name": "Backup fixture", "baseUrl": "https://example.test/v1",
                "connections": [
                    {"id": CONNECTION_A, "apiKey": KEY_A, "apiFormat": "openai_chat",
                        "enabled": true, "enabledModels": [MODEL]},
                    {"id": CONNECTION_B, "apiKey": KEY_B, "apiFormat": "openai_responses",
                        "enabled": true, "enabledModels": [MODEL]}
                ]
            }],
            "defaultModels": {"chat": {"providerId": PROVIDER, "model": MODEL, "connectionId": CONNECTION_B}},
            "favoriteModels": [&favorite],
            "favoriteProviders": [PROVIDER]
        }))
        .unwrap();

        // 复用宿主的设置规范化和原子写盘，避免调用外部 CLI 配置恢复。
        let persist = |root: &Path, settings: &Settings| {
            let (_, on_disk) = settings_for_persistence(settings);
            let document = serde_json::Map::from_iter([(
                "settings".into(),
                serde_json::to_value(on_disk).unwrap(),
            )]);
            write_settings_document(&root.join(crate::settings::SETTINGS_STORE), &document)
                .unwrap();
        };
        persist(source.path(), &settings);

        let source_usage = usage_dir_from_app_data(source.path()).unwrap();
        let record: UsageRecord = serde_json::from_value(json!({
            "id": "backup-fixture-usage-b", "createdAt": 1_700_000_000_i64,
            "completedAt": 1_700_000_001_i64, "durationMs": 1000,
            "source": "chat", "operation": "chat", "providerId": PROVIDER,
            "connectionId": CONNECTION_B, "providerName": "Backup fixture",
            "model": MODEL, "apiFormat": "openai_responses", "status": "success",
            "usageSource": "provider_reported", "inputTokens": 12, "outputTokens": 5,
            "totalTokens": 17, "costSource": "unavailable"
        }))
        .unwrap();
        {
            let ledger = UsageLedger::default();
            ledger.append(&source_usage, &record).unwrap();
        }

        let zip_path = source.path().join("configuration.zip");
        export_configuration(source.path(), &zip_path).unwrap();
        let archive = zip::ZipArchive::new(fs::File::open(&zip_path).unwrap()).unwrap();
        assert!(archive.file_names().all(|name| {
            !matches!(
                name.unwrap().rsplit('/').next(),
                Some("usage.sqlite3" | "usage.sqlite3-wal" | "usage.sqlite3-shm")
            )
        }));
        let imported = read_configuration(&zip_path).unwrap();
        let imported_settings: Settings =
            serde_json::from_value(imported["settings"].clone()).unwrap();
        persist(target.path(), &imported_settings);

        let app = crate::host::AppHandle::new(target.path().to_path_buf());
        let restored = crate::state::load_settings(&app);
        let provider = restored.get_provider(PROVIDER).unwrap();
        assert_eq!(provider.connections.len(), 2);
        assert_eq!(provider.connections[0].id, CONNECTION_A);
        assert_eq!(provider.connections[0].api_key, KEY_A);
        assert_eq!(provider.connections[1].id, CONNECTION_B);
        assert_eq!(provider.connections[1].api_key, KEY_B);
        let selected = &restored.default_models.chat;
        assert_eq!(selected.provider_id, PROVIDER);
        assert_eq!(selected.model, MODEL);
        assert_eq!(selected.connection_id.as_deref(), Some(CONNECTION_B));
        assert_eq!(restored.favorite_models, [favorite]);
        assert_eq!(restored.favorite_providers, [PROVIDER]);
        let routed = provider
            .resolve_connection_for_model_id(&selected.model, selected.connection_id.as_deref());
        assert!(routed.enabled);
        assert_eq!(routed.preferred_api_key(), Some(KEY_B));
        assert_eq!(routed.api_format, "openai_responses");

        // 源账本关闭后只复制主库，目标使用新账本实例读盘。
        let target_usage = usage_dir_from_app_data(target.path()).unwrap();
        let copied_db = target_usage.join(USAGE_DB);
        assert!(!copied_db.exists());
        fs::copy(source_usage.join(USAGE_DB), &copied_db).unwrap();
        let stats = UsageLedger::default()
            .stats(
                &target_usage,
                UsageStatsQuery {
                    range: "all".into(),
                    ..UsageStatsQuery::default()
                },
            )
            .unwrap();
        assert_eq!(stats.total_logs, 1);
        assert_eq!(stats.logs[0].id, record.id);
        assert_eq!(stats.logs[0].connection_id, selected.connection_id);
        assert_eq!(stats.model_stats.len(), 1);
        let group = &stats.model_stats[0];
        assert_eq!(group.provider_id.as_deref(), Some(PROVIDER));
        assert_eq!(group.model.as_deref(), Some(MODEL));
        assert_eq!(group.connection_id.as_deref(), Some(CONNECTION_B));
        assert_eq!(group.request_count, 1);
        assert_eq!(group.total_tokens, 17);
    }

    #[test]
    fn configuration_json_rejects_unknown_future_version() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("future.json");
        let value = serde_json::json!({
            "app": "kivio",
            "type": "settings-backup",
            "version": CONFIGURATION_BACKUP_VERSION + 1
        });
        fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        let error = read_configuration(&path).unwrap_err();
        assert!(error.contains("不支持的配置备份版本"));
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&fs::read(&path).unwrap()).unwrap(),
            value
        );
    }

    #[test]
    fn configuration_zip_rejects_future_settings_schema_without_modifying_backup() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("future.zip");
        let mut archive = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        archive.start_file("settings.json", options).unwrap();
        serde_json::to_writer(
            &mut archive,
            &serde_json::json!({
                "settings": {
                    "settingsSchemaVersion": crate::settings::CURRENT_SETTINGS_SCHEMA_VERSION + 1
                }
            }),
        )
        .unwrap();
        archive
            .start_file("conversations/assistants.json", options)
            .unwrap();
        archive.write_all(br#"{"assistants":[]}"#).unwrap();
        archive
            .start_file("conversations/sets.json", options)
            .unwrap();
        archive.write_all(br#"{"sets":[]}"#).unwrap();
        archive.start_file("provider-oauth.json", options).unwrap();
        archive.write_all(b"{}").unwrap();
        archive.finish().unwrap();
        let before = fs::read(&path).unwrap();

        let error = read_configuration(&path).unwrap_err();
        assert!(error.contains("不支持的 settings schema 版本"));
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn incomplete_archive_is_rejected_without_extracting_files() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("invalid.zip");
        let mut archive = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        archive
            .start_file("../settings.json", zip::write::SimpleFileOptions::default())
            .unwrap();
        archive.write_all(b"{}").unwrap();
        archive.finish().unwrap();
        assert!(read_configuration(&path).is_err());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn startup_only_rolls_back_missing_current_data_and_is_repeatable() {
        for current in [false, true] {
            for rollback in [false, true] {
                for staged in [false, true] {
                    for ready in [false, true] {
                        let temp = tempfile::tempdir().unwrap();
                        let root = temp.path().join("kivio");
                        let old = temp.path().join("kivio.before-restore");
                        let stage = temp.path().join("kivio.restore");
                        fs::create_dir(&stage).unwrap();
                        fs::write(stage.join("marker"), b"preserve-stage").unwrap();
                        if current {
                            fs::create_dir(&root).unwrap();
                            fs::write(root.join("data"), b"current").unwrap();
                        }
                        if rollback {
                            fs::create_dir(&old).unwrap();
                            fs::write(old.join("data"), b"original").unwrap();
                        }
                        if staged {
                            fs::create_dir(stage.join("app")).unwrap();
                            fs::write(stage.join("app/data"), b"foreign").unwrap();
                        }
                        if ready {
                            fs::write(stage.join("ready.json"), b"true").unwrap();
                        }
                        for _ in 0..2 {
                            let result = recover_at_startup(&root);
                            assert_eq!(result.is_err(), !current && !rollback && staged);
                            assert_eq!(root.exists(), current || rollback);
                            if current || rollback {
                                assert_eq!(
                                    fs::read(root.join("data")).unwrap(),
                                    if current {
                                        b"current".as_slice()
                                    } else {
                                        b"original".as_slice()
                                    }
                                );
                            }
                            assert_eq!(old.exists(), current && rollback);
                            if old.exists() {
                                assert_eq!(fs::read(old.join("data")).unwrap(), b"original");
                            }
                            assert_eq!(fs::read(stage.join("marker")).unwrap(), b"preserve-stage");
                            assert_eq!(stage.join("ready.json").exists(), ready);
                            assert_eq!(stage.join("app").exists(), staged);
                            if staged {
                                assert_eq!(fs::read(stage.join("app/data")).unwrap(), b"foreign");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn fresh_install_stays_missing_until_normal_initialization() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("kivio");
        recover_at_startup(&root).unwrap();
        recover_at_startup(&root).unwrap();
        assert!(!root.exists());
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
    }

    #[test]
    fn legacy_configuration_backup_ignores_removed_fields_and_preserves_user_hotkeys() {
        let temp = tempfile::tempdir().unwrap();
        let mut settings_json = serde_json::to_value(crate::settings::Settings::default()).unwrap();
        let obj = settings_json.as_object_mut().unwrap();
        obj.insert("hotkey".into(), serde_json::json!("CommandOrControl+Alt+T"));
        obj["screenshotTranslation"]["hotkey"] = serde_json::json!("CommandOrControl+Shift+A");
        obj["lens"]["hotkey"] = serde_json::json!("CommandOrControl+Shift+G");
        obj.insert(
            "voice".into(),
            serde_json::json!({
                "channel": "codex",
                "liveProviderId": "p_live",
                "orchestratorProviderId": "p_orch",
                "orchestratorModel": "gpt-4o"
            }),
        );
        obj.insert(
            "desktopPet".into(),
            serde_json::json!({ "enabled": true, "theme": "pixel" }),
        );
        obj.insert(
            "extensions".into(),
            serde_json::json!({ "enabled": ["kivio-study"] }),
        );

        let zip_path = temp.path().join("legacy-config.zip");
        {
            let mut archive = zip::ZipWriter::new(fs::File::create(&zip_path).unwrap());
            let opts = zip::write::SimpleFileOptions::default();
            archive.start_file("settings.json", opts).unwrap();
            serde_json::to_writer(
                &mut archive,
                &serde_json::json!({ "settings": settings_json }),
            )
            .unwrap();
            archive
                .start_file("conversations/assistants.json", opts)
                .unwrap();
            archive.write_all(br#"{"assistants":[]}"#).unwrap();
            archive.start_file("conversations/sets.json", opts).unwrap();
            archive.write_all(br#"{"sets":[]}"#).unwrap();
            archive.start_file("provider-oauth.json", opts).unwrap();
            archive.write_all(b"{}").unwrap();
            // Extra entry from a removed feature must be ignored cleanly.
            archive.start_file("extensions/study.json", opts).unwrap();
            archive.write_all(br#"{"legacy":true}"#).unwrap();
            archive.finish().unwrap();
        }

        let imported = read_configuration(&zip_path).unwrap();
        let parsed: crate::settings::Settings =
            serde_json::from_value(imported["settings"].clone()).unwrap();
        let sanitized = crate::settings::sanitize_settings(parsed);
        assert_eq!(sanitized.hotkey, "CommandOrControl+Alt+T");
        assert_eq!(
            sanitized.screenshot_translation.hotkey,
            "CommandOrControl+Shift+A"
        );
        assert_eq!(sanitized.lens.hotkey, "CommandOrControl+Shift+G");

        let reserialized = serde_json::to_value(&sanitized).unwrap();
        assert!(reserialized.get("voice").is_none());
        assert!(reserialized.get("desktopPet").is_none());
        assert!(reserialized.get("extensions").is_none());
    }
}
