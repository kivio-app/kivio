//! Thin Tauri command & tool-future adapters for `kivio_chat_core::artifacts`.

use crate::host::AppHandle;
use crate::mcp::types::{ChatToolDefinition, McpToolCallResult};
pub use kivio_chat_core::artifacts::*;
use serde_json::Value;
#[cfg(feature = "desktop")]
use std::path::Path;

pub fn prepare_output<'a>(
    app: &AppHandle,
    conversation_id: &str,
    message_id: &str,
    tool: &ChatToolDefinition,
    arguments: &Value,
    mut output: McpToolCallResult,
) -> super::tools::ToolFuture<'a, Result<McpToolCallResult, String>> {
    let app = app.clone();
    let conversation_id = conversation_id.to_string();
    let message_id = message_id.to_string();
    let source_tool = tool.name.clone();
    let trusted_native = tool.source == "native";
    let generated = tool.source == "mixer" && tool.name == "mixer_generate_image";
    let read_ids = if trusted_native && tool.name == "read" {
        input_artifact_ids(arguments)
    } else {
        Ok(Vec::new())
    };
    let edit_arguments = generated.then(|| arguments.clone());
    Box::pin(async move {
        if output.is_error || output.artifacts.is_empty() {
            return Ok(output);
        }
        let read_ids = read_ids?;
        crate::host::async_runtime::spawn_blocking(move || {
            let request = PrepareArtifactsRequest {
                conversation_id,
                message_id,
                source_tool,
                generated,
                prepared: false,
                read_ids,
                present_ids: Vec::new(),
                edit_arguments,
            };
            prepare_artifacts_sync(&app, &request, &mut output.artifacts)?;
            Ok(output)
        })
        .await
        .map_err(|e| e.to_string())?
    })
}

#[cfg_attr(feature = "desktop", tauri::command)]
pub async fn chat_artifacts_list(
    app: AppHandle,
    import_history: Option<bool>,
) -> Result<LibraryPage, String> {
    crate::host::async_runtime::spawn_blocking(move || {
        list_library(&app, import_history.unwrap_or(true))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg_attr(feature = "desktop", tauri::command)]
pub async fn chat_artifact_action(
    app: AppHandle,
    id: String,
    action: String,
    destination: Option<String>,
    name: Option<String>,
) -> Result<Option<String>, String> {
    crate::host::async_runtime::spawn_blocking(move || {
        match perform_artifact_action(&app, &id, &action, destination, name)? {
            ArtifactActionOutcome::Done => Ok(None),
            #[cfg(feature = "desktop")]
            ArtifactActionOutcome::RevealPath(path) => {
                app.desktop()?;
                crate::dock::fs::reveal_file_in_manager(Path::new(&path))?;
                Ok(None)
            }
            #[cfg(feature = "desktop")]
            ArtifactActionOutcome::OpenPath(path) => {
                use tauri_plugin_shell::ShellExt;
                #[allow(deprecated)]
                app.desktop()?
                    .shell()
                    .open(path, None)
                    .map_err(|e| e.to_string())?;
                Ok(None)
            }
            #[cfg(not(feature = "desktop"))]
            ArtifactActionOutcome::RevealPath(_) | ArtifactActionOutcome::OpenPath(_) => {
                Err("Unsupported artifact action".into())
            }
        }
    })
    .await
    .map_err(|e| e.to_string())?
}
