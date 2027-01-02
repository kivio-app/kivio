//! 右侧 Dock（文件树 + Git 面板 + 拉取请求 + 终端面板）后端：文件系统命令、Git 命令、
//! PTY 终端会话、workspace 变更监听。
//! 架构思路参考 LiveAgent 的 Right Dock，按 kivio 惯例精简重写（命令返回
//! `Result<T, String>`，响应结构体 serde camelCase）。

mod cache;
pub mod fs;
pub mod git;
pub mod pull_requests;
pub mod terminal;
pub mod watch;

/// 同步解析 Dock / 会话工作目录，供 `dock_resolve_cwd` 与远程策略校验共用。
pub(crate) fn resolve_cwd_sync(
    app: &crate::host::AppHandle,
    conversation_id: Option<&str>,
    project_id: Option<&str>,
    create_missing: bool,
) -> Result<std::path::PathBuf, String> {
    let conversation_id = conversation_id.map(str::trim).filter(|id| !id.is_empty());

    // 会话已落盘：按其 runtime 走对应的解析器，和 agent 写文件的目录严格一致。
    if let Some(conv_id) = conversation_id {
        if let Ok(conversation) = crate::chat::history_projection::get_metadata(app, conv_id) {
            if conversation.agent_runtime.is_external() {
                let path =
                    crate::external_agents::workspace::resolve_loaded_cwd(app, &conversation)?;
                if create_missing {
                    std::fs::create_dir_all(&path)
                        .map_err(|e| format!("create dock workspace: {e}"))?;
                }
                return Ok(path);
            }
            let settings = crate::state::load_settings(app);
            let path = crate::chat::storage::resolve_conversation_working_directory(
                app,
                &conversation,
                &settings.chat_tools.native_tools.working_directory,
            )?;
            if create_missing
                && crate::chat::storage::resolve_conversation_project(app, &conversation)?.is_none()
            {
                std::fs::create_dir_all(&path)
                    .map_err(|e| format!("create dock workspace: {e}"))?;
            }
            return Ok(path);
        }
    }

    // 草稿态（会话未落盘）：默认内置 runtime。项目根优先（与内置解析顺序一致）。
    if let Some(project_id) = project_id.map(str::trim).filter(|id| !id.is_empty()) {
        let project = crate::chat::storage::find_project_by_id(app, project_id)?;
        return crate::external_agents::workspace::project_cli_root(project);
    }

    // 无项目草稿直接展示默认工作目录，不再创建会话子目录。
    let settings = crate::state::load_settings(app);
    let path = crate::native_tools::default_working_directory(
        &settings.chat_tools.native_tools.working_directory,
    )?;
    if create_missing {
        std::fs::create_dir_all(&path).map_err(|e| format!("create dock workspace: {e}"))?;
    }
    Ok(path)
}

/// 解析 Dock 显示的工作目录。关键约束：必须与 agent 实际写文件的目录一致——
/// 项目使用项目根，新普通对话共用默认工作目录；已有会话保留原目录。
/// 外部 CLI 还需遵守原生会话绑定的目录。
#[cfg_attr(feature = "desktop", tauri::command)]
pub async fn dock_resolve_cwd(
    app: crate::host::AppHandle,
    conversation_id: Option<String>,
    project_id: Option<String>,
) -> Result<String, String> {
    let resolved: std::path::PathBuf = crate::host::async_runtime::spawn_blocking(move || {
        resolve_cwd_sync(
            &app,
            conversation_id.as_deref(),
            project_id.as_deref(),
            true,
        )
    })
    .await
    .map_err(|e| format!("dock_resolve_cwd join: {e}"))??;

    let clean = crate::utils::strip_windows_verbatim_prefix(resolved);
    Ok(clean.to_string_lossy().to_string())
}
