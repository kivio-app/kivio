use crate::settings::{
    DefaultModelSelection, ModelProvider, ModelSelection, SessionModel, Settings,
};

use super::vision::image_content_part;
use super::{
    AgentPlanState, ChatMessage, ChatMessageSegment, ChatMessageSegmentKind,
    ChatMessageSegmentPhase, Conversation, ToolCallRecord, ToolCallStatus,
};

mod agent_host;

pub(crate) mod attachments;

pub(crate) mod catalog;
pub(crate) mod history_tool_results;

pub(crate) use catalog::create_assistant_via_builder;

pub(crate) mod context;

pub(crate) mod interaction;

pub(crate) mod title;

pub(crate) mod prompt_optimize;

pub(crate) mod side_ask;

pub(crate) mod worktree;

mod tooling;

mod messages;
mod turn_model;

mod sanitization;

mod reply_runtime;
#[cfg(test)]
pub(crate) use reply_runtime::ChatReplyGuard;
#[cfg(not(test))]
use reply_runtime::ChatReplyGuard;
pub(crate) use reply_runtime::CHAT_REPLY_BUSY_ERROR;
use reply_runtime::MAX_REPLY_MODELS;
pub(crate) use reply_runtime::{resolve_reply_provider, ChatSendReservation};

mod fan_out;

pub(crate) mod send;

pub(crate) mod reasoning;
use reasoning::resolve_thinking;

mod vision_compat;
pub(crate) use vision_compat::{
    attach_image_artifacts_for_model, read_image_as_tool_result, read_images_as_tool_result,
};

pub(crate) mod background_reply;
pub(crate) mod external_reply;
mod reply;
use reply::{agent_run_entry_label, complete_assistant_reply, complete_assistant_reply_inner};
use reply_runtime::ReplyArm;

mod direct_image;

#[cfg(debug_assertions)]
mod probe_runtime;
#[cfg(debug_assertions)]
pub(crate) use probe_runtime::run_chat_probe;

pub(crate) mod mutations;

pub(crate) use interaction::{emit_chat_stream_delta, emit_chat_tool_record};
pub(crate) use messages::build_assistant_message;
#[cfg(test)]
pub(crate) use messages::push_assistant_message;
pub(crate) use tooling::{
    allowed_mcp_server_ids, apply_agent_plan_tool_filter, apply_chat_mode_tool_filter,
    apply_knowledge_base_tool_filter, move_mcp_tools_to_end,
};

/// 旧会话只有一列且与主模型同名时，可沿用这列保存的来源。多答列各自路由。
pub(crate) fn conversation_model(conversation: &crate::chat::Conversation) -> SessionModel<'_> {
    let connection_id = conversation.connection_id.as_deref().or_else(|| {
        match conversation.reply_models.as_slice() {
            [reply]
                if reply.provider_id == conversation.provider_id
                    && reply.model == conversation.model =>
            {
                reply.connection_id.as_deref()
            }
            _ => None,
        }
    });
    SessionModel {
        provider_id: &conversation.provider_id,
        model: &conversation.model,
        connection_id,
    }
}

/// 跟随聊天时按聊天目录选源。独立 Mixer 槽位沿用自己的来源及旧版目录顺序。
fn resolve_side_model_provider(
    settings: &Settings,
    mixer_slot: &DefaultModelSelection,
    selection: &ModelSelection,
) -> Option<ModelProvider> {
    let provider = settings.get_provider(&selection.provider_id)?;
    let connection_id = selection.connection_id.as_deref();
    Some(if mixer_slot.is_configured() {
        provider.resolve_connection_for_model_id(&selection.model, connection_id)
    } else {
        provider.resolve_chat_connection(&selection.model, connection_id)
    })
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod sdk04_tests;

#[cfg(test)]
mod tool_baseline_tests;
