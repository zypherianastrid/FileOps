//! Strict input validation for IPC requests.
//!
//! Prevents path traversal, malformed UNC/extended paths, empty source lists,
//! and unbounded query parameters before requests reach the file engine.

use std::path::{Component, Path};

use crate::framing::IpcError;
use crate::protocol::{ClientMessage, OperationKind, PROTOCOL_VERSION};

/// Maximum number of source paths accepted in a single operation request.
pub const MAX_SOURCES_PER_REQUEST: usize = 500_000;

/// Maximum length of a single path string in UTF-8 bytes.
pub const MAX_PATH_BYTES: usize = 32_767;

/// Maximum history query page size.
pub const MAX_HISTORY_LIMIT: u32 = 1_000;

/// Validates a Windows path received over IPC.
///
/// Requires an absolute path (drive-letter, UNC, or `\\?\` extended-length),
/// rejects NUL bytes, and rejects any `..` parent-directory traversal components.
pub fn validate_windows_path(raw: &str) -> Result<(), IpcError> {
    if raw.is_empty() {
        return Err(IpcError::Validation {
            code: "empty_path",
            message: "Path must not be empty".to_owned(),
        });
    }
    if raw.len() > MAX_PATH_BYTES {
        return Err(IpcError::Validation {
            code: "path_too_long",
            message: format!("Path exceeds {MAX_PATH_BYTES} bytes"),
        });
    }
    if raw.contains('\0') {
        return Err(IpcError::Validation {
            code: "invalid_nul_byte",
            message: "Path contains embedded NUL byte".to_owned(),
        });
    }

    let trimmed = raw.strip_prefix(r"\\?\").unwrap_or(raw);
    let is_drive_abs = trimmed.len() >= 3
        && trimmed.as_bytes()[0].is_ascii_alphabetic()
        && trimmed.as_bytes()[1] == b':'
        && (trimmed.as_bytes()[2] == b'\\' || trimmed.as_bytes()[2] == b'/');
    let is_unc = raw.starts_with(r"\\") && !raw.starts_with(r"\\?\") && raw.len() > 2;
    let is_ext_unc = raw.starts_with(r"\\?\UNC\") && raw.len() > 8;

    if !is_drive_abs && !is_unc && !is_ext_unc {
        return Err(IpcError::Validation {
            code: "relative_path_rejected",
            message: format!("Path must be absolute: {raw}"),
        });
    }

    for component in Path::new(trimmed).components() {
        if matches!(component, Component::ParentDir) {
            return Err(IpcError::Validation {
                code: "path_traversal_rejected",
                message: format!("Parent directory traversal ('..') is not allowed: {raw}"),
            });
        }
    }

    Ok(())
}

/// Validates a `ClientMessage` before dispatching it in the service.
pub fn validate_client_message(msg: &ClientMessage) -> Result<(), IpcError> {
    match msg {
        ClientMessage::Hello {
            protocol_version,
            client_name,
            ..
        } => {
            if *protocol_version != PROTOCOL_VERSION {
                return Err(IpcError::Validation {
                    code: "protocol_mismatch",
                    message: format!(
                        "Unsupported protocol version {protocol_version}, expected {PROTOCOL_VERSION}"
                    ),
                });
            }
            if client_name.trim().is_empty() || client_name.len() > 128 {
                return Err(IpcError::Validation {
                    code: "invalid_client_name",
                    message: "client_name must be 1..=128 characters".to_owned(),
                });
            }
        }
        ClientMessage::StartOperation {
            kind,
            sources,
            destination,
            delete_mode,
            options,
            ..
        } => {
            if sources.is_empty() {
                return Err(IpcError::Validation {
                    code: "empty_sources",
                    message: "Operation must include at least one source path".to_owned(),
                });
            }
            if sources.len() > MAX_SOURCES_PER_REQUEST {
                return Err(IpcError::Validation {
                    code: "too_many_sources",
                    message: format!(
                        "Source count {} exceeds limit {}",
                        sources.len(),
                        MAX_SOURCES_PER_REQUEST
                    ),
                });
            }
            for src in sources {
                validate_windows_path(src)?;
            }
            match kind {
                OperationKind::Copy | OperationKind::Move => {
                    let Some(dest) = destination.as_deref() else {
                        return Err(IpcError::Validation {
                            code: "missing_destination",
                            message: "Copy and Move operations require a destination path"
                                .to_owned(),
                        });
                    };
                    validate_windows_path(dest)?;
                }
                OperationKind::Delete => {
                    if delete_mode.is_none() {
                        return Err(IpcError::Validation {
                            code: "missing_delete_mode",
                            message: "Delete operation requires a delete_mode".to_owned(),
                        });
                    }
                }
            }
            if let Some(threads) = options.thread_override {
                if threads == 0 || threads > 256 {
                    return Err(IpcError::Validation {
                        code: "invalid_thread_override",
                        message: "thread_override must be between 1 and 256".to_owned(),
                    });
                }
            }
            if let Some(bps) = options.throttle_bps {
                if bps == 0 {
                    return Err(IpcError::Validation {
                        code: "invalid_throttle",
                        message: "throttle_bps must be > 0 when set".to_owned(),
                    });
                }
            }
        }
        ClientMessage::QueryHistory { limit, .. } => {
            if *limit == 0 || *limit > MAX_HISTORY_LIMIT {
                return Err(IpcError::Validation {
                    code: "invalid_history_limit",
                    message: format!("limit must be between 1 and {MAX_HISTORY_LIMIT}"),
                });
            }
        }
        ClientMessage::UpdateSettings { settings } => {
            if let Some(threads) = settings.thread_override {
                if threads == 0 || threads > 256 {
                    return Err(IpcError::Validation {
                        code: "invalid_thread_override",
                        message: "thread_override must be between 1 and 256".to_owned(),
                    });
                }
            }
            if let Some(bps) = settings.throttle_bps {
                if bps == 0 {
                    return Err(IpcError::Validation {
                        code: "invalid_throttle",
                        message: "throttle_bps must be > 0 when set".to_owned(),
                    });
                }
            }
        }
        ClientMessage::PauseOperation { .. }
        | ClientMessage::ResumeOperation { .. }
        | ClientMessage::CancelOperation { .. }
        | ClientMessage::SetOperationPriority { .. }
        | ClientMessage::ResolveConflict { .. }
        | ClientMessage::ResolveDelete { .. }
        | ClientMessage::ResolveError { .. }
        | ClientMessage::QueryQueue
        | ClientMessage::ClearHistory
        | ClientMessage::UndoOperation { .. }
        | ClientMessage::RedoOperation { .. }
        | ClientMessage::GetSettings
        | ClientMessage::SetIntegrationPaused { .. }
        | ClientMessage::GetStatus
        | ClientMessage::Ping { .. } => {}
    }

    Ok(())
}
