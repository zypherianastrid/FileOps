//! Async Named Pipe bridge connecting the Tauri UI host to `FileOpsService`.

use std::sync::Arc;
use std::time::Duration;

use fileops_ipc::{
    encode_frame, user_pipe_name, ClientMessage, ServerMessage, MAX_FRAME_SIZE, PROTOCOL_VERSION,
};
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::ClientOptions;
use tokio::sync::{mpsc, Mutex};
use tracing::{debug, warn};

/// Shared pipe sender state managed by Tauri.
pub struct PipeBridge {
    tx: Mutex<Option<mpsc::Sender<ClientMessage>>>,
}

impl Default for PipeBridge {
    fn default() -> Self {
        Self {
            tx: Mutex::new(None),
        }
    }
}

impl PipeBridge {
    /// Creates an unconnected `PipeBridge` and spawns its background reconnect loop.
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            tx: Mutex::new(None),
        })
    }

    /// Starts the persistent background Named Pipe connection loop.
    pub fn start(self: &Arc<Self>, app: AppHandle) {
        let bridge = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            loop {
                if let Err(e) = bridge.run_connection(&app).await {
                    debug!("Pipe connection ended: {e}");
                }
                {
                    let mut guard = bridge.tx.lock().await;
                    *guard = None;
                }
                let _ = app.emit("fileops://connection", false);
                tokio::time::sleep(Duration::from_millis(1000)).await;
            }
        });
    }

    /// Sends a `ClientMessage` to `FileOpsService` if connected.
    pub async fn send(&self, msg: ClientMessage) -> Result<(), String> {
        let sender = {
            let guard = self.tx.lock().await;
            guard.clone()
        };
        let Some(tx) = sender else {
            return Err("FileOpsService is not connected".to_owned());
        };
        tx.send(msg)
            .await
            .map_err(|e| format!("Failed to queue IPC message: {e}"))
    }

    async fn run_connection(&self, app: &AppHandle) -> Result<(), String> {
        let pipe_name = user_pipe_name().map_err(|e| e.to_string())?;
        let client = ClientOptions::new()
            .open(&pipe_name)
            .map_err(|e| e.to_string())?;

        let (mut reader, mut writer) = tokio::io::split(client);
        let (out_tx, mut out_rx) = mpsc::channel::<ClientMessage>(128);

        {
            let mut guard = self.tx.lock().await;
            *guard = Some(out_tx.clone());
        }

        let hello = ClientMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_pid: std::process::id(),
            client_name: "fileops-ui".to_owned(),
        };
        let _ = out_tx.send(hello).await;
        let _ = out_tx.send(ClientMessage::GetSettings).await;
        let _ = out_tx.send(ClientMessage::GetStatus).await;
        let _ = out_tx.send(ClientMessage::QueryQueue).await;
        let _ = app.emit("fileops://connection", true);

        let writer_task = tauri::async_runtime::spawn(async move {
            while let Some(msg) = out_rx.recv().await {
                match encode_frame(&msg) {
                    Ok(frame) => {
                        if writer.write_all(&frame).await.is_err() {
                            break;
                        }
                    }
                    Err(e) => warn!("Failed to encode IPC frame: {e}"),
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
                break;
            }
            let mut payload = vec![0u8; len];
            if reader.read_exact(&mut payload).await.is_err() {
                break;
            }
            if let Ok(msg) = fileops_ipc::decode_payload::<ServerMessage>(&payload) {
                // Auto-reveal pre-warmed window (< 150 ms) when an operation or prompt starts.
                let should_reveal = match &msg {
                    ServerMessage::Progress(_)
                    | ServerMessage::ConflictPrompt(_)
                    | ServerMessage::DeletePrompt(_)
                    | ServerMessage::ErrorPrompt(_) => true,
                    ServerMessage::QueueSnapshot { operations } => !operations.is_empty(),
                    _ => false,
                };
                if should_reveal {
                    if let Some(win) = app.get_webview_window("main") {
                        if !win.is_visible().unwrap_or(true) {
                            let _ = app.emit("fileops://auto-revealed", true);
                            let _ = win.show();
                            let _ = win.set_focus();
                        }
                    }
                }
                let _ = app.emit("fileops://server-event", &msg);
            }
        }

        writer_task.abort();
        Ok(())
    }
}
