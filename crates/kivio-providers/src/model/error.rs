pub use kivio_agent_sdk::model::error::*;

/// 明确的客户端或分组限制需要改用已授权的连接，由用户决定下一次请求。
pub(crate) const CLIENT_OR_GROUP_RESTRICTION: &str =
    "Provider client or group restriction: use a connection that allows Kivio";

pub(crate) fn is_client_or_group_restriction(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    [
        "provider client or group restriction",
        "restricted to claude code",
        "only allows claude code",
        "only authorized for use with claude code",
        "only supported in claude code",
        "claude code clients only",
        "claude_code_only",
        "claude_code_required",
        "client_not_allowed",
        "group_not_allowed",
        "仅允许 claude code",
        "仅支持 claude code",
        "仅允许claude code",
        "仅支持claude code",
    ]
    .iter()
    .any(|signal| lower.contains(signal))
}

/// SDK 也会在 HTTP 200 的流事件中报告供应商错误。限制的结构化结果不能进入流重试。
pub(super) fn normalize_client_restriction(error: ModelError) -> ModelError {
    if error.message.contains(CLIENT_OR_GROUP_RESTRICTION) && !error.is_retryable_stream_error() {
        return error;
    }
    if !is_client_or_group_restriction(&error.message)
        && !error
            .provider_code
            .as_deref()
            .is_some_and(is_client_or_group_restriction)
    {
        return error;
    }
    let mut restriction = ModelError::with_kind(CLIENT_OR_GROUP_RESTRICTION, ModelErrorKind::Auth);
    restriction.status = error.status;
    restriction
}
