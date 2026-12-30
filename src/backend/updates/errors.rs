use super::*;

pub(super) fn retry_delay(error: &InvocationError, failures: u32) -> Option<Duration> {
    let delay = Duration::from_millis((250u64 << failures.min(7)).min(30_000));
    match error {
        InvocationError::Io(_) => Some(delay),
        InvocationError::Rpc(rpc) if rpc.code >= 500 => Some(delay),
        InvocationError::Rpc(rpc) if matches!(rpc.name.as_str(), "TIMEOUT" | "RPC_CALL_FAIL") => {
            Some(delay)
        }
        InvocationError::Rpc(rpc)
            if rpc.code == 420
                && matches!(rpc.name.as_str(), "FLOOD_WAIT" | "FLOOD_PREMIUM_WAIT") =>
        {
            rpc.value
                .filter(|seconds| *seconds <= 86_400)
                .map(|seconds| delay.max(Duration::from_secs(u64::from(seconds))))
        }
        InvocationError::Rpc(rpc) if rpc.code == 420 => rpc
            .name
            .strip_prefix("FLOOD_PREMIUM_WAIT_")
            .or_else(|| rpc.name.strip_prefix("FLOOD_WAIT_"))
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|seconds| *seconds <= 86_400)
            .map(|seconds| delay.max(Duration::from_secs(u64::from(seconds)))),
        InvocationError::Transport(grammers_mtproto::transport::Error::BadStatus {
            status: 429,
        }) => Some(delay),
        _ => None,
    }
}

/// Emit only static, allowlisted operation labels when a non-auth RPC error
/// stops the update stream so raw wire strings never reach runtime logs.
pub(super) fn log_non_auth_rpc_stop(rpc: &grammers_mtsender::RpcError) {
    match rpc.name.as_str() {
        "CHANNEL_INVALID" => tracing::warn!(
            operation = "update_stream_rpc_channel_invalid",
            "Telegram update stream stopped on non-auth RPC error; account connection remains active"
        ),
        "CHANNEL_PUBLIC_GROUP_NA" => tracing::warn!(
            operation = "update_stream_rpc_channel_public_group_na",
            "Telegram update stream stopped on non-auth RPC error; account connection remains active"
        ),
        "CHAT_ADMIN_REQUIRED" => tracing::warn!(
            operation = "update_stream_rpc_chat_admin_required",
            "Telegram update stream stopped on non-auth RPC error; account connection remains active"
        ),
        "PERSISTENT_TIMESTAMP_EMPTY" => tracing::warn!(
            operation = "update_stream_rpc_persistent_timestamp_empty",
            "Telegram update stream stopped on non-auth RPC error; account connection remains active"
        ),
        "PERSISTENT_TIMESTAMP_INVALID" => tracing::warn!(
            operation = "update_stream_rpc_persistent_timestamp_invalid",
            "Telegram update stream stopped on non-auth RPC error; account connection remains active"
        ),
        "PERSISTENT_TIMESTAMP_OUTDATED" => tracing::warn!(
            operation = "update_stream_rpc_persistent_timestamp_outdated",
            "Telegram update stream stopped on non-auth RPC error; account connection remains active"
        ),
        "BAD_REQUEST" => tracing::warn!(
            operation = "update_stream_rpc_bad_request",
            "Telegram update stream stopped on non-auth RPC error; account connection remains active"
        ),
        "FLOOD_WAIT" | "FLOOD_PREMIUM_WAIT" => tracing::warn!(
            operation = "update_stream_rpc_flood_wait",
            "Telegram update stream stopped on non-auth RPC error; account connection remains active"
        ),
        _ if rpc.code == 400 => tracing::warn!(
            operation = "update_stream_rpc_bad_request_code",
            "Telegram update stream stopped on non-auth RPC error; account connection remains active"
        ),
        _ if rpc.code == 403 => tracing::warn!(
            operation = "update_stream_rpc_forbidden",
            "Telegram update stream stopped on non-auth RPC error; account connection remains active"
        ),
        _ if rpc.code == 406 => tracing::warn!(
            operation = "update_stream_rpc_not_acceptable",
            "Telegram update stream stopped on non-auth RPC error; account connection remains active"
        ),
        _ if rpc.code == 420 => tracing::warn!(
            operation = "update_stream_rpc_flood",
            "Telegram update stream stopped on non-auth RPC error; account connection remains active"
        ),
        _ => tracing::warn!(
            operation = "update_stream_rpc_other",
            "Telegram update stream stopped on non-auth RPC error; account connection remains active"
        ),
    }
}

pub(super) fn should_retire_connection(error: &InvocationError) -> bool {
    match error {
        InvocationError::Deserialize(_)
        | InvocationError::Io(_)
        | InvocationError::Transport(grammers_mtproto::transport::Error::BadStatus {
            status: 429,
        }) => false,
        InvocationError::Rpc(rpc) => {
            rpc.code == 401
                || rpc.name.starts_with("AUTH_KEY")
                || rpc.name.starts_with("SESSION_")
                || rpc.name.starts_with("USER_DEACTIVATED")
        }
        _ => true,
    }
}

#[cfg(test)]
pub(super) fn error_kind(error: &InvocationError) -> (&'static str, i32, &'static str) {
    let kind = match error {
        InvocationError::Rpc(rpc) => {
            // RPC names come from the wire. Only return known constants.
            let name = [
                "CHANNEL_INVALID",
                "CHANNEL_PRIVATE",
                "CHAT_ADMIN_REQUIRED",
                "PERSISTENT_TIMESTAMP_EMPTY",
                "PERSISTENT_TIMESTAMP_INVALID",
                "PERSISTENT_TIMESTAMP_OUTDATED",
                "TIMEOUT",
                "FLOOD_WAIT",
                "RPC_CALL_FAIL",
                "BAD_REQUEST",
                "AUTH_KEY_INVALID",
                "AUTH_KEY_UNREGISTERED",
                "AUTH_KEY_DUPLICATED",
                "SESSION_REVOKED",
                "SESSION_EXPIRED",
                "USER_DEACTIVATED",
                "USER_DEACTIVATED_BAN",
            ]
            .into_iter()
            .find(|name| *name == rpc.name.as_str())
            .unwrap_or("UNKNOWN");
            return ("Rpc", rpc.code, name);
        }
        InvocationError::Io(_) => "Io",
        InvocationError::Session(_) => "Session",
        InvocationError::Transport(_) => "Transport",
        InvocationError::Authentication(_) => "Authentication",
        InvocationError::Deserialize(_) => "Deserialize",
        InvocationError::Dropped(_) => "Dropped",
        InvocationError::InvalidDc => "InvalidDc",
    };
    (kind, 0, "")
}
