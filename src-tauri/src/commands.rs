use std::collections::HashSet;
use std::path::PathBuf;
#[cfg(feature = "desktop")]
use std::time::Duration;

use crate::host::{AppHandle, Manager, State};
#[cfg(feature = "desktop")]
use arboard::Clipboard;
#[cfg(feature = "desktop")]
use base64::Engine as _;
#[cfg(feature = "desktop")]
use tauri::Manager as _;
#[cfg(feature = "desktop")]
use tauri_plugin_autostart::ManagerExt as _;
#[cfg(feature = "desktop")]
use tauri_plugin_shell::ShellExt;

use crate::api::{
    call_openai_text, effective_retry_attempts, resolve_provider_credentials,
    send_with_failover_scoped, send_with_retry, with_standard_request_timeout,
    ProviderConnectionInput,
};
use crate::prompts::{
    build_translation_prompt, DEFAULT_REPLACE_TRANSLATION_TEMPLATE,
    DEFAULT_SCREENSHOT_TRANSLATION_TEMPLATE, DEFAULT_SELECTED_TEXT_TRANSLATION_TEMPLATE,
    DEFAULT_TRANSLATION_TEMPLATE,
};
use crate::rapidocr;
use crate::settings::{
    default_chat_system_prompt, default_lens_system_prompt, default_question_prompt,
    sanitize_settings, ProviderApiFormat, Settings, SettingsError, SettingsSnapshot,
    SettingsVersion,
};
#[cfg(all(feature = "desktop", target_os = "macos"))]
use crate::shortcuts::{check_accessibility, check_screen_recording_permission};
#[cfg(feature = "desktop")]
use crate::shortcuts::{
    open_chat_settings_window as open_settings_window_impl, register_hotkeys_for_settings,
    restore_runtime_settings, send_paste_shortcut, setup_tray,
};
use crate::state::{commit_settings, settings_snapshot, update_settings, AppState};
use crate::utils::{language_name, resolve_target_lang};
#[cfg(feature = "desktop")]
use crate::windows::get_translator_window;

#[cfg(feature = "desktop")]
pub(crate) fn apply_launch_at_startup(app: &tauri::AppHandle, enabled: bool) -> Result<(), String> {
    if app
        .try_state::<tauri_plugin_autostart::AutoLaunchManager>()
        .is_none()
    {
        return Ok(());
    }
    let auto_launch = app.autolaunch();
    let current = auto_launch.is_enabled().map_err(|e| e.to_string())?;

    if enabled && !current {
        auto_launch.enable().map_err(|e| e.to_string())?;
    } else if !enabled && current {
        auto_launch.disable().map_err(|e| e.to_string())?;
    }

    Ok(())
}

/// Windows owns the effective startup state (including Task Manager overrides).
/// Only an explicit preference change may write it; unrelated saves must not
/// undo the user's OS-level choice. Other platforms retain their existing policy.
#[cfg(any(feature = "desktop", test))]
pub(crate) fn should_apply_launch_at_startup(previous: Option<bool>, enabled: bool) -> bool {
    !cfg!(target_os = "windows") || previous.is_some_and(|previous| previous != enabled)
}

#[cfg(feature = "desktop")]
pub(crate) fn initialize_launch_at_startup(
    host: &AppHandle,
    settings: &mut Settings,
) -> Result<(), String> {
    let Ok(app) = host.desktop() else {
        return Ok(());
    };
    if app
        .try_state::<tauri_plugin_autostart::AutoLaunchManager>()
        .is_none()
    {
        return Ok(());
    }
    if should_apply_launch_at_startup(None, settings.launch_at_startup) {
        return apply_launch_at_startup(app, settings.launch_at_startup);
    }
    let enabled = app.autolaunch().is_enabled().map_err(|e| e.to_string())?;
    if settings.launch_at_startup != enabled {
        settings.launch_at_startup = enabled;
        crate::state::persist_settings(host, settings)?;
    }
    Ok(())
}

/// 获取当前应用设置
#[cfg_attr(feature = "desktop", tauri::command)]
pub(crate) fn get_settings(app: AppHandle, state: State<AppState>) -> SettingsSnapshot {
    crate::plugins::heal_and_persist_disabled_plugin_mcp(&app, &state);
    let mut snapshot = settings_snapshot(&state);
    snapshot.settings = sanitize_settings(snapshot.settings);
    snapshot
}

/// 获取默认提示词模板
/// 返回翻译模板、截图翻译模板，以及 lens 视觉对话用的系统/提问提示词
#[cfg_attr(feature = "desktop", tauri::command)]
pub(crate) fn get_default_prompt_templates() -> serde_json::Value {
    serde_json::json!({
      "translationTemplate": DEFAULT_TRANSLATION_TEMPLATE,
      "screenshotTranslationTemplate": DEFAULT_SCREENSHOT_TRANSLATION_TEMPLATE,
      "selectedTextTranslationTemplate": DEFAULT_SELECTED_TEXT_TRANSLATION_TEMPLATE,
      "replaceTranslationTemplate": DEFAULT_REPLACE_TRANSLATION_TEMPLATE,
      "lensPrompts": {
        "zh": {
          "system": default_lens_system_prompt("zh", true),
          "question": default_question_prompt("zh", true)
        },
        "en": {
          "system": default_lens_system_prompt("en", true),
          "question": default_question_prompt("en", true)
        }
      },
      "chatPrompts": {
        "zh": default_chat_system_prompt(false),
        "en": default_chat_system_prompt(false)
      },
      // Chat has no built-in identity essay; empty preview matches runtime.
      "chatRuntimePrompt": crate::chat::plan::chat_runtime_prompt(),
      "promptOptimizePrompts": {
        "zh": crate::chat::commands::prompt_optimize::default_system_prompt("zh"),
        "en": crate::chat::commands::prompt_optimize::default_system_prompt("en")
      }
    })
}

/// 保存设置
/// 先对传入的设置进行清理（sanitize），然后应用开机自启动、重新注册热键、持久化设置、更新托盘菜单
/// 如果热键注册失败，则回滚运行时设置到之前的状态
#[cfg_attr(feature = "desktop", tauri::command)]
pub(crate) async fn save_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    settings: Settings,
    expected_version: SettingsVersion,
) -> Result<SettingsSnapshot, SettingsError> {
    crate::network_proxy::validate(&settings.network_proxy)?;
    apply_settings(&app, &state, settings, expected_version, true).await
}

/// trim + 去空 + 去重（保序）。
fn dedup_preserve_order(items: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for item in items {
        let trimmed = item.trim().to_string();
        if trimmed.is_empty() {
            continue;
        }
        if seen.insert(trimmed.clone()) {
            out.push(trimmed);
        }
    }
    out
}

/// 轻量持久化收藏模型："providerId:model" 列表。
/// 只更新内存 settings + 写盘，**不**走 apply_settings 的运行时重应用（热键/托盘/自启），
/// 因为收藏切换与这些无关，没必要承担其开销与副作用。
#[cfg_attr(feature = "desktop", tauri::command)]
pub(crate) fn set_favorite_models(
    app: AppHandle,
    state: State<AppState>,
    models: Vec<String>,
) -> Result<SettingsSnapshot, SettingsError> {
    let cleaned = dedup_preserve_order(models);
    update_settings(&app, &state, move |settings| {
        settings.favorite_models = cleaned;
        Ok(())
    })
}

/// 轻量记录已读的重大版本更新弹窗 ID（追加去重，不重跑热键/托盘重注册）。
#[cfg_attr(feature = "desktop", tauri::command)]
pub(crate) fn mark_release_highlights_seen(
    app: AppHandle,
    state: State<AppState>,
    ids: Vec<String>,
) -> Result<SettingsSnapshot, SettingsError> {
    let incoming = dedup_preserve_order(ids);
    update_settings(&app, &state, move |settings| {
        let mut combined = settings.seen_release_highlights.clone();
        combined.extend(incoming);
        settings.seen_release_highlights =
            crate::settings::normalize_release_highlight_ids(combined);
        Ok(())
    })
}

/// 轻量持久化快速翻译卡宽度（拖拽缩放的记忆；高度始终自动不持久化）。
/// 与 set_favorite_models 同理：不走 apply_settings 的热键/托盘重应用。
/// clamp 到 360–720 与设置页一致。
#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) fn set_translate_card_size(
    app: AppHandle,
    state: State<AppState>,
    width: u32,
) -> Result<SettingsSnapshot, SettingsError> {
    let desktop = app.desktop()?;
    let clamped = width.clamp(360, 720);
    let canonical = update_settings(&app, &state, |settings| {
        settings.screenshot_translation.card_width = clamped;
        Ok(())
    })?;
    // 通知可能开着的设置页同步草稿里的宽度，避免其随后 save_settings 用陈旧草稿覆盖掉这次拖拽。
    let _ = tauri::Emitter::emit_to(desktop, "chat", "translate-card-width", clamped);
    Ok(canonical)
}

/// sanitize → 应用运行时（自启/热键/托盘）→ 持久化，失败回滚。save_settings 与 import_settings 共用。
async fn apply_settings(
    app: &AppHandle,
    state: &State<'_, AppState>,
    settings: Settings,
    expected_version: SettingsVersion,
    preserve_oauth: bool,
) -> Result<SettingsSnapshot, SettingsError> {
    // Only one full save may own workspace migration at a time. This async lock deliberately does
    // not cover lightweight writers; their revision bump makes this save fail its final CAS.
    let _full_save = state.begin_settings_save().await;
    let snapshot = settings_snapshot(state);
    if snapshot.version != expected_version {
        return Err(SettingsError::version_conflict(
            expected_version,
            snapshot.version,
        ));
    }
    let previous_settings = snapshot.settings.clone();
    let mut sanitized = sanitize_settings(settings);
    if preserve_oauth {
        crate::mcp::manager::preserve_live_oauth(&mut sanitized, &previous_settings);
    }
    crate::external_agents::provider_profile::retry_profile_recovery()?;
    let profile_agents =
        crate::external_agents::provider_profile::changed_agents(&previous_settings, &sanitized);
    let profile_keys = crate::external_agents::provider_profile::settings_resource_keys(
        &previous_settings,
        &sanitized,
    );
    let profile_lease = state
        .external_live_sessions()
        .prepare_settings_change(&profile_agents, profile_keys)
        .await?;
    #[cfg(feature = "desktop")]
    if let Ok(desktop) = app.desktop() {
        if should_apply_launch_at_startup(
            Some(previous_settings.launch_at_startup),
            sanitized.launch_at_startup,
        ) {
            apply_launch_at_startup(desktop, sanitized.launch_at_startup)?;
        }
        if crate::settings::hotkey_bindings_changed(&previous_settings, &sanitized) {
            if let Err(err) = register_hotkeys_for_settings(desktop, &sanitized) {
                // 热键被系统/其他应用占用不该阻断保存——能注册的已注册,失败的作为警告推给前端,
                // 设置照常落盘(否则用户连"删掉这个冲突热键"的改动都存不下)。
                let _ = crate::host::Emitter::emit(app, "hotkey-warning", err);
            }
        }
    }
    let old_working_directory = previous_settings
        .chat_tools
        .native_tools
        .working_directory
        .clone();
    let new_working_directory = sanitized.chat_tools.native_tools.working_directory.clone();
    let workspace_root_changed = old_working_directory.trim() != new_working_directory.trim();
    if workspace_root_changed {
        if let Err(err) = crate::chat::storage::migrate_ordinary_conversation_workspaces(
            app,
            &old_working_directory,
            &new_working_directory,
        )
        .await
        {
            #[cfg(feature = "desktop")]
            if let Ok(desktop) = app.desktop() {
                restore_runtime_settings(desktop, state);
            }
            return Err(format!("Failed to migrate conversation workspaces: {err}").into());
        }
    }

    let commit = || commit_settings(app, state, snapshot.version, sanitized);
    let result = match profile_lease.as_ref() {
        Some(lease) => crate::external_agents::session::live::MAINTENANCE_OWNER
            .sync_scope(lease.clone(), commit),
        None => commit(),
    };
    let committed = match result {
        Ok(committed) => committed,
        Err(err) => {
            eprintln!("Failed to save settings: {err}");
            if workspace_root_changed {
                // A conflicting writer may itself have changed the configured workspace. Roll
                // toward the value that actually won the commit, not this stale save's snapshot.
                let committed_working_directory = state
                    .settings_read()
                    .chat_tools
                    .native_tools
                    .working_directory
                    .clone();
                if let Err(rollback_err) =
                    crate::chat::storage::migrate_ordinary_conversation_workspaces(
                        app,
                        &new_working_directory,
                        &committed_working_directory,
                    )
                    .await
                {
                    eprintln!(
                        "Failed to roll back conversation workspace migration: {rollback_err}"
                    );
                }
            }
            #[cfg(feature = "desktop")]
            if let Ok(desktop) = app.desktop() {
                restore_runtime_settings(desktop, state);
            }
            return Err(err);
        }
    };

    drop(profile_lease);

    // Disconnect live MCP sessions for servers that were disabled, removed, or turned off globally.
    if !committed.settings.chat_tools.enabled && previous_settings.chat_tools.enabled {
        let manager = state.mcp_manager();
        for server in &previous_settings.chat_tools.servers {
            manager.mcp_reload_server(Some(app), &server.id).await;
        }
    } else {
        let next_enabled: std::collections::HashSet<&str> = committed
            .settings
            .chat_tools
            .servers
            .iter()
            .filter(|server| server.enabled)
            .map(|server| server.id.as_str())
            .collect();
        let to_disconnect: Vec<String> = previous_settings
            .chat_tools
            .servers
            .iter()
            .filter(|server| !next_enabled.contains(server.id.as_str()))
            .map(|server| server.id.clone())
            .collect();
        if !to_disconnect.is_empty() {
            let manager = state.mcp_manager();
            for server_id in to_disconnect {
                manager.mcp_reload_server(Some(app), &server_id).await;
            }
        }
    }

    #[cfg(feature = "desktop")]
    if let Ok(desktop) = app.desktop() {
        if previous_settings.keep_chat_window_alive
            && !committed.settings.keep_chat_window_alive
            && !app
                .try_state::<std::sync::Arc<crate::remote_web::RemoteWebGateway>>()
                .is_some_and(|gateway| gateway.is_running())
        {
            crate::shortcuts::destroy_hidden_chat_window(desktop);
        }

        if previous_settings.settings_language != committed.settings.settings_language
            || desktop.tray_by_id("main").is_none()
        {
            if let Err(err) = setup_tray(desktop) {
                eprintln!("Failed to update tray: {err}");
            }
        }
    }
    Ok(committed)
}

/// 设置备份文件格式版本。结构变化不兼容时递增。
const SETTINGS_BACKUP_VERSION: u32 = crate::backup::CONFIGURATION_BACKUP_VERSION;

/// Backup files carry data, never implicit authorization to start foreign processes.
pub(crate) fn prepare_imported_settings(
    settings: &mut Settings,
    trusted: bool,
    local_cli: &std::collections::HashMap<String, crate::settings::ExternalCliAgentConfig>,
) {
    if trusted {
        return;
    }
    settings.chat.external_cli_agents = local_cli.clone();
    for server in &mut settings.chat_tools.servers {
        server.enabled = false;
    }
    for hook in &mut settings.chat_tools.hooks {
        hook.enabled = false;
    }
    settings.chat_tools.approval_policy = "always_confirm".into();
    settings.chat_tools.project_approval_policies.clear();
}
/// Sharing is deliberately separate from a complete local recovery backup. Free-form executable
/// configuration may embed credentials, so omit it together with credential-bearing fields.
fn redact_shared_backup(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(fields) => {
            fields.retain(|key, _| {
                !key.ends_with("ApiKey")
                    && !key.ends_with("ApiKeys")
                    && !matches!(
                        key.as_str(),
                        "apiKey"
                            | "apiKeys"
                            | "accessToken"
                            | "refreshToken"
                            | "clientSecret"
                            | "credentialId"
                            | "providerOAuth"
                            | "playwrightExtensionToken"
                            | "env"
                            | "headers"
                            | "customHeaders"
                            | "script"
                            | "command"
                            | "args"
                            | "systemPrompt"
                            | "prompt"
                            | "customSystemPrompt"
                            | "externalCliAgents"
                            | "authJson"
                            | "configJson"
                            | "configToml"
                    )
            });
            for (key, child) in fields.iter_mut() {
                if key.eq_ignore_ascii_case("url")
                    || key.ends_with("Url")
                    || key.ends_with("Uri")
                    || key.ends_with("Endpoint")
                {
                    if let Some(raw) = child.as_str() {
                        *child = match url::Url::parse(raw) {
                            Ok(mut parsed) => {
                                let _ = parsed.set_username("");
                                let _ = parsed.set_password(None);
                                parsed.set_query(None);
                                parsed.set_fragment(None);
                                serde_json::Value::String(parsed.into())
                            }
                            Err(_) => serde_json::Value::String(String::new()),
                        };
                    }
                }
                redact_shared_backup(child);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                redact_shared_backup(item);
            }
        }
        _ => {}
    }
}

/// 普通备份直接打包配置文件；分享导出保留脱敏 JSON 格式。
#[cfg_attr(feature = "desktop", tauri::command)]
pub(crate) fn export_settings(
    app: AppHandle,
    state: State<AppState>,
    path: String,
    share: Option<bool>,
) -> Result<(), String> {
    let root = app.path().app_data_dir().map_err(|e| e.to_string())?;
    if !share.unwrap_or(false) {
        return crate::backup::export_configuration(&root, std::path::Path::new(&path));
    }
    let settings = sanitize_settings(state.settings_read().clone());
    let sets = crate::chat::storage::set_backup::export_catalog_in(&root)?;
    let mut backup = serde_json::json!({
        "app": "kivio",
        "type": "settings-backup",
        "version": SETTINGS_BACKUP_VERSION,
        "settings": serde_json::to_value(&settings).map_err(|e| e.to_string())?,
        "sets": sets,
        "providerOAuth": {},
    });
    redact_shared_backup(&mut backup);
    let json = serde_json::to_string_pretty(&backup).map_err(|e| e.to_string())?;
    crate::chat::storage::atomic_write(std::path::Path::new(&path), &json, "backup")?;
    Ok(())
}

/// 从备份文件导入设置，覆盖当前全部设置并立即生效（与保存同样走 sanitize/回滚）。
#[cfg_attr(feature = "desktop", tauri::command)]
pub(crate) async fn import_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
    expected_version: SettingsVersion,
    trusted: Option<bool>,
) -> Result<SettingsSnapshot, SettingsError> {
    let value = crate::backup::read_configuration(std::path::Path::new(&path))?;
    if value.get("type").and_then(|v| v.as_str()) != Some("settings-backup") {
        return Err("这不是 Kivio 设置备份文件".into());
    }
    if value.get("app").and_then(|v| v.as_str()) != Some("kivio")
        || value.get("version").and_then(|v| v.as_u64()) != Some(SETTINGS_BACKUP_VERSION as u64)
    {
        return Err("不支持的配置备份格式或版本".into());
    }
    let settings_value = value
        .get("settings")
        .ok_or_else(|| "备份文件缺少 settings 字段".to_string())?;
    let mut settings: Settings = serde_json::from_value(settings_value.clone())
        .map_err(|e| format!("备份内容无法解析: {e}"))?;
    let mut sets: Option<crate::chat::storage::set_backup::SetCatalogBackup> = value
        .get("sets")
        .map(|value| serde_json::from_value(value.clone()))
        .transpose()
        .map_err(|e| format!("集备份无法解析: {e}"))?;
    if let Some(catalog) = &mut sets {
        catalog.validate()?;
    }
    prepare_imported_settings(
        &mut settings,
        trusted.unwrap_or(false),
        &state.settings_read().chat.external_cli_agents,
    );
    // Legacy backups do not contain portable provider OAuth secrets; never trust arbitrary IDs.
    let imported = crate::provider_oauth::import_credentials(
        &mut settings,
        value.get("providerOAuth").unwrap_or(&serde_json::json!({})),
    )?;
    let previous = state.settings_read().clone();
    let snapshot = match apply_settings(&app, &state, settings, expected_version, false).await {
        Ok(snapshot) => snapshot,
        Err(error) => {
            crate::provider_oauth::discard_imported_credentials(&imported);
            return Err(error);
        }
    };
    if let Some(sets) = sets {
        let root = app.path().app_data_dir().map_err(|e| e.to_string())?;
        if let Err(error) = crate::chat::storage::set_backup::import_catalog_in(&root, sets) {
            apply_settings(&app, &state, previous, snapshot.version, false)
                .await
                .map_err(|rollback| format!("集恢复失败：{error}；设置回滚失败：{rollback}"))?;
            crate::provider_oauth::discard_imported_credentials(&imported);
            return Err(error.into());
        }
    }
    Ok(snapshot)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) fn open_settings_window(app: tauri::AppHandle) -> Result<(), String> {
    open_settings_window_impl(&app)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) fn close_translator_window(app: tauri::AppHandle, _state: State<'_, AppState>) {
    if let Some(window) = get_translator_window(&app) {
        #[cfg(target_os = "macos")]
        {
            crate::windows::destroy_overlay_window(&window);
            crate::windows::restore_previous_frontmost_app(
                &app,
                _state.frontmost_apps().translator(),
            );
        }
        #[cfg(not(target_os = "macos"))]
        let _ = window.close();
    }
}

/// 输入翻译浮窗展示实际目标语言，复用翻译请求的同一解析规则。
#[cfg_attr(feature = "desktop", tauri::command)]
pub(crate) fn resolve_translation_target_lang(state: State<'_, AppState>, text: String) -> String {
    resolve_target_lang(&state.settings_read().target_lang, text.trim())
}

/// 翻译文本命令
/// 根据设置中的翻译供应商和模型进行翻译；OAuth 模式仍需先登录
#[cfg_attr(feature = "desktop", tauri::command)]
pub(crate) async fn translate_text(
    state: State<'_, AppState>,
    text: String,
) -> Result<String, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok("".to_string());
    }

    let settings = state.settings_read().clone();
    let provider = settings
        .get_provider(&settings.translator_provider_id)
        .ok_or_else(|| "Translator provider not found".to_string())?
        .resolve_connection_for_model_id(
            &settings.translator_model,
            settings.translator_connection_id.as_deref(),
        );
    if !provider.enabled {
        return Err("所选翻译模型来源不可用，请重新选择".into());
    }

    provider.require_authentication(|| "Please log in to the provider first".to_string())?;
    if settings.translator_model.trim().is_empty() {
        return Err("Please select a model first".to_string());
    }

    let target_lang = resolve_target_lang(&settings.target_lang, trimmed);
    let lang_name = language_name(&target_lang).to_string();
    let prompt =
        build_translation_prompt(trimmed, &lang_name, settings.translator_prompt.as_deref());

    let retry_attempts = effective_retry_attempts(&settings);
    // 主翻译路径默认关思考：reasoning 模型对单句翻译几乎无质量收益但显著拖慢；非 reasoning 模型该字段被忽略
    call_openai_text(
        &state,
        &provider,
        &settings.translator_model,
        prompt,
        retry_attempts,
        crate::api::ThinkingChoice::OFF,
        "translator",
        "translate_text",
    )
    .await
}

/// 提交翻译结果
/// 将翻译后的文本写入剪贴板，隐藏主窗口，如果启用了自动粘贴则发送粘贴快捷键到之前的应用
#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) async fn commit_translation(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    text: String,
) -> Result<(), String> {
    if text.trim().is_empty() {
        return Ok(());
    }

    let auto_paste = state.settings_read().auto_paste;
    let mut clipboard = Clipboard::new().map_err(|e| e.to_string())?;
    clipboard.set_text(text).map_err(|e| e.to_string())?;

    // commit 用下面的 [NSApp hide:] 把前台让回原 App（成熟路径）。先清掉翻译窗的前台快照，
    // 避免后续窗口事件再次驱动焦点交还。
    #[cfg(target_os = "macos")]
    crate::windows::forget_frontmost_app(state.frontmost_apps().translator());

    // macOS 输入翻译窗口被重分类为 KivioOverlayPanel；必须先换回 TaoWindow 再 destroy，
    // 否则 WebKit 清理 contentLayoutRect KVO observer 时会抛 ObjC 异常并让 Rust abort。
    #[cfg(target_os = "macos")]
    if let Some(window) = get_translator_window(&app) {
        crate::windows::destroy_overlay_window(&window);
    }

    // 其他平台没有 macOS TSM/IMK 的销毁问题，保持原有的关闭释放行为。
    #[cfg(not(target_os = "macos"))]
    if let Some(window) = get_translator_window(&app) {
        let _ = window.close();
    }

    // 让前台还给原 App。[NSApp hide:] 是 AppKit，只能主线程调用。
    #[cfg(target_os = "macos")]
    crate::windows::hide_app_guarded(&app);

    if auto_paste {
        // 增加延迟以确保焦点切换完成
        tokio::time::sleep(Duration::from_millis(600)).await;
        send_paste_shortcut();
    }

    Ok(())
}

/// 读取 Rust 端在 lens_request_internal 中暂存的 selection 文本（peek，不清除）。
/// 不能"读一次清一次"：前端 enterSelect 在 React StrictMode（dev 双调）/ 冷挂载 / 复用事件等
/// 情况下可能被调用多次，take 会让第一次取走、随后被 reqId 作废丢弃，第二次拿到空 → 选区丢失。
/// 每次打开 lens 时 lens_request_internal 都会覆盖 pending_selection（有选区写文本、无选区写
/// None），所以读不清除不会产生跨次 stale：当前这次打开读到的始终是这次的值。
#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) fn take_lens_selection(state: State<'_, AppState>) -> Result<String, String> {
    Ok(state.lens().selection().unwrap_or_default())
}

/// 使用系统默认浏览器打开外部链接（仅限 http/https）
#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) fn open_external(app: AppHandle, url: String) -> Result<(), String> {
    app.open_external_url(&url)
}

#[cfg(not(feature = "desktop"))]
pub(crate) fn open_external(_: AppHandle, _: String) -> Result<(), String> {
    Err("Opening a browser requires a desktop session".into())
}

#[cfg(not(feature = "desktop"))]
pub(crate) async fn open_local_file(
    _: AppHandle,
    _: String,
    _: Option<String>,
) -> Result<(), String> {
    Err("Opening a local file requires a desktop session".into())
}

#[cfg(not(feature = "desktop"))]
pub(crate) fn open_html_preview(_: AppHandle, _: String) -> Result<(), String> {
    Err("Opening an HTML preview requires a desktop session".into())
}

/// 模型输出里的本地文件链接**禁止**打开的扩展名。
///
/// 为什么是黑名单而不是白名单：白名单必漏——docx / xlsx / zip / mp4 / py 都是用户会点的正常
/// 文件，漏一个就是「点了没反应」，跟「在 Kivio 里打开」一样是坏的。真正需要挡的只有
/// 「默认处理器会**执行代码**」那一小类，那是可枚举的：`shell().open` 对 `.command` / `.app`
/// / Windows `.bat` 是执行语义，而 href 来自模型输出（不可信输入）。安装器（pkg/msi）一并挡,
/// 它们点一下就进安装流程。
///
/// 没有扩展名的文件也一律拒：类 Unix 下带执行位的裸文件名恰好是最危险的一种。
const EXECUTABLE_LOCAL_EXTENSIONS: &[&str] = &[
    // macOS / 类 Unix：脚本与可执行包
    "command",
    "sh",
    "bash",
    "zsh",
    "csh",
    "ksh",
    "fish",
    "app",
    "scpt",
    "applescript",
    "workflow",
    "terminal",
    "action",
    "jar",
    "py",
    "pyw",
    "rb",
    "pl",
    "php",
    "lua",
    // Windows：默认处理器就是执行
    "exe",
    "com",
    "bat",
    "cmd",
    "ps1",
    "psm1",
    "vbs",
    "vbe",
    "js",
    "jse",
    "wsf",
    "wsh",
    "hta",
    "scr",
    "cpl",
    "dll",
    "reg",
    "lnk",
    "inf",
    // 安装器：点一下就开始装
    "pkg",
    "mpkg",
    "msi",
    "msp",
    "dmg",
    "appx",
    "msix",
];

/// 扩展名闸门：`shell().open` 对这些是执行/安装语义，一律不开。空扩展名同样拒。
fn ensure_openable_extension(path: &std::path::Path) -> Result<(), String> {
    let ext = path
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase())
        .unwrap_or_default();
    if ext.is_empty() || EXECUTABLE_LOCAL_EXTENSIONS.contains(&ext.as_str()) {
        return Err(format!(
            "为安全起见不直接打开这种文件（默认程序可能是执行它）：{}",
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        ));
    }
    Ok(())
}

/// macOS 上以目录形式存在但 `open` 会执行/安装的包扩展名（与 `EXECUTABLE_LOCAL_EXTENSIONS` 一起拦截）。
const EXECUTABLE_BUNDLE_DIR_EXTENSIONS: &[&str] = &[
    "prefpane", "plugin", "kext", "scptd", "bundle", "appex", "xpc", "saver", "wdgt",
];

/// 目录打开闸门：普通文件夹允许用系统文件管理器打开，但拒绝可执行/安装包 bundle（如 `.app`、`.pkg`）。
fn ensure_openable_dir(path: &std::path::Path) -> Result<(), String> {
    let ext = path
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase())
        .unwrap_or_default();
    if !ext.is_empty()
        && (EXECUTABLE_LOCAL_EXTENSIONS.contains(&ext.as_str())
            || EXECUTABLE_BUNDLE_DIR_EXTENSIONS.contains(&ext.as_str()))
    {
        return Err(format!(
            "为安全起见不直接打开这种目录（系统可能将其当作可执行包）：{}",
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        ));
    }
    Ok(())
}

/// `file://` URL / 绝对路径 / 相对路径 → 存在性校验过的本地文件或目录路径（不检查可执行扩展名）。
///
/// `base` 是相对路径的解析基准（会话工作目录）。给不出 base 时相对路径一律拒绝——猜一个
/// base 只会开错文件。给了 base 也要挡住 `../../` 逃逸：href 来自模型输出。
fn resolve_existing_local_path(
    href: &str,
    base: Option<&std::path::Path>,
    allow_dir: bool,
) -> Result<PathBuf, String> {
    let href = href.trim();
    let raw = if href
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file://"))
    {
        // 走 url crate 而不是手撕前缀：`file:///a%20b.html` 这类百分号编码得正确还原。
        url::Url::parse(href)
            .map_err(|e| format!("无法解析 file URL：{e}"))?
            .to_file_path()
            .map_err(|_| "file URL 不是本机路径".to_string())?
    } else {
        PathBuf::from(href)
    };
    let path = if raw.is_absolute() {
        raw
    } else {
        let base = base.ok_or_else(|| "无法定位这个相对路径对应的文件".to_string())?;
        let joined = base.join(&raw);
        // 逃逸检查放在存在性之前：canonicalize 要求目标真在，失败就当不存在处理。
        let real = joined
            .canonicalize()
            .map_err(|_| "文件不存在".to_string())?;
        let base_real = base
            .canonicalize()
            .map_err(|e| format!("无法解析工作目录：{e}"))?;
        if !real.starts_with(&base_real) {
            return Err("链接指向了工作目录之外".to_string());
        }
        real
    };
    if path.is_file() || (allow_dir && path.is_dir()) {
        Ok(path)
    } else {
        Err("文件不存在".to_string())
    }
}

fn resolve_existing_local_file_path(
    href: &str,
    base: Option<&std::path::Path>,
) -> Result<PathBuf, String> {
    resolve_existing_local_path(href, base, false)
}

/// `file://` URL / 绝对路径 / 相对路径 → 允许交给默认程序打开的本地文件路径。
fn local_file_path_from_href(
    href: &str,
    base: Option<&std::path::Path>,
) -> Result<PathBuf, String> {
    let path = resolve_existing_local_file_path(href, base)?;
    ensure_openable_extension(&path)?;
    Ok(path)
}

/// `file://` URL / 绝对路径 / 相对路径 → 允许交给系统打开的本地文件或普通目录。
fn local_open_target_from_href(
    href: &str,
    base: Option<&std::path::Path>,
) -> Result<PathBuf, String> {
    let path = resolve_existing_local_path(href, base, true)?;
    if path.is_dir() {
        ensure_openable_dir(&path)?;
    } else {
        ensure_openable_extension(&path)?;
    }
    Ok(path)
}

async fn resolve_local_file_base(
    app: AppHandle,
    href: &str,
    conversation_id: Option<String>,
) -> Option<PathBuf> {
    let trimmed = href.trim();
    let needs_base = !trimmed
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file://"))
        && !std::path::Path::new(trimmed).is_absolute();
    if !needs_base {
        return None;
    }
    let id = conversation_id
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    crate::dock::dock_resolve_cwd(app, id, None)
        .await
        .ok()
        .map(PathBuf::from)
}

/// 相对路径的基准取 `dock_resolve_cwd`——**与 agent 实际写文件的目录同一个解析器**（右侧
/// Dock 也用它）。CLI 写完文件常给一条 `assets/index.html` 这样的相对链接。
pub(crate) async fn resolve_local_file_link(
    app: AppHandle,
    href: &str,
    conversation_id: Option<String>,
) -> Result<PathBuf, String> {
    let base = resolve_local_file_base(app, href, conversation_id).await;
    local_file_path_from_href(href, base.as_deref())
}

#[cfg(feature = "desktop")]
#[tauri::command]
#[allow(deprecated)]
pub(crate) async fn open_local_file(
    app: AppHandle,
    href: String,
    conversation_id: Option<String>,
) -> Result<(), String> {
    let desktop = app.desktop()?;
    let base = resolve_local_file_base(app.clone(), &href, conversation_id).await;
    let path = local_open_target_from_href(&href, base.as_deref())?;
    if path.is_dir() {
        return crate::dock::fs::open_dir_in_manager(&path);
    }
    let path_str = crate::dock::fs::shell_path_string(&path)?;
    desktop
        .shell()
        .open(path_str, None)
        .map_err(|e| e.to_string())
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) async fn reveal_local_file(
    app: AppHandle,
    path: String,
    conversation_id: Option<String>,
) -> Result<(), String> {
    app.desktop()?;
    let base = resolve_local_file_base(app, &path, conversation_id).await;
    // 在文件管理器中定位不会执行文件，因此不按可执行扩展名拦截脚本、无扩展名文件或目录。
    let path = resolve_existing_local_path(&path, base.as_deref(), true)?;
    crate::dock::fs::reveal_file_in_manager(&path)
}

/// data URL → 临时文件名（只保留 basename，挡住 `../` 与目录分隔符）。
#[cfg(any(feature = "desktop", test))]
fn temp_file_name_from_artifact_name(name: &str) -> String {
    let base = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim()
        .trim_start_matches('.');
    if base.is_empty() {
        // 无名产物：故意不给扩展名 ⇒ 被 `ensure_openable_extension` 拒掉。不知道是什么就别开。
        "file".to_string()
    } else {
        base.to_string()
    }
}

/// 把内存里的 data URL 写成临时文件，再用系统默认程序打开。
///
/// 用于**没有 path 的旧 artifact**（新产物都带 path，走 `chat_open_generated_artifact`）。
/// 替代前端原来的 `window.open(dataUrl)`——那条在 Tauri 里由 webview 自己处理，不会交给
/// 默认程序（表现就是「点了在 Kivio 里打开 / 什么都没发生」）。
///
/// 扩展名同样过 `ensure_openable_extension`：这里是**先落盘再交给默认程序**，一个 `.command`
/// 产物落地就成了可执行文件。
#[cfg(feature = "desktop")]
#[tauri::command]
#[allow(deprecated)]
pub(crate) fn open_data_url_file(
    app: tauri::AppHandle,
    name: String,
    data_url: String,
) -> Result<(), String> {
    let payload = data_url
        .split_once(";base64,")
        .map(|(_, rest)| rest)
        .ok_or_else(|| "只支持 base64 的 data URL".to_string())?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(payload.trim().as_bytes())
        .map_err(|e| format!("data URL 解码失败：{e}"))?;

    let file_name = temp_file_name_from_artifact_name(&name);
    // 每次一个独立子目录：同名产物不会互相覆盖，也不用担心撞到别的临时文件。
    let dir = std::env::temp_dir().join(format!("kivio-artifact-{}", uuid::Uuid::new_v4()));
    let path = dir.join(&file_name);
    ensure_openable_extension(&path)?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建临时目录失败：{e}"))?;
    std::fs::write(&path, bytes).map_err(|e| format!("写临时文件失败：{e}"))?;

    let path_str = path.to_str().ok_or_else(|| "路径不是 UTF-8".to_string())?;
    app.shell().open(path_str, None).map_err(|e| e.to_string())
}

/// 将 Chat 里的 HTML 预览写成临时文件，并用系统默认浏览器打开。
#[cfg(feature = "desktop")]
#[tauri::command]
#[allow(deprecated)]
pub(crate) fn open_html_preview(app: AppHandle, html: String) -> Result<(), String> {
    let app = app.desktop()?;
    let path =
        std::env::temp_dir().join(format!("kivio-html-preview-{}.html", uuid::Uuid::new_v4()));
    std::fs::write(&path, html).map_err(|e| format!("Write HTML preview failed: {e}"))?;
    let path_str = path
        .to_str()
        .ok_or_else(|| "Invalid HTML preview path".to_string())?;
    app.shell().open(path_str, None).map_err(|e| e.to_string())
}

// ===== RapidOCR 离线 OCR 命令 =====
//
// status: 检查 app data 目录里 RapidOCR 文件齐不齐(dylib + det/rec/keys),
// 前端据此决定是否渲染下载按钮。
// install: 顺序下载文件到 app data 目录,~150MB,前端转圈圈等返回。

/// 查询 RapidOCR 模型 + dylib 是否就绪。
/// async + spawn_blocking:validation_state 对未缓存文件做同步 SHA-256(~150MB),
/// 同步 command 会在主线程上执行并冻结 UI(每次启动后首个调用都会全量校验)。
#[cfg_attr(feature = "desktop", tauri::command)]
pub(crate) async fn rapidocr_status(
    state: State<'_, AppState>,
) -> Result<rapidocr::RapidOcrStatus, String> {
    let client = state.rapidocr.clone();
    crate::host::async_runtime::spawn_blocking(move || client.status())
        .await
        .map_err(|e| format!("rapidocr status task failed: {e}"))
}

/// 下载 RapidOCR 包(onnxruntime dylib + PP-OCRv6 medium 模型 + 字典)到 app data 目录。
/// 阻塞到全部完成(成功或失败),前端转圈圈等返回。
#[cfg_attr(feature = "desktop", tauri::command)]
pub(crate) async fn rapidocr_install(
    state: State<'_, AppState>,
    tier: String,
) -> Result<rapidocr::RapidOcrInstallResult, String> {
    let client = state.rapidocr.clone();
    let tier = crate::offline_models::OcrModelTier::parse(&tier);
    Ok(client.install(tier).await)
}

/// 查询替换翻译完整离线包（ONNX Runtime + RapidOCR）的校验状态与实际字节数。
/// async + spawn_blocking:同 rapidocr_status,SHA-256 校验不能占用主线程。
#[cfg_attr(feature = "desktop", tauri::command)]
pub(crate) async fn replace_translation_pack_status(
    state: State<'_, AppState>,
    tier: String,
) -> Result<crate::offline_models::ReplaceTranslationPackStatus, String> {
    let manager = state.offline_models.clone();
    let tier = crate::offline_models::OcrModelTier::parse(&tier);
    crate::host::async_runtime::spawn_blocking(move || manager.replace_translation_status(tier))
        .await
        .map_err(|e| format!("replace translation pack status task failed: {e}"))
}

/// 显式安装替换翻译离线包。替换翻译执行路径本身不会触发任何静默下载。
#[cfg_attr(feature = "desktop", tauri::command)]
pub(crate) async fn replace_translation_pack_install(
    state: State<'_, AppState>,
    tier: String,
) -> Result<crate::offline_models::OfflineModelInstallResult, String> {
    let manager = state.offline_models.clone();
    let tier = crate::offline_models::OcrModelTier::parse(&tier);
    Ok(manager.install_replace_translation(tier).await)
}

/// 生成草稿请求使用的供应商配置。地址或 Key 已变更时，省略的配置使用默认值。
fn effective_request_provider(
    settings: &Settings,
    provider_id: &str,
    input: Option<&ProviderConnectionInput>,
) -> crate::settings::ModelProvider {
    let mut provider = settings
        .get_provider(provider_id)
        .filter(|saved| input.is_none_or(|input| input.matches_saved_source(saved)))
        .cloned()
        .unwrap_or_else(|| crate::settings::ModelProvider {
            id: provider_id.to_string(),
            name: String::new(),
            api_keys: Vec::new(),
            api_key_legacy: None,
            base_url: String::new(),
            available_models: Vec::new(),
            enabled_models: Vec::new(),
            enabled: true,
            api_format: "openai_chat".to_string(),
            model_overrides: Default::default(),
            compress_request_body: false,
            request: Default::default(),
            active_key_index: 0,
            disabled_key_indices: Vec::new(),
            enabled_models_configured: false,
            model_info: Default::default(),
            connections: Vec::new(),
        });
    if let Some(request) = input.and_then(|input| input.request.clone()) {
        provider.request = request;
    }
    if let Some(input) = input.filter(|_| provider.request.oauth.is_some()) {
        provider.base_url = input.base_url.clone();
        if let Some(format) = &input.api_format {
            provider.api_format = format.clone();
        }
    }
    // 设置文件可被手改，前端也可能传来没过校验的草稿，这里按发送前的规则再滤一遍。
    provider
        .request
        .custom_headers
        .retain(crate::provider_request::is_usable_header);
    provider
}

/// 完整的编辑草稿自带地址、协议及密钥（含显式匿名）；绝不按其临时 ID 取已保存的密钥。
fn is_complete_draft(input: &ProviderConnectionInput) -> bool {
    input.api_keys.is_some()
        && !input.base_url.trim().is_empty()
        && input
            .api_format
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
}

fn draft_credentials(
    mut input: Option<ProviderConnectionInput>,
) -> Option<ProviderConnectionInput> {
    if let Some(draft) = input.as_mut().filter(|p| is_complete_draft(p)) {
        draft.connection_id = None;
    }
    input
}

fn validate_connection_input(
    settings: &crate::settings::Settings,
    provider_id: &str,
    input: Option<&ProviderConnectionInput>,
) -> Result<(), String> {
    if input
        .and_then(|input| input.id.as_deref())
        .is_some_and(|id| !id.is_empty() && id != provider_id)
    {
        return Err("Provider ID mismatch".into());
    }
    if input.is_some_and(is_complete_draft) {
        return Ok(());
    }
    let Some(connection_id) = input.and_then(|value| value.connection_id.as_deref()) else {
        return Ok(());
    };
    let provider = settings
        .get_provider(provider_id)
        .ok_or_else(|| "Provider not found".to_string())?;
    if provider.connection_by_id(connection_id).is_none() {
        return Err(format!(
            "Provider connection '{connection_id}' not found or disabled"
        ));
    }
    Ok(())
}

fn resolve_api_format(
    provider: &crate::settings::ModelProvider,
    input: Option<&ProviderConnectionInput>,
    base_url: &str,
) -> ProviderApiFormat {
    let saved_connection = input
        .and_then(|input| input.connection_id.as_deref())
        .and_then(|id| provider.connection_by_id(id));
    let saved_connection = if input.is_none() && provider.request.oauth.is_none() {
        provider.connections.iter().find(|c| c.enabled)
    } else {
        saved_connection
    };
    let raw = input
        .and_then(|input| input.api_format.as_deref())
        .or_else(|| saved_connection.map(|connection| connection.api_format.as_str()))
        .unwrap_or(&provider.api_format);
    let model = input
        .and_then(|input| input.model.as_deref())
        .map(str::trim)
        .filter(|model| !model.is_empty());
    let Some(model) = model.filter(|_| raw.trim().eq_ignore_ascii_case("auto")) else {
        return ProviderApiFormat::resolve(raw, base_url, model);
    };

    let mut source = saved_connection.cloned().unwrap_or_default();
    if provider.connections.is_empty() {
        source.model_info = provider.model_info.clone();
    }
    source.api_format = "auto".into();
    source.base_url = Some(base_url.to_owned());
    if let Some(input) = input {
        // 目录刷新和连接测试都可能先于保存，不能拿其他连接的历史协议覆盖草稿。
        let info = source.model_info.entry(model.to_owned()).or_default();
        let verified = input
            .verified_protocol
            .clone()
            .or_else(|| info.verified_protocol.take());
        if let Some(protocols) = input.advertised_protocols.clone() {
            *info =
                crate::settings::ModelInfo::for_catalog_endpoint(model, Some(protocols), base_url);
        }
        info.verified_protocol = verified;
    }
    provider
        .for_connection_with_model(&source, Some(model))
        .api_format_kind()
}

/// 从 `/models` JSON 抽出模型 id。
/// OpenAI / Anthropic / Responses：`data[].id`（或 `data[]` 字符串）。
/// Gemini 原生 ListModels：`models[].name`，形如 `models/gemini-2.5-flash`。
fn parse_model_list_ids(
    value: &serde_json::Value,
    required_endpoint: Option<&str>,
) -> Result<Vec<String>, String> {
    if let Some(msg) = models_api_error_message(value) {
        return Err(format!("Models API error: {msg}"));
    }

    let items = value
        .get("data")
        .and_then(|v| v.as_array())
        .or_else(|| value.get("models").and_then(|v| v.as_array()))
        .or_else(|| value.as_array())
        .ok_or_else(|| {
            "Invalid response format: expected a 'data' or 'models' array".to_string()
        })?;

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        if let Some(endpoint) = required_endpoint {
            let supports_endpoint =
                item["supported_endpoints"]
                    .as_array()
                    .is_some_and(|endpoints| {
                        endpoints
                            .iter()
                            .any(|value| value.as_str() == Some(endpoint))
                    });
            if !supports_endpoint {
                continue;
            }
        }
        let Some(id) = model_item_id(item) else {
            continue;
        };
        if seen.insert(id.clone()) {
            out.push(id);
        }
    }
    Ok(out)
}

fn models_api_error_message(value: &serde_json::Value) -> Option<String> {
    let err = value.get("error")?;
    err.as_str()
        .map(str::to_string)
        .or_else(|| {
            err.get("message")
                .and_then(|m| m.as_str())
                .map(str::to_string)
        })
        .filter(|msg| !msg.trim().is_empty())
}

fn model_item_id(item: &serde_json::Value) -> Option<String> {
    if let Some(s) = item.as_str() {
        return normalize_listed_model_id(s);
    }
    item.get("id")
        .and_then(|v| v.as_str())
        .or_else(|| item.get("name").and_then(|v| v.as_str()))
        .and_then(normalize_listed_model_id)
}

fn normalize_listed_model_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Gemini ListModels 的 `name` 是 `models/gemini-2.5-flash`；对话 URL 会再拼一层
    // `/models/`，这里去掉前缀，和 generateContent 路径去重保持同一口径。
    let stripped = trimmed.strip_prefix("models/").unwrap_or(trimmed).trim();
    if stripped.is_empty() {
        None
    } else {
        Some(stripped.to_string())
    }
}

/// 不用聊天能力预过滤管理目录。按原始 ID 保存该端点明确声明的协议，空列表代表只提供专用操作。
fn advertised_protocols(item: &serde_json::Value) -> Option<Vec<String>> {
    if let Some(methods) = item["supportedGenerationMethods"].as_array() {
        return Some(
            if methods.iter().any(|method| {
                matches!(
                    method.as_str(),
                    Some("generateContent" | "streamGenerateContent")
                )
            }) {
                vec!["gemini".into()]
            } else {
                Vec::new()
            },
        );
    }
    let endpoints = item["supported_endpoints"].as_array()?;
    let mut formats = Vec::new();
    for endpoint in endpoints.iter().filter_map(|e| e.as_str()) {
        let format = match endpoint.trim_end_matches('/') {
            "/chat/completions" | "/v1/chat/completions" => "openai_chat",
            "/responses" | "/v1/responses" => "openai_responses",
            "/messages" | "/v1/messages" => "anthropic_messages",
            "generateContent" | "streamGenerateContent" => "gemini",
            _ => continue,
        };
        if !formats.iter().any(|f| f == format) {
            formats.push(format.to_owned());
        }
    }
    Some(formats)
}

fn catalog_model_info(
    base_url: &str,
    ids: &[String],
    items: &[serde_json::Value],
) -> std::collections::HashMap<String, crate::settings::ModelInfo> {
    let mut protocols: std::collections::HashMap<_, _> = items
        .iter()
        .filter_map(|item| Some((model_item_id(item)?, advertised_protocols(item)?)))
        .collect();
    ids.iter()
        .map(|id| {
            (
                id.clone(),
                crate::settings::ModelInfo::for_catalog_endpoint(
                    id,
                    protocols.remove(id),
                    base_url,
                ),
            )
        })
        .collect()
}

#[cfg_attr(feature = "desktop", tauri::command)]
pub(crate) async fn fetch_models(
    state: State<'_, AppState>,
    provider_id: String,
    provider: Option<ProviderConnectionInput>,
    include_capabilities: Option<bool>,
) -> Result<serde_json::Value, String> {
    fetch_models_with_state(state.inner(), provider_id, provider, include_capabilities).await
}

async fn fetch_models_with_state(
    state: &AppState,
    provider_id: String,
    provider: Option<ProviderConnectionInput>,
    include_capabilities: Option<bool>,
) -> Result<serde_json::Value, String> {
    let settings = state.settings_read().clone();
    validate_connection_input(&settings, &provider_id, provider.as_ref())?;
    let effective = effective_request_provider(&settings, &provider_id, provider.as_ref());
    if effective.request.oauth.is_some() {
        let catalog = crate::provider_oauth::models(state, &effective).await?;
        return Ok(if include_capabilities == Some(true) {
            serde_json::json!({"models":catalog.models,"displayNames":catalog.display_names,"capabilities":{},"modelInfo":catalog_model_info(&effective.base_url,&catalog.models,&[])})
        } else {
            serde_json::json!(catalog.models)
        });
    }

    let connection_id = provider
        .as_ref()
        .and_then(|input| input.connection_id.as_deref());
    let (base_url, api_keys) =
        resolve_provider_credentials(&settings, &provider_id, draft_credentials(provider.clone()))?;
    let api_format = resolve_api_format(&effective, provider.as_ref(), &base_url);
    let anonymous = api_format == ProviderApiFormat::OpenAiChat
        && crate::opencode_free::is_endpoint(&base_url)
        && api_keys.iter().all(|key| key.trim().is_empty());
    let retry_attempts = effective_retry_attempts(&settings);

    let endpoint = crate::provider_request::model_catalog_url(api_format, &base_url);
    let mut ids = Vec::new();
    let mut seen = HashSet::new();
    let mut tokens = HashSet::new();
    let mut items = Vec::new();
    let mut page: Option<String> = None;
    loop {
        let mut url = reqwest::Url::parse(&endpoint).map_err(|_| "无效的模型目录地址")?;
        if api_format == ProviderApiFormat::Gemini {
            url.query_pairs_mut().append_pair("pageSize", "1000");
        }
        if let Some(token) = page.as_deref() {
            // 只使用服务器返回的游标，不跟随任意下一页地址转发认证信息。
            let name = if api_format == ProviderApiFormat::Gemini {
                "pageToken"
            } else {
                "after_id"
            };
            url.query_pairs_mut().append_pair(name, token);
        }
        let response = send_with_failover_scoped(
            state.provider_runtime(),
            "Models API",
            retry_attempts,
            &provider_id,
            connection_id,
            &api_keys,
            |key| {
                // 拉模型列表也走该供应商的请求配置：中转站常按自定义头/UA 决定放行与可见模型。
                let request = crate::provider_request::apply(
                    crate::provider_request::apply_api_key_auth(
                        state.client_for(&effective).get(url.clone()),
                        api_format,
                        key,
                    ),
                    &effective,
                    None,
                );
                with_standard_request_timeout(request).send()
            },
        )
        .await?;

        let value: serde_json::Value = response
            .json()
            .await
            .map_err(|e| format!("Failed to parse models response JSON: {e}"))?;

        for id in parse_model_list_ids(&value, None)? {
            if seen.insert(id.clone()) {
                ids.push(id);
            }
        }
        if let Some(entries) = value["data"]
            .as_array()
            .or_else(|| value["models"].as_array())
            .or_else(|| value.as_array())
        {
            items.extend(entries.iter().cloned());
        }
        let next = match api_format {
            ProviderApiFormat::Gemini => value["nextPageToken"].as_str(),
            ProviderApiFormat::AnthropicMessages if value["has_more"].as_bool() == Some(true) => {
                Some(value["last_id"].as_str().ok_or("模型目录缺少分页标识")?)
            }
            _ => None,
        };
        let Some(cursor) = next.filter(|s| !s.is_empty()) else {
            break;
        };
        if tokens.len() >= 100 || !tokens.insert(cursor.to_string()) {
            return Err("模型目录分页异常；保留上次完整目录".into());
        }
        page = Some(cursor.to_string());
    }
    if anonymous {
        ids.retain(|id| crate::opencode_free::is_free_model(id));
    }
    if include_capabilities == Some(true) {
        let mut capabilities = serde_json::Map::new();
        {
            for item in &items {
                if let (Some(id), Some(video)) = (
                    item.get("id").and_then(serde_json::Value::as_str),
                    item.get("supports_video_in")
                        .and_then(serde_json::Value::as_bool),
                ) {
                    if seen.contains(id) {
                        capabilities
                            .insert(id.to_string(), serde_json::json!({"videoInput":video}));
                    }
                }
            }
        }
        Ok(
            serde_json::json!({"models":ids,"capabilities":capabilities,"modelInfo":catalog_model_info(&base_url,&ids,&items)}),
        )
    } else {
        Ok(serde_json::json!(ids))
    }
}

/// 测试供应商连接是否可用
/// 多 key：测试时只用用户点选的当前 Key（避免一次连接测试遍历多 key 让用户困惑）
/// 有 model 时发一条短对话请求（固定 prompt，不是 hi），比 /models 更能反映“能不能调模型”，
/// 也不依赖供应商支持 /models；无 model 时回退到 /models 探测。
/// 请求按供应商的 api_format 走对应协议（URL + 鉴权 + body），
/// 否则 Anthropic/Gemini/Responses 供应商会对本可用的模型误报失败。
#[cfg_attr(feature = "desktop", tauri::command)]
pub(crate) async fn test_provider_connection(
    state: State<'_, AppState>,
    provider_id: String,
    provider: Option<ProviderConnectionInput>,
) -> Result<serde_json::Value, String> {
    test_provider_connection_with_state(state.inner(), provider_id, provider).await
}

async fn test_provider_connection_with_state(
    state: &AppState,
    provider_id: String,
    provider: Option<ProviderConnectionInput>,
) -> Result<serde_json::Value, String> {
    let settings = state.settings_read().clone();
    validate_connection_input(&settings, &provider_id, provider.as_ref())?;
    let effective = effective_request_provider(&settings, &provider_id, provider.as_ref());
    if effective.request.oauth.is_some() {
        let model = provider
            .as_ref()
            .and_then(|p| p.model.as_deref())
            .filter(|m| !m.trim().is_empty());
        let result = crate::provider_oauth::test_connection(state, &effective, model).await;
        return Ok(match result {
            Ok(()) => serde_json::json!({"success": true}),
            Err(error) => serde_json::json!({"success": false, "error": error}),
        });
    }

    let model = provider.as_ref().and_then(|input| input.model.as_deref());
    let (base_url, api_keys) =
        resolve_provider_credentials(&settings, &provider_id, draft_credentials(provider.clone()))?;
    let api_format = resolve_api_format(&effective, provider.as_ref(), &base_url);
    let anonymous = api_format == ProviderApiFormat::OpenAiChat
        && crate::opencode_free::is_endpoint(&base_url)
        && api_keys.iter().all(|key| key.trim().is_empty());

    let api_key = api_keys.first().cloned().unwrap_or_default();

    let retry_attempts = effective_retry_attempts(&settings);
    let base = base_url.trim_end_matches('/');
    // 测试连接必须和真实请求带一样的头（网关常按 UA / 自定义头放行），
    // 否则这里通过、聊天时 403，用户完全查不出原因。
    let with_request_config = |request: reqwest::RequestBuilder| {
        crate::provider_request::apply(request, &effective, None)
    };
    let client = state.client_for(&effective);

    let result = match model.map(str::trim).filter(|m| !m.is_empty()) {
        Some(model) => {
            if anonymous && !crate::opencode_free::is_free_model(model) {
                return Ok(
                    serde_json::json!({"success": false, "error": "OpenCode Free only supports free models"}),
                );
            }
            let (url, body) = connection_test_url_and_body(api_format, base, model);
            send_with_retry("Provider API", retry_attempts, || {
                let request = crate::provider_request::apply_api_key_auth(
                    with_request_config(client.post(url.clone())).json(&body),
                    api_format,
                    &api_key,
                );
                with_standard_request_timeout(request).send()
            })
            .await
        }
        None => {
            // /models 探测（Gemini 原生同样有 GET /models；Anthropic 也提供 /models）。
            let url = crate::provider_request::model_catalog_url(api_format, base);
            send_with_retry("Provider API", retry_attempts, || {
                let request = crate::provider_request::apply_api_key_auth(
                    with_request_config(client.get(url.clone())),
                    api_format,
                    &api_key,
                );
                with_standard_request_timeout(request).send()
            })
            .await
        }
    };

    match result {
        Ok(response) => {
            let mut result = serde_json::json!({ "success": true });
            if model.is_some_and(|id| !id.trim().is_empty())
                && confirms_model_protocol(response, api_format).await
            {
                result["verifiedProtocol"] = api_format.as_str().into();
            }
            Ok(result)
        }
        Err(err) => Ok(serde_json::json!({ "success": false, "error": err })),
    }
}

/// 只有模型请求返回了相应格式的有效结果，才记住协议。目录成功、网关空响应或 HTML 不能作为依据。
async fn confirms_model_protocol(
    mut response: reqwest::Response,
    format: ProviderApiFormat,
) -> bool {
    let mut body = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) if body.len() + chunk.len() <= 256 * 1024 => {
                body.extend_from_slice(&chunk)
            }
            Ok(None) => break,
            _ => return false,
        }
    }
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&body) else {
        return false;
    };
    let field = match format {
        ProviderApiFormat::OpenAiChat => "choices",
        ProviderApiFormat::OpenAiResponses | ProviderApiFormat::XaiResponses => "output",
        ProviderApiFormat::AnthropicMessages => "content",
        ProviderApiFormat::Gemini => "candidates",
    };
    value["error"].is_null() && value[field].as_array().is_some_and(|rows| !rows.is_empty())
}

/// 连接探测用的用户消息。不用 "hi" / "hello"：不少网关把极短问候当无效请求直接吞掉或不回。
const CONNECTION_TEST_PROMPT: &str = "Reply with exactly: kivio-ok";
/// 给推理模型留一点思考预算；连通性测试不需要长回答。
const CONNECTION_TEST_MAX_OUTPUT_TOKENS: u32 = 64;

fn connection_test_url_and_body(
    api_format: ProviderApiFormat,
    base: &str,
    model: &str,
) -> (String, serde_json::Value) {
    let url = crate::provider_request::model_generation_url(api_format, base, model, false);
    match api_format {
        ProviderApiFormat::AnthropicMessages => (
            url,
            serde_json::json!({
                "model": model,
                "messages": [{ "role": "user", "content": CONNECTION_TEST_PROMPT }],
                "max_tokens": CONNECTION_TEST_MAX_OUTPUT_TOKENS,
            }),
        ),
        ProviderApiFormat::Gemini => (
            url,
            serde_json::json!({
                "contents": [{ "role": "user", "parts": [{ "text": CONNECTION_TEST_PROMPT }] }],
                "generationConfig": { "maxOutputTokens": CONNECTION_TEST_MAX_OUTPUT_TOKENS },
            }),
        ),
        // xAI 与 OpenAI 的 Responses 端点同形，测试请求体本来就只有这三个字段，
        // 都不在 xAI 的拒收名单上，无需分叉。
        ProviderApiFormat::OpenAiResponses | ProviderApiFormat::XaiResponses => (
            url,
            serde_json::json!({
                "model": model,
                "input": CONNECTION_TEST_PROMPT,
                "max_output_tokens": CONNECTION_TEST_MAX_OUTPUT_TOKENS,
            }),
        ),
        ProviderApiFormat::OpenAiChat => (
            url,
            serde_json::json!({
                "model": model,
                "messages": [{ "role": "user", "content": CONNECTION_TEST_PROMPT }],
                "max_tokens": CONNECTION_TEST_MAX_OUTPUT_TOKENS,
            }),
        ),
    }
}

/// 测试网络搜索：用传入的（可能未保存的）配置真实跑一次搜索，返回结果或错误。
/// 供设置页「测试搜索」用，验证 key/endpoint 是否可用。
#[cfg_attr(feature = "desktop", tauri::command)]
pub(crate) async fn test_web_search(
    app: AppHandle,
    state: State<'_, AppState>,
    config: crate::settings::LensWebSearchConfig,
    query: String,
    image_path: Option<std::path::PathBuf>,
) -> Result<serde_json::Value, String> {
    let query = query.trim();
    if query.is_empty() && image_path.is_none() {
        return Ok(serde_json::json!({ "success": false, "error": "Empty query" }));
    }
    let settings = state.settings_read().clone();
    let retry_attempts = effective_retry_attempts(&settings);
    match crate::web_search::search_web(
        &state,
        &config,
        query,
        image_path.as_deref(),
        retry_attempts,
        Some(&app),
    )
    .await
    {
        Ok(results) => Ok(serde_json::json!({
            "success": true,
            "provider": crate::web_search::provider_label(config.provider),
            "results": results,
        })),
        Err(err) => Ok(serde_json::json!({ "success": false, "error": err })),
    }
}

/// 获取平台权限状态（仅限 macOS：辅助功能和屏幕录制权限）
#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) fn get_permission_status() -> serde_json::Value {
    #[cfg(target_os = "macos")]
    {
        let accessibility = check_accessibility(false);
        let screen_recording = check_screen_recording_permission();
        return serde_json::json!({
          "platform": "macos",
          "accessibility": accessibility,
          "screenRecording": screen_recording,
        });
    }

    #[cfg(not(target_os = "macos"))]
    {
        serde_json::json!({
          "platform": "other",
          "accessibility": true,
          "screenRecording": true,
        })
    }
}

/// 打开系统权限设置面板（仅限 macOS）
#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) fn open_permission_settings(kind: String) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        use std::process::Command;

        let target = match kind.as_str() {
            "accessibility" => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
            }
            "screen-recording" => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
            }
            "automation" => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Automation"
            }
            "full-disk-access" => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles"
            }
            _ => return Err("Unsupported permission kind".to_string()),
        };

        let status = Command::new("/usr/bin/open")
            .arg(target)
            .status()
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err("无法打开系统设置，请手动前往「隐私与安全性」。".into());
        }
        return Ok(());
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = kind;
        Err("Permission settings are only available on macOS".to_string())
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "desktop")]
    #[test]
    fn packaged_daemon_never_applies_desktop_startup_or_opens_previews() {
        let dir = tempfile::tempdir().unwrap();
        let app = crate::host::AppHandle::new(dir.path().to_owned());
        let mut settings = crate::settings::Settings::default();
        settings.launch_at_startup = true;
        super::initialize_launch_at_startup(&app, &mut settings).unwrap();
        assert!(settings.launch_at_startup);
        assert!(super::open_html_preview(app.clone(), String::new()).is_err());
        assert!(super::open_external(app, "https://example.invalid".into()).is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn backup_import_requires_explicit_trust_and_shared_export_omits_credentials() {
        let mut settings = crate::settings::Settings::default();
        settings.chat_tools.approval_policy = "auto".into();
        settings
            .chat_tools
            .servers
            .push(crate::settings::ChatMcpServer {
                enabled: true,
                command: "foreign-process".into(),
                ..Default::default()
            });
        settings.chat_tools.hooks.push(crate::settings::HookDef {
            enabled: true,
            script: "foreign-script".into(),
            ..Default::default()
        });
        let mut trusted = settings.clone();
        let local_cli = std::collections::HashMap::from([(
            "local-cli".into(),
            crate::settings::ExternalCliAgentConfig::default(),
        )]);
        settings.chat.external_cli_agents.insert(
            "foreign-cli".into(),
            crate::settings::ExternalCliAgentConfig::default(),
        );
        trusted.chat.external_cli_agents = settings.chat.external_cli_agents.clone();
        super::prepare_imported_settings(&mut settings, false, &local_cli);
        assert!(settings.chat.external_cli_agents.contains_key("local-cli"));
        assert!(!settings
            .chat
            .external_cli_agents
            .contains_key("foreign-cli"));
        assert!(!settings.chat_tools.servers[0].enabled);
        assert!(!settings.chat_tools.hooks[0].enabled);
        assert_eq!(settings.chat_tools.approval_policy, "always_confirm");
        super::prepare_imported_settings(&mut trusted, true, &local_cli);
        assert!(trusted.chat.external_cli_agents.contains_key("foreign-cli"));
        assert!(!trusted.chat.external_cli_agents.contains_key("local-cli"));
        assert!(trusted.chat_tools.servers[0].enabled);
        assert!(trusted.chat_tools.hooks[0].enabled);
        assert_eq!(trusted.chat_tools.approval_policy, "auto");
        let mut backup = serde_json::json!({ "settings": { "providers": [{ "name": "sample", "apiKeys": ["synthetic-secret"], "request": { "customHeaders": [{"value":"secret"}], "oauth": {"credentialId":"old"} } }], "chatTools": { "servers": [{ "env": {"TOKEN":"secret"}, "auth": { "accessToken":"secret", "refreshToken":"secret", "clientSecret":"secret" } }], "hooks": [{"script":"embedded-secret"}] } }, "providerOAuth": { "old": {"access_token":"secret"} } });
        // Exercise actual settings field names, including provider-prefixed search credentials.
        let mut actual = crate::settings::Settings::default();
        actual.lens.web_search.tavily_api_key = "synthetic-tavily-secret".into();
        actual.lens.web_search.tinyfish_api_key = "synthetic-tinyfish-secret".into();
        actual.chat_tools.servers.push(crate::settings::ChatMcpServer {
            url: "https://account:synthetic-url-secret@example.com/mcp?api_key=synthetic-query-secret#synthetic-fragment-secret".into(),
            ..Default::default()
        });
        let mut actual = serde_json::to_value(actual).unwrap();
        actual["providers"] = serde_json::json!([{"connections":[{
            "id": "stable-b", "apiKey": "synthetic-connection-secret",
            "baseUrl": "https://a:synthetic-pw@example.com/v1?token=synthetic-query#synthetic-fragment"
        }]}]);
        actual["ordinaryProse"] =
            serde_json::json!("Read https://example.com/doc?page=2 for background.");
        super::redact_shared_backup(&mut actual);
        assert!(!serde_json::to_string(&actual)
            .unwrap()
            .contains("synthetic-"));
        assert_eq!(
            actual["chatTools"]["servers"][0]["url"],
            "https://example.com/mcp"
        );
        assert_eq!(
            actual["providers"][0]["connections"][0],
            serde_json::json!({"id": "stable-b", "baseUrl": "https://example.com/v1"})
        );
        assert_eq!(
            actual["ordinaryProse"],
            "Read https://example.com/doc?page=2 for background."
        );
        super::redact_shared_backup(&mut backup);
        let encoded = serde_json::to_string(&backup).unwrap();
        assert!(!encoded.contains("secret"));
        assert_eq!(backup["settings"]["providers"][0]["name"], "sample");
    }
    #[test]
    fn launch_at_startup_policy_respects_system_overrides() {
        use super::should_apply_launch_at_startup;
        for enabled in [false, true] {
            assert_eq!(
                should_apply_launch_at_startup(None, enabled),
                !cfg!(target_os = "windows")
            );
            assert_eq!(
                should_apply_launch_at_startup(Some(enabled), enabled),
                !cfg!(target_os = "windows")
            );
            assert!(should_apply_launch_at_startup(Some(!enabled), enabled));
        }
    }

    use super::connection_test_url_and_body;
    use super::dedup_preserve_order;
    use super::local_file_path_from_href;
    use super::local_open_target_from_href;
    use super::parse_model_list_ids;
    use super::resolve_existing_local_file_path;
    use super::CONNECTION_TEST_MAX_OUTPUT_TOKENS;
    use super::CONNECTION_TEST_PROMPT;
    use crate::settings::ProviderApiFormat;
    use serde_json::json;

    #[tokio::test]
    async fn model_commands_require_oauth_login_even_with_api_keys() {
        let state = crate::state::test_app_state();
        let input: crate::api::ProviderConnectionInput = serde_json::from_value(json!({
            "id": "chatgpt",
            "baseUrl": "https://api.openai.com/v1",
            "apiFormat": "openai_responses",
            "apiKeys": ["old-api-key"],
            "request": {"oauth": {"provider": "chatgpt"}}
        }))
        .unwrap();
        let error =
            super::fetch_models_with_state(&state, "chatgpt".into(), Some(input.clone()), None)
                .await
                .unwrap_err();
        assert_eq!(error, "Sign in to the model provider first");
        let result =
            super::test_provider_connection_with_state(&state, "chatgpt".into(), Some(input))
                .await
                .unwrap();
        assert_eq!(
            result,
            json!({
                "success": false,
                "error": "Sign in to the model provider first"
            })
        );
    }

    async fn provider_http_response(
        status: &str,
        body: &str,
    ) -> (String, tokio::task::JoinHandle<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            let mut buffer = [0u8; 4096];
            loop {
                let count = stream.read(&mut buffer).await.unwrap();
                assert!(count > 0, "request closed before its body was complete");
                bytes.extend_from_slice(&buffer[..count]);
                if let Some(header_end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&bytes[..header_end]);
                    let length = headers
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    if bytes.len() >= header_end + 4 + length {
                        break;
                    }
                }
            }
            stream.write_all(response.as_bytes()).await.unwrap();
            String::from_utf8(bytes).unwrap()
        });
        (format!("http://{address}/v1"), server)
    }

    fn anonymous_input(
        base_url: &str,
        format: ProviderApiFormat,
    ) -> crate::api::ProviderConnectionInput {
        serde_json::from_value(json!({
            "id": "anonymous",
            "baseUrl": base_url,
            "apiFormat": format.as_str(),
            "apiKeys": [" ", "\t"],
            "activeKeyIndex": 42
        }))
        .unwrap()
    }

    fn assert_anonymous_request(request: &str) {
        let headers = request
            .split("\r\n\r\n")
            .next()
            .unwrap()
            .to_ascii_lowercase();
        for name in ["authorization:", "x-api-key:", "x-goog-api-key:"] {
            assert!(
                !headers.lines().any(|line| line.starts_with(name)),
                "{request}"
            );
        }
    }

    #[tokio::test]
    async fn model_probe_only_confirms_a_matching_response_on_the_selected_protocol() {
        let state = crate::state::test_app_state();
        for (body, expected) in [
            (
                r#"{"output":[{"type":"message"}]}"#,
                Some("openai_responses"),
            ),
            (r#"{"choices":[{}]}"#, None),
            ("<html>login</html>", None),
        ] {
            let (base, server) = provider_http_response("200 OK", body).await;
            let draft = serde_json::from_value(json!({
                "connectionId": "draft", "baseUrl": base, "apiKeys": ["fixture"], "apiFormat": "auto",
                "model": "custom-chat", "advertisedProtocols": ["openai_chat"], "verifiedProtocol": "openai_responses",
            })).unwrap();
            let result =
                super::test_provider_connection_with_state(&state, "anonymous".into(), Some(draft))
                    .await
                    .unwrap();
            assert_eq!(result["verifiedProtocol"].as_str(), expected);
            assert!(server.await.unwrap().starts_with("POST /v1/responses "));
        }
    }

    #[tokio::test]
    async fn oauth_key_draft_without_a_base_url_is_rejected_before_fetch_and_probe() {
        let state = crate::state::test_app_state();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        state.update_settings_for_test(|settings| {
            settings.providers = vec![serde_json::from_value(json!({
                "id":"p", "name":"Fixture", "baseUrl":format!("http://{}", listener.local_addr().unwrap()),
                "request":{"oauth":{"provider":"chatgpt", "credentialId":"fixture"}}
            })).unwrap()];
        });
        let input: crate::api::ProviderConnectionInput = serde_json::from_value(json!({
            "id":"p", "baseUrl":" ", "apiKeys":["fixture-draft"], "request":{
                "customHeaders":[{"key":"X-Fixture-Source", "value":"fixture"}]
            }
        }))
        .unwrap();
        let attempts = async {
            let fetch =
                super::fetch_models_with_state(&state, "p".into(), Some(input.clone()), Some(true))
                    .await;
            let probe =
                super::test_provider_connection_with_state(&state, "p".into(), Some(input)).await;
            for result in [fetch, probe] {
                assert!(result.unwrap_err().contains("接口地址"));
            }
        };
        tokio::select! {
            _ = listener.accept() => panic!("空地址草稿连接了原 OAuth 端点"),
            _ = attempts => {},
        }
    }

    #[tokio::test]
    async fn new_unsaved_connection_can_fetch_and_probe_without_reusing_saved_credentials() {
        let state = crate::state::test_app_state();
        let (base, server) = provider_http_response(
            "200 OK",
            r#"{"data":[{"id":"private-model","supported_endpoints":["/messages"]},{"id":"gemini-2.5-flash","supported_endpoints":["/chat/completions"]},{"id":"unknown-model"}]}"#,
        )
        .await;
        let mut input = anonymous_input(&base, ProviderApiFormat::OpenAiChat);
        input.connection_id = Some("draft-only".into());
        input.api_format = Some("auto".into());
        input.api_keys = Some(vec!["fake-local-key".into()]);
        let models = super::fetch_models_with_state(
            &state,
            "anonymous".into(),
            Some(input.clone()),
            Some(true),
        )
        .await
        .unwrap();
        assert_eq!(models["modelInfo"]["unknown-model"]["supportsChat"], false);
        assert!(server
            .await
            .unwrap()
            .contains("authorization: Bearer fake-local-key"));

        for (model, path, auth) in [
            ("private-model", "/v1/messages", "x-api-key: fake-local-key"),
            (
                "gemini-2.5-flash",
                "/v1/chat/completions",
                "authorization: Bearer fake-local-key",
            ),
        ] {
            let (base, server) = provider_http_response("200 OK", "{}").await;
            let draft = serde_json::from_value(json!({
                "id": input.id,
                "connectionId": input.connection_id,
                "baseUrl": base,
                "apiKeys": input.api_keys,
                "apiFormat": "auto",
                "model": model,
                "advertisedProtocols": models["modelInfo"][model]["advertisedProtocols"],
            }))
            .unwrap();
            let result =
                super::test_provider_connection_with_state(&state, "anonymous".into(), Some(draft))
                    .await
                    .unwrap();
            assert_eq!(result, json!({"success": true}));
            let request = server.await.unwrap();
            assert!(request.starts_with(&format!("POST {path} ")), "{request}");
            assert!(request.contains(auth), "{request}");
        }
        input.api_keys = None;
        assert!(super::validate_connection_input(
            &crate::settings::Settings::default(),
            "anonymous",
            Some(&input)
        )
        .is_err());
    }

    #[tokio::test]
    async fn saved_model_probe_uses_its_catalog_and_credentials_only_for_the_same_source() {
        let state = crate::state::test_app_state();
        for (name, same_url, api_key, format, advertised, path, auth, saved_headers) in [
            (
                "saved",
                true,
                None,
                None,
                None,
                "/v1/messages",
                Some("x-api-key: fixture-saved"),
                true,
            ),
            (
                "refreshed",
                true,
                Some("fixture-saved"),
                Some("auto"),
                Some(vec!["openai_responses"]),
                "/v1/responses",
                Some("authorization: Bearer fixture-saved"),
                true,
            ),
            (
                "empty declaration",
                true,
                None,
                Some("auto"),
                Some(vec![]),
                "/v1/chat/completions",
                Some("authorization: Bearer fixture-saved"),
                true,
            ),
            (
                "manual override",
                true,
                None,
                Some("openai_chat"),
                Some(vec!["gemini"]),
                "/v1/chat/completions",
                Some("authorization: Bearer fixture-saved"),
                true,
            ),
            (
                "different key",
                true,
                Some("fixture-replaced"),
                Some("auto"),
                None,
                "/v1/chat/completions",
                Some("authorization: Bearer fixture-replaced"),
                false,
            ),
            (
                "different address",
                false,
                None,
                Some("auto"),
                None,
                "/v1/chat/completions",
                None,
                false,
            ),
        ] {
            let (base, server) = provider_http_response("200 OK", "{}").await;
            let saved_base = if same_url {
                base.as_str()
            } else {
                "http://127.0.0.1:0/v1"
            };
            state.update_settings_for_test(|settings| {
                settings.providers = vec![serde_json::from_value(json!({
                    "id": "saved-provider",
                    "name": "Fixture",
                    "baseUrl": saved_base,
                    "apiKeys": ["fixture-other"],
                    "connections": [
                        {"id": "other", "apiKey": "fixture-other", "apiFormat": "gemini"},
                        {
                            "id": "selected",
                            "apiKey": "fixture-saved",
                            "apiFormat": "auto",
                            "modelInfo": {"gemini-2.5-flash": {
                                "advertisedProtocols": ["anthropic_messages"],
                                "protocolHint": "anthropic_messages",
                            }},
                        },
                    ],
                    "request": {"customHeaders": [{"key": "X-Fixture-Source", "value": "saved-config"}]},
                })).unwrap()];
            });
            let input = serde_json::from_value(json!({
                "connectionId": "selected",
                "baseUrl": base,
                "apiKey": api_key,
                "apiFormat": format,
                "model": "gemini-2.5-flash",
                "advertisedProtocols": advertised,
            }))
            .unwrap();
            let result = super::test_provider_connection_with_state(
                &state,
                "saved-provider".into(),
                Some(input),
            )
            .await
            .unwrap();
            assert_eq!(result, json!({"success": true}), "{name}");
            let request = server.await.unwrap();
            assert!(
                request.starts_with(&format!("POST {path} ")),
                "{name}: {request}"
            );
            if let Some(header) = auth {
                assert!(request.contains(header), "{name}: {request}");
            } else {
                assert_anonymous_request(&request);
            }
            assert_eq!(
                request.contains("x-fixture-source: saved-config"),
                saved_headers,
                "{name}"
            );
        }
    }

    #[tokio::test]
    async fn anonymous_model_commands_use_the_draft_proxy_mode_without_auth_headers() {
        use super::{fetch_models_with_state, test_provider_connection_with_state};
        let mut state = crate::state::test_app_state();
        state.http = reqwest::Client::builder()
            .no_proxy()
            .proxy(reqwest::Proxy::all("http://127.0.0.1:0").unwrap())
            .build()
            .unwrap()
            .into();
        let direct_request = crate::settings::ProviderRequestConfig {
            proxy_mode: crate::settings::ProviderProxyMode::Direct,
            ..Default::default()
        };
        for format in [
            ProviderApiFormat::OpenAiChat,
            ProviderApiFormat::OpenAiResponses,
            ProviderApiFormat::XaiResponses,
            ProviderApiFormat::AnthropicMessages,
            ProviderApiFormat::Gemini,
        ] {
            let (base, server) = provider_http_response(
                "200 OK",
                r#"{"data":[{"id":"paid-model"},{"id":"demo-free"}]}"#,
            )
            .await;
            let mut input = anonymous_input(&base, format);
            input.api_keys = Some(Vec::new());
            input.request = Some(direct_request.clone());
            let models = fetch_models_with_state(&state, "anonymous".into(), Some(input), None)
                .await
                .unwrap();
            assert_eq!(models, json!(["paid-model", "demo-free"]));
            let request = server.await.unwrap();
            assert!(request.starts_with("GET /v1/models"));
            assert_anonymous_request(&request);
            if format == ProviderApiFormat::AnthropicMessages {
                assert!(request
                    .to_ascii_lowercase()
                    .contains("anthropic-version: 2023-06-01"));
            }

            for model in [None, Some("paid-model")] {
                let (base, server) = provider_http_response("200 OK", "{}").await;
                let mut input = anonymous_input(&base, format);
                input.request = Some(direct_request.clone());
                input.model = model.map(str::to_string);
                let result =
                    test_provider_connection_with_state(&state, "anonymous".into(), Some(input))
                        .await
                        .unwrap();
                assert_eq!(result, json!({"success": true}));
                let request = server.await.unwrap();
                if model.is_some() {
                    assert!(request.starts_with("POST "), "{request}");
                    assert!(request.contains("paid-model"));
                } else {
                    assert!(request.starts_with("GET /v1/models"));
                }
                assert_anonymous_request(&request);
            }
        }
    }

    #[tokio::test]
    async fn anonymous_model_commands_report_server_authentication_failures() {
        let state = crate::state::test_app_state();
        let (base, server) = provider_http_response(
            "401 Unauthorized",
            r#"{"error":{"message":"server requires authentication"}}"#,
        )
        .await;
        let error = super::fetch_models_with_state(
            &state,
            "anonymous".into(),
            Some(anonymous_input(&base, ProviderApiFormat::OpenAiChat)),
            None,
        )
        .await
        .unwrap_err();
        assert!(error.contains("401"), "{error}");
        assert!(error.contains("server requires authentication"), "{error}");
        assert_anonymous_request(&server.await.unwrap());

        let (base, server) = provider_http_response(
            "401 Unauthorized",
            r#"{"error":{"message":"server requires authentication"}}"#,
        )
        .await;
        let result = super::test_provider_connection_with_state(
            &state,
            "anonymous".into(),
            Some(anonymous_input(&base, ProviderApiFormat::OpenAiChat)),
        )
        .await
        .unwrap();
        assert_eq!(result["success"], false);
        assert!(
            result["error"].as_str().unwrap().contains("401"),
            "{result}"
        );
        assert!(result["error"]
            .as_str()
            .unwrap()
            .contains("server requires authentication"));
        assert_anonymous_request(&server.await.unwrap());
    }

    /// 旧 artifact（无 path）落临时文件时的文件名清洗：只取 basename，挡目录穿越。
    /// 扩展名闸门与本地文件链接共用 `ensure_openable_extension`——落盘后同样是「交给默认程序」。
    #[test]
    fn artifact_temp_name_keeps_basename_and_refuses_executables() {
        use super::{ensure_openable_extension, temp_file_name_from_artifact_name};
        use std::path::Path;

        assert_eq!(
            temp_file_name_from_artifact_name("report.docx"),
            "report.docx"
        );
        // 目录穿越：只保留最后一段。
        assert_eq!(
            temp_file_name_from_artifact_name("../../etc/passwd.txt"),
            "passwd.txt"
        );
        assert_eq!(temp_file_name_from_artifact_name("a\\b\\c.csv"), "c.csv");
        // 空 / 纯点：给个不带扩展名的名字，随后被扩展名闸门拒掉（不知道是什么就别开）。
        assert_eq!(temp_file_name_from_artifact_name("  "), "file");

        assert!(ensure_openable_extension(Path::new("/t/report.docx")).is_ok());
        assert!(ensure_openable_extension(Path::new("/t/x.command")).is_err());
        assert!(ensure_openable_extension(Path::new("/t/file")).is_err());
    }

    ///
    /// 钉住两件事：① 正常文件（不止 html —— docx/zip/csv 这些都得能开）都放行；
    /// ② `shell().open` 对 `.command` 是**执行**语义，而 href 来自模型输出 ⇒ 必须拒。
    #[test]
    fn local_file_href_opens_ordinary_files_and_refuses_executables() {
        let dir = std::env::temp_dir().join(format!("kivio-open-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let page = dir.join("a b.html");
        std::fs::write(&page, "<html></html>").unwrap();

        // file:// + 百分号编码的空格必须还原成真实路径。
        let url = url::Url::from_file_path(&page).unwrap();
        assert!(url.as_str().contains("%20"), "样本应带百分号编码：{url}");
        assert_eq!(local_file_path_from_href(url.as_str(), None).unwrap(), page);
        // 裸绝对路径同样放行。
        assert_eq!(
            local_file_path_from_href(page.to_str().unwrap(), None).unwrap(),
            page
        );

        // 不止 html：常见的「交给默认程序」文件都要放行。
        for name in [
            "report.docx",
            "data.xlsx",
            "bundle.zip",
            "clip.mp4",
            "notes.md",
        ] {
            let file = dir.join(name);
            std::fs::write(&file, "x").unwrap();
            assert!(
                local_file_path_from_href(file.to_str().unwrap(), None).is_ok(),
                "{name} 应该能用默认程序打开"
            );
        }

        // 默认处理器会执行的一类：即便文件真存在也不许开。
        for name in ["run.command", "install.pkg", "go.bat", "tool.app", "s.py"] {
            let file = dir.join(name);
            std::fs::write(&file, "x").unwrap();
            assert!(
                local_file_path_from_href(file.to_str().unwrap(), None).is_err(),
                "{name} 的默认程序可能是执行它，必须拒"
            );
        }
        // 没有扩展名：类 Unix 下带执行位的裸文件名最危险。
        let bare = dir.join("runme");
        std::fs::write(&bare, "x").unwrap();
        assert!(local_file_path_from_href(bare.to_str().unwrap(), None).is_err());
        // 仅在文件管理器中定位不会执行文件：脚本和无扩展名文件应允许定位，但仍挡住越界。
        assert_eq!(
            resolve_existing_local_file_path(bare.to_str().unwrap(), None).unwrap(),
            bare
        );
        assert!(resolve_existing_local_file_path("s.py", Some(&dir)).is_ok());
        assert!(resolve_existing_local_file_path("../../etc/hosts", Some(&dir)).is_err());

        // 相对路径：给了会话工作目录才解析，且不许越出它（href 是模型输出）。
        assert_eq!(
            local_file_path_from_href("a b.html", Some(&dir)).unwrap(),
            page.canonicalize().unwrap()
        );
        assert!(
            local_file_path_from_href("a b.html", None).is_err(),
            "没有基准目录时不许猜"
        );
        assert!(
            local_file_path_from_href("../../etc/hosts", Some(&dir)).is_err(),
            "../ 逃逸必须挡住"
        );
        // 存在性：白名单内但文件不存在。
        assert!(
            local_file_path_from_href(dir.join("missing.html").to_str().unwrap(), None).is_err()
        );

        // 普通目录（如 Bot 家目录、skills/）允许打开，但 macOS 可执行 bundle 目录仍拒。
        let bot_dir = dir.join("bots").join("bot");
        std::fs::create_dir_all(&bot_dir).unwrap();
        assert_eq!(
            local_open_target_from_href(bot_dir.to_str().unwrap(), None).unwrap(),
            bot_dir
        );
        assert_eq!(
            local_open_target_from_href("bots/bot", Some(&dir)).unwrap(),
            bot_dir.canonicalize().unwrap()
        );
        let bundles_dir = dir.join("bundles");
        for bundle_name in ["Evil.app", "Install.pkg", "Auto.workflow", "Tool.prefPane"] {
            let bundle = bundles_dir.join(bundle_name);
            std::fs::create_dir_all(&bundle).unwrap();
            assert!(
                local_open_target_from_href(bundle.to_str().unwrap(), None).is_err(),
                "{bundle_name} 目录包可能被系统执行，必须拒"
            );
        }
        assert!(
            local_open_target_from_href(dir.join("missing-dir").to_str().unwrap(), None).is_err()
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn dedup_preserve_order_trims_dedups_keeps_order() {
        let out = dedup_preserve_order(vec![
            " p1:m ".into(),
            "p2:m".into(),
            "p1:m".into(), // 重复 → 去掉
            "".into(),     // 空 → 去掉
            "   ".into(),  // 纯空白 → 去掉
            "p3:m".into(),
        ]);
        assert_eq!(out, vec!["p1:m", "p2:m", "p3:m"]);
    }

    #[test]
    fn dedup_preserve_order_empty() {
        assert!(dedup_preserve_order(vec![]).is_empty());
    }

    #[test]
    fn parse_model_list_openai_data_ids() {
        let value = json!({
            "object": "list",
            "data": [
                { "id": "gpt-4o", "object": "model" },
                { "id": "gpt-4o-mini" },
                "o4-mini"
            ]
        });
        assert_eq!(
            parse_model_list_ids(&value, None).unwrap(),
            vec!["gpt-4o", "gpt-4o-mini", "o4-mini"]
        );
    }

    #[test]
    fn command_code_catalog_lists_only_models_for_the_configured_endpoint() {
        let value = json!({
            "data": [
                { "id": "claude-sonnet-5-5", "supported_endpoints": ["/messages"] },
                { "id": "deepseek/deepseek-v4.1-flash", "supported_endpoints": ["/chat/completions", "/responses", "/messages"] },
                { "id": "gpt-6.2-sol", "supported_endpoints": ["/chat/completions", "/responses"] },
                { "id": "typesafe/jev", "supported_endpoints": ["/systemone"] },
                { "id": "model-without-endpoints" }
            ]
        });
        assert_eq!(
            parse_model_list_ids(&value, Some("/chat/completions")).unwrap(),
            vec!["deepseek/deepseek-v4.1-flash", "gpt-6.2-sol"]
        );
        assert_eq!(
            parse_model_list_ids(&value, Some("/messages")).unwrap(),
            vec!["claude-sonnet-5-5", "deepseek/deepseek-v4.1-flash"]
        );
    }

    #[test]
    fn parse_model_list_preserves_embeddings_but_does_not_offer_chat() {
        let value = json!({
            "models": [
                {
                    "name": "models/gemini-2.5-flash",
                    "supportedGenerationMethods": ["generateContent", "countTokens"]
                },
                {
                    "name": "models/gemini-embedding-001",
                    "supportedGenerationMethods": ["embedContent", "countTokens"]
                },
                {
                    "name": "models/gemini-2.5-pro",
                    "supportedGenerationMethods": ["generateContent"]
                },
                { "name": "models/" },
                "models/gemini-2.0-flash"
            ]
        });
        assert_eq!(
            parse_model_list_ids(&value, None).unwrap(),
            vec![
                "gemini-2.5-flash",
                "gemini-embedding-001",
                "gemini-2.5-pro",
                "gemini-2.0-flash"
            ]
        );
        let ids = parse_model_list_ids(&value, None).unwrap();
        let info = super::catalog_model_info(
            "https://example.test",
            &ids,
            value["models"].as_array().unwrap(),
        );
        assert_eq!(info["gemini-embedding-001"].supports_chat, Some(false));
        assert_eq!(
            info["gemini-2.5-flash"].protocol_hint.as_deref(),
            Some("gemini")
        );
    }

    #[test]
    fn parse_model_list_prefers_data_over_models_and_dedups() {
        let value = json!({
            "data": [
                { "id": "gemini-2.5-flash" },
                { "name": "models/gemini-2.5-flash" }
            ]
        });
        assert_eq!(
            parse_model_list_ids(&value, None).unwrap(),
            vec!["gemini-2.5-flash"]
        );
    }

    #[test]
    fn parse_model_list_surfaces_gemini_error_object() {
        let value = json!({
            "error": { "code": 400, "message": "API key not valid. Please pass a valid API key.", "status": "INVALID_ARGUMENT" }
        });
        let err = parse_model_list_ids(&value, None).unwrap_err();
        assert!(err.contains("API key not valid"), "{err}");
    }

    #[test]
    fn parse_model_list_rejects_unknown_shape() {
        let err = parse_model_list_ids(&json!({ "hello": "world" }), None).unwrap_err();
        assert!(err.contains("data") && err.contains("models"), "{err}");
    }

    #[test]
    fn connection_test_prompt_is_not_a_trivial_greeting() {
        let prompt = CONNECTION_TEST_PROMPT.to_lowercase();
        assert!(!prompt.contains("hi"));
        assert!(!prompt.contains("hello"));
        assert!(CONNECTION_TEST_MAX_OUTPUT_TOKENS >= 16);

        let (url, body) = connection_test_url_and_body(
            ProviderApiFormat::OpenAiChat,
            "https://api.example/v1",
            "qwen/qwen3-max",
        );
        assert_eq!(url, "https://api.example/v1/chat/completions");
        assert_eq!(body["messages"][0]["content"], CONNECTION_TEST_PROMPT);
        assert_eq!(body["max_tokens"], CONNECTION_TEST_MAX_OUTPUT_TOKENS);

        let (_, gemini) = connection_test_url_and_body(
            ProviderApiFormat::Gemini,
            "https://generativelanguage.googleapis.com/v1beta",
            "models/gemini-2.5-flash",
        );
        assert_eq!(
            gemini["contents"][0]["parts"][0]["text"],
            CONNECTION_TEST_PROMPT
        );
        assert_eq!(
            gemini["generationConfig"]["maxOutputTokens"],
            CONNECTION_TEST_MAX_OUTPUT_TOKENS
        );
    }
}
