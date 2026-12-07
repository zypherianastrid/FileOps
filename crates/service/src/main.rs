//! FileOps resident per-user background service and tray host.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

pub mod config;
pub mod pipe_server;
pub mod queue;
pub mod tray;

use std::path::PathBuf;
use std::sync::Arc;

use clap::Parser;
use fileops_core::JournalStore;
use fileops_ipc::user_pipe_name;
use tracing::{error, info};

use crate::config::default_data_dir;
use crate::pipe_server::run_pipe_server;
use crate::queue::ServiceState;
use crate::tray::run_tray_loop;

#[derive(Parser, Debug)]
#[command(name = "fileops-service", about = "FileOps Resident Background Service")]
struct Args {
    /// Run without system tray icon (useful for testing or CLI hosting).
    #[arg(long, default_value_t = false)]
    headless: bool,

    /// Override data directory (settings + SQLite WAL journal).
    #[arg(long)]
    data_dir: Option<PathBuf>,

    /// Override Named Pipe path (defaults to per-user SID pipe).
    #[arg(long)]
    pipe_name: Option<String>,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let args = Args::parse();
    let data_dir = args.data_dir.unwrap_or_else(default_data_dir);
    let journal_path = data_dir.join("fileops_journal.db");
    let journal = Arc::new(JournalStore::open(&journal_path)?);
    let state = ServiceState::new(data_dir, journal);

    let pipe_name = match args.pipe_name {
        Some(p) => p,
        None => user_pipe_name()?,
    };

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);

    if !args.headless {
        if state.get_settings().auto_start {
            let _ = crate::config::apply_auto_start(true);
        }
        let tray_state = Arc::clone(&state);
        let tray_shutdown = shutdown_tx.clone();
        std::thread::spawn(move || {
            run_tray_loop(tray_state, tray_shutdown);
        });
        // Pre-warm hidden WebView2 UI process so progress dialogs appear in < 150 ms.
        crate::tray::launch_ui_process(&["--background"]);
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    info!(%pipe_name, "FileOpsService listening");
    rt.block_on(async move {
        let ctrl_tx = shutdown_tx.clone();
        tokio::spawn(async move {
            let _ = tokio::signal::ctrl_c().await;
            let _ = ctrl_tx.send(true);
        });
        if let Err(e) = run_pipe_server(pipe_name, state, shutdown_rx).await {
            error!("Pipe server exited with error: {e}");
        }
    });

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;
    use std::time::Duration;

    use fileops_core::JournalStore;
    use fileops_ipc::{
        encode_frame, read_frame, ClientMessage, DeleteChoice, DeleteMode, OperationKind,
        OperationOptions, OperationPhase, ServerMessage, PROTOCOL_VERSION,
    };
    use tempfile::TempDir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::windows::named_pipe::ClientOptions;
    use uuid::Uuid;

    use crate::pipe_server::run_pipe_server;
    use crate::queue::ServiceState;

    async fn read_async_server_msg(
        pipe: &mut tokio::net::windows::named_pipe::NamedPipeClient,
    ) -> Result<ServerMessage, Box<dyn std::error::Error>> {
        let mut len_buf = [0u8; 4];
        pipe.read_exact(&mut len_buf).await?;
        let len = u32::from_le_bytes(len_buf) as usize;
        let mut payload = vec![0u8; len];
        pipe.read_exact(&mut payload).await?;
        let mut cursor = std::io::Cursor::new([len_buf.as_slice(), payload.as_slice()].concat());
        Ok(read_frame(&mut cursor)?)
    }

    #[tokio::test]
    async fn named_pipe_end_to_end_copy_history_and_undo() -> Result<(), Box<dyn std::error::Error>> {
        let tmp = TempDir::new()?;
        let data_dir = tmp.path().join("data");
        let journal = Arc::new(JournalStore::open(&data_dir.join("journal.db"))?);
        let state = ServiceState::new(data_dir, journal);

        let pipe_name = format!(r"\\.\pipe\FileOpsTest_{}", Uuid::new_v4());
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let srv_pipe = pipe_name.clone();
        let srv_state = Arc::clone(&state);
        let srv_task = tokio::spawn(async move {
            let _ = run_pipe_server(srv_pipe, srv_state, shutdown_rx).await;
        });

        // Wait briefly for server pipe creation.
        let mut client = loop {
            match ClientOptions::new().open(&pipe_name) {
                Ok(c) => break c,
                Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
            }
        };

        // 1. Hello + Ping
        let hello = ClientMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_pid: std::process::id(),
            client_name: "integration-test".to_owned(),
        };
        client.write_all(&encode_frame(&hello)?).await?;
        let ack = read_async_server_msg(&mut client).await?;
        assert!(matches!(ack, ServerMessage::HelloAck { .. }));

        let ping = ClientMessage::Ping { seq: 42 };
        client.write_all(&encode_frame(&ping)?).await?;
        let pong = read_async_server_msg(&mut client).await?;
        assert!(matches!(pong, ServerMessage::Pong { seq: 42 }));

        // 2. Toggle integration pause & verify status
        let pause_msg = ClientMessage::SetIntegrationPaused { paused: true };
        client.write_all(&encode_frame(&pause_msg)?).await?;
        loop {
            match read_async_server_msg(&mut client).await? {
                ServerMessage::ServiceStatus(st) => {
                    assert!(st.integration_paused);
                    break;
                }
                ServerMessage::SettingsSnapshot { .. } => continue,
                other => return Err(format!("Unexpected reply: {other:?}").into()),
            }
        }

        // 3. Enqueue Copy operation over Named Pipe
        let src_file = tmp.path().join("hello.txt");
        let dst_dir = tmp.path().join("dest");
        fs::write(&src_file, b"pipe service copy payload")?;
        fs::create_dir_all(&dst_dir)?;

        let req_id = Uuid::new_v4();
        let start_op = ClientMessage::StartOperation {
            request_id: req_id,
            kind: OperationKind::Copy,
            sources: vec![src_file.to_string_lossy().into_owned()],
            destination: Some(dst_dir.to_string_lossy().into_owned()),
            delete_mode: None,
            options: OperationOptions::default(),
        };
        client.write_all(&encode_frame(&start_op)?).await?;

        let mut accepted_id = None;
        loop {
            match read_async_server_msg(&mut client).await? {
                ServerMessage::OperationAccepted { request_id, op_id } => {
                    assert_eq!(request_id, req_id);
                    accepted_id = Some(op_id);
                }
                ServerMessage::Progress(_) => continue,
                ServerMessage::OperationCompleted(summary) => {
                    assert_eq!(summary.final_phase, OperationPhase::Completed);
                    break;
                }
                _ => continue,
            }
        }
        let op_id = accepted_id.ok_or("Missing OperationAccepted")?;
        assert_eq!(fs::read(dst_dir.join("hello.txt"))?, b"pipe service copy payload");

        // 4. Undo over Named Pipe
        let undo_msg = ClientMessage::UndoOperation { history_id: op_id };
        client.write_all(&encode_frame(&undo_msg)?).await?;
        loop {
            if let ServerMessage::UndoResult {
                history_id,
                success,
                ..
            } = read_async_server_msg(&mut client).await?
            {
                assert_eq!(history_id, op_id);
                assert!(success);
                break;
            }
        }
        assert!(!dst_dir.join("hello.txt").exists());

        let _ = shutdown_tx.send(true);
        let _ = srv_task.await;
        Ok(())
    }

    #[tokio::test]
    async fn named_pipe_delete_ask_prompts_and_executes_choice() -> Result<(), Box<dyn std::error::Error>> {
        let tmp = TempDir::new()?;
        let data_dir = tmp.path().join("data");
        let journal = Arc::new(JournalStore::open(&data_dir.join("journal.db"))?);
        let state = ServiceState::new(data_dir, journal);

        let pipe_name = format!(r"\\.\pipe\FileOpsDelTest_{}", Uuid::new_v4());
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let srv_pipe = pipe_name.clone();
        let srv_state = Arc::clone(&state);
        let srv_task = tokio::spawn(async move {
            let _ = run_pipe_server(srv_pipe, srv_state, shutdown_rx).await;
        });

        let mut client = loop {
            match ClientOptions::new().open(&pipe_name) {
                Ok(c) => break c,
                Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
            }
        };

        let target_file = tmp.path().join("to_delete.txt");
        fs::write(&target_file, b"delete me")?;

        let start_del = ClientMessage::StartOperation {
            request_id: Uuid::new_v4(),
            kind: OperationKind::Delete,
            sources: vec![target_file.to_string_lossy().into_owned()],
            destination: None,
            delete_mode: Some(DeleteMode::Ask),
            options: OperationOptions::default(),
        };
        client.write_all(&encode_frame(&start_del)?).await?;

        let prompt_info = loop {
            match read_async_server_msg(&mut client).await? {
                ServerMessage::DeletePrompt(info) => break info,
                ServerMessage::OperationAccepted { .. } | ServerMessage::Progress(_) => continue,
                other => return Err(format!("Unexpected message before DeletePrompt: {other:?}").into()),
            }
        };
        assert_eq!(prompt_info.item_count, 1);

        let resolve = ClientMessage::ResolveDelete {
            op_id: prompt_info.op_id,
            prompt_id: prompt_info.prompt_id,
            choice: DeleteChoice::Permanent,
        };
        client.write_all(&encode_frame(&resolve)?).await?;

        loop {
            match read_async_server_msg(&mut client).await? {
                ServerMessage::OperationCompleted(summary) => {
                    assert_eq!(summary.final_phase, OperationPhase::Completed);
                    break;
                }
                _ => continue,
            }
        }
        assert!(!target_file.exists());

        let _ = shutdown_tx.send(true);
        let _ = srv_task.await;
        Ok(())
    }
}
