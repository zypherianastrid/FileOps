//! Async Tokio Windows Named Pipe server protected by per-user SID DACL.

use std::ffi::c_void;
use std::io;
use std::sync::Arc;

use fileops_ipc::{
    create_user_only_security_descriptor, decode_payload, encode_frame, validate_client_message,
    ClientMessage, ServerMessage, MAX_FRAME_SIZE, PROTOCOL_VERSION,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use tokio::sync::mpsc;
use tracing::{debug, error, warn};

use crate::queue::ServiceState;

/// Runs the Named Pipe accept loop until `shutdown` resolves.
pub async fn run_pipe_server(
    pipe_name: String,
    state: Arc<ServiceState>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) -> io::Result<()> {
    let mut first = true;
    let mut server = create_pipe_instance(&pipe_name, first)?;
    first = false;

    loop {
        tokio::select! {
            _ = shutdown.changed() => {
                if *shutdown.borrow() {
                    break;
                }
            }
            conn_res = server.connect() => {
                match conn_res {
                    Ok(()) => {
                        let connected = server;
                        // Immediately create the next listening pipe instance before spawning handler.
                        server = create_pipe_instance(&pipe_name, first)?;
                        let st = Arc::clone(&state);
                        tokio::spawn(async move {
                            handle_client(connected, st).await;
                        });
                    }
                    Err(e) => {
                        error!("Named pipe connect error: {e}");
                        server = create_pipe_instance(&pipe_name, first)?;
                    }
                }
            }
        }
    }
    Ok(())
}

fn create_pipe_instance(pipe_name: &str, first: bool) -> io::Result<NamedPipeServer> {
    let sd = create_user_only_security_descriptor()
        .map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, e.to_string()))?;
    let mut sa = sd.as_security_attributes();

    let mut opts = ServerOptions::new();
    opts.first_pipe_instance(first)
        .reject_remote_clients(true)
        .in_buffer_size(64 * 1024)
        .out_buffer_size(64 * 1024);

    // SAFETY: `sa` points to a valid `SECURITY_DESCRIPTOR` alive for the duration of `create_with_security_attributes_raw`.
    unsafe {
        opts.create_with_security_attributes_raw(
            pipe_name,
            (&mut sa as *mut windows::Win32::Security::SECURITY_ATTRIBUTES).cast::<c_void>(),
        )
    }
}

async fn handle_client(pipe: NamedPipeServer, state: Arc<ServiceState>) {
    let (mut reader, mut writer) = tokio::io::split(pipe);
    let (out_tx, mut out_rx) = mpsc::channel::<ServerMessage>(256);
    let mut broadcast_rx = state.subscribe();

    // Writer task forwards both direct responses and broadcast events.
    let writer_task = tokio::spawn(async move {
        loop {
            let msg = tokio::select! {
                direct = out_rx.recv() => match direct {
                    Some(m) => m,
                    None => break,
                },
                bcast = broadcast_rx.recv() => match bcast {
                    Ok(m) => m,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            };
            let Ok(frame) = encode_frame(&msg) else {
                continue;
            };
            if writer.write_all(&frame).await.is_err() {
                break;
            }
        }
    });

    loop {
        let mut len_buf = [0u8; 4];
        if reader.read_exact(&mut len_buf).await.is_err() {
            break;
        }
        let len = u32::from_le_bytes(len_buf) as usize;
        if len == 0 || len > MAX_FRAME_SIZE {
            warn!(len, "Rejected invalid IPC frame size");
            break;
        }
        let mut payload = vec![0u8; len];
        if reader.read_exact(&mut payload).await.is_err() {
            break;
        }

        let msg: ClientMessage = match decode_payload(&payload) {
            Ok(m) => m,
            Err(e) => {
                let _ = out_tx
                    .send(ServerMessage::RequestRejected {
                        request_id: None,
                        code: "invalid_json".to_owned(),
                        message: e.to_string(),
                    })
                    .await;
                continue;
            }
        };

        if let Err(e) = validate_client_message(&msg) {
            let req_id = match &msg {
                ClientMessage::StartOperation { request_id, .. } => Some(*request_id),
                _ => None,
            };
            let _ = out_tx
                .send(ServerMessage::RequestRejected {
                    request_id: req_id,
                    code: "validation_failed".to_owned(),
                    message: e.to_string(),
                })
                .await;
            continue;
        }

        if let Some(reply) = dispatch_message(msg, &state) {
            if out_tx.send(reply).await.is_err() {
                break;
            }
        }
    }

    drop(out_tx);
    let _ = writer_task.await;
}

fn dispatch_message(msg: ClientMessage, state: &Arc<ServiceState>) -> Option<ServerMessage> {
    match msg {
        ClientMessage::Hello {
            client_pid,
            client_name,
            ..
        } => {
            debug!(client_pid, client_name, "IPC client connected");
            Some(ServerMessage::HelloAck {
                protocol_version: PROTOCOL_VERSION,
                server_pid: std::process::id(),
                integration_paused: state.is_integration_paused(),
            })
        }
        ClientMessage::StartOperation {
            request_id,
            kind,
            sources,
            destination,
            delete_mode,
            options,
        } => {
            let op_id = state.enqueue_operation(kind, sources, destination, delete_mode, options);
            Some(ServerMessage::OperationAccepted { request_id, op_id })
        }
        ClientMessage::PauseOperation { op_id } => {
            state.pause_operation(op_id);
            None
        }
        ClientMessage::ResumeOperation { op_id } => {
            state.resume_operation(op_id);
            None
        }
        ClientMessage::CancelOperation { op_id } => {
            state.cancel_operation(op_id);
            None
        }
        ClientMessage::SetOperationPriority { op_id, priority } => {
            state.set_priority(op_id, priority);
            None
        }
        ClientMessage::ResolveConflict {
            conflict_id,
            resolution,
            apply_to_all,
            ..
        } => {
            state.resolve_conflict(conflict_id, resolution, apply_to_all);
            None
        }
        ClientMessage::ResolveError {
            error_id,
            resolution,
            ..
        } => {
            state.resolve_error(error_id, resolution);
            None
        }
        ClientMessage::ResolveDelete {
            prompt_id, choice, ..
        } => {
            state.resolve_delete(prompt_id, choice);
            None
        }
        ClientMessage::QueryQueue => Some(ServerMessage::QueueSnapshot {
            operations: state.queue_snapshot(),
        }),
        ClientMessage::QueryHistory {
            search,
            limit,
            offset,
        } => match state.query_history(search.as_deref(), limit, offset) {
            Ok(entries) => Some(ServerMessage::HistoryList { entries }),
            Err(message) => Some(ServerMessage::RequestRejected {
                request_id: None,
                code: "history_query_failed".to_owned(),
                message,
            }),
        },
        ClientMessage::ClearHistory => match state.clear_history() {
            Ok(()) => Some(ServerMessage::HistoryList {
                entries: Vec::new(),
            }),
            Err(message) => Some(ServerMessage::RequestRejected {
                request_id: None,
                code: "clear_history_failed".to_owned(),
                message,
            }),
        },
        ClientMessage::UndoOperation { history_id } => match state.undo(history_id) {
            Ok(message) => Some(ServerMessage::UndoResult {
                history_id,
                success: true,
                message,
            }),
            Err(message) => Some(ServerMessage::UndoResult {
                history_id,
                success: false,
                message,
            }),
        },
        ClientMessage::RedoOperation { history_id } => match state.redo(history_id) {
            Ok(message) => Some(ServerMessage::UndoResult {
                history_id,
                success: true,
                message,
            }),
            Err(message) => Some(ServerMessage::UndoResult {
                history_id,
                success: false,
                message,
            }),
        },
        ClientMessage::GetSettings => Some(ServerMessage::SettingsSnapshot {
            settings: state.get_settings(),
        }),
        ClientMessage::UpdateSettings { settings } => match state.update_settings(settings) {
            Ok(()) => Some(ServerMessage::SettingsSnapshot {
                settings: state.get_settings(),
            }),
            Err(message) => Some(ServerMessage::RequestRejected {
                request_id: None,
                code: "settings_update_failed".to_owned(),
                message,
            }),
        },
        ClientMessage::SetIntegrationPaused { paused } => {
            match state.set_integration_paused(paused) {
                Ok(()) => Some(ServerMessage::ServiceStatus(state.status())),
                Err(message) => Some(ServerMessage::RequestRejected {
                    request_id: None,
                    code: "pause_toggle_failed".to_owned(),
                    message,
                }),
            }
        }
        ClientMessage::GetStatus => Some(ServerMessage::ServiceStatus(state.status())),
        ClientMessage::Ping { seq } => Some(ServerMessage::Pong { seq }),
    }
}
