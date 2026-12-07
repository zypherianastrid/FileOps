//! FileOps Tauri 2 desktop UI application host.

pub mod pipe_bridge;

use std::sync::Arc;

use fileops_ipc::{
    ClientMessage, ConflictResolution, DeleteChoice, ErrorResolution, IoPriority, UserSettings,
};
use tauri::{Emitter, Manager, State};
use uuid::Uuid;

use crate::pipe_bridge::PipeBridge;

struct BridgeState(Arc<PipeBridge>);

#[tauri::command]
async fn send_ipc_command(
    state: State<'_, BridgeState>,
    msg: ClientMessage,
) -> Result<(), String> {
    state.0.send(msg).await
}

#[tauri::command]
async fn query_queue(state: State<'_, BridgeState>) -> Result<(), String> {
    state.0.send(ClientMessage::QueryQueue).await
}

#[tauri::command]
async fn query_history(
    state: State<'_, BridgeState>,
    search: Option<String>,
    limit: u32,
    offset: u32,
) -> Result<(), String> {
    state
        .0
        .send(ClientMessage::QueryHistory {
            search,
            limit,
            offset,
        })
        .await
}

#[tauri::command]
async fn clear_history(state: State<'_, BridgeState>) -> Result<(), String> {
    state.0.send(ClientMessage::ClearHistory).await
}

#[tauri::command]
async fn undo_operation(state: State<'_, BridgeState>, history_id: Uuid) -> Result<(), String> {
    state
        .0
        .send(ClientMessage::UndoOperation { history_id })
        .await
}

#[tauri::command]
async fn redo_operation(state: State<'_, BridgeState>, history_id: Uuid) -> Result<(), String> {
    state
        .0
        .send(ClientMessage::RedoOperation { history_id })
        .await
}

#[tauri::command]
async fn pause_operation(state: State<'_, BridgeState>, op_id: Uuid) -> Result<(), String> {
    state.0.send(ClientMessage::PauseOperation { op_id }).await
}

#[tauri::command]
async fn resume_operation(state: State<'_, BridgeState>, op_id: Uuid) -> Result<(), String> {
    state.0.send(ClientMessage::ResumeOperation { op_id }).await
}

#[tauri::command]
async fn cancel_operation(state: State<'_, BridgeState>, op_id: Uuid) -> Result<(), String> {
    state.0.send(ClientMessage::CancelOperation { op_id }).await
}

#[tauri::command]
async fn set_operation_priority(
    state: State<'_, BridgeState>,
    op_id: Uuid,
    priority: IoPriority,
) -> Result<(), String> {
    state
        .0
        .send(ClientMessage::SetOperationPriority { op_id, priority })
        .await
}

#[tauri::command]
async fn resolve_conflict(
    state: State<'_, BridgeState>,
    op_id: Uuid,
    conflict_id: Uuid,
    resolution: ConflictResolution,
    apply_to_all: bool,
) -> Result<(), String> {
    state
        .0
        .send(ClientMessage::ResolveConflict {
            op_id,
            conflict_id,
            resolution,
            apply_to_all,
        })
        .await
}

#[tauri::command]
async fn resolve_error(
    state: State<'_, BridgeState>,
    op_id: Uuid,
    error_id: Uuid,
    resolution: ErrorResolution,
) -> Result<(), String> {
    state
        .0
        .send(ClientMessage::ResolveError {
            op_id,
            error_id,
            resolution,
        })
        .await
}

#[tauri::command]
async fn resolve_delete(
    state: State<'_, BridgeState>,
    op_id: Uuid,
    prompt_id: Uuid,
    choice: DeleteChoice,
) -> Result<(), String> {
    state
        .0
        .send(ClientMessage::ResolveDelete {
            op_id,
            prompt_id,
            choice,
        })
        .await
}

#[tauri::command]
async fn update_settings(
    state: State<'_, BridgeState>,
    settings: UserSettings,
) -> Result<(), String> {
    state
        .0
        .send(ClientMessage::UpdateSettings { settings })
        .await
}

#[tauri::command]
async fn set_integration_paused(
    state: State<'_, BridgeState>,
    paused: bool,
) -> Result<(), String> {
    state
        .0
        .send(ClientMessage::SetIntegrationPaused { paused })
        .await
}

#[tauri::command]
async fn hide_main_window(app: tauri::AppHandle) -> Result<(), String> {
    let _ = app.emit("fileops://auto-revealed", false);
    if let Some(win) = app.get_webview_window("main") {
        win.hide().map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
async fn show_main_window(app: tauri::AppHandle) -> Result<(), String> {
    let _ = app.emit("fileops://auto-revealed", false);
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.maximize();
        win.show().map_err(|e| e.to_string())?;
        win.set_focus().map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
async fn set_window_theme(app: tauri::AppHandle, theme: String) -> Result<(), String> {
    if let Some(win) = app.get_webview_window("main") {
        let next = match theme.as_str() {
            "dark" => Some(tauri::Theme::Dark),
            "light" => Some(tauri::Theme::Light),
            _ => None,
        };
        win.set_theme(next).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Launches the Tauri application with pre-warmed hidden WebView2 window (< 150 ms show latency).
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let bridge = PipeBridge::new();
    let bridge_for_setup = Arc::clone(&bridge);

    let result = tauri::Builder::default()
        .manage(BridgeState(bridge))
        .invoke_handler(tauri::generate_handler![
            send_ipc_command,
            query_queue,
            query_history,
            clear_history,
            undo_operation,
            redo_operation,
            pause_operation,
            resume_operation,
            cancel_operation,
            set_operation_priority,
            resolve_conflict,
            resolve_delete,
            resolve_error,
            update_settings,
            set_integration_paused,
            hide_main_window,
            show_main_window,
            set_window_theme,
        ])
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .setup(move |app| {
            bridge_for_setup.start(app.handle().clone());
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.set_title("FileOps");
                let _ = window.set_theme(None);
                // If launched interactively without `--background`, open maximized immediately.
                let is_bg = std::env::args().any(|a| a == "--background");
                if !is_bg {
                    let _ = window.maximize();
                    let _ = window.show();
                }
            }
            Ok(())
        })
        .run(tauri::generate_context!());

    if let Err(err) = result {
        eprintln!("FileOps UI exited with error: {err}");
    }
}
