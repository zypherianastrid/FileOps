//! Non-blocking Named Pipe client for Explorer shell extension -> FileOpsService IPC.

use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

use fileops_ipc::{
    read_frame, user_pipe_name, write_frame, ClientMessage, DeleteMode, OperationKind,
    OperationOptions, ServerMessage, PROTOCOL_VERSION,
};
use uuid::Uuid;
use windows::core::PCWSTR;
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::Pipes::WaitNamedPipeW;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

use crate::com::DLL_HMODULE;

/// Fast fail-open check: returns `true` only if `FileOpsService` responds within ~50 ms
/// and `integration_paused == false`.
pub fn is_service_active() -> bool {
    let Ok(pipe_name) = user_pipe_name() else {
        return false;
    };
    let wide: Vec<u16> = OsStr::new(&pipe_name).encode_wide().chain(Some(0)).collect();

    let mut file = None;
    for timeout_ms in [25u32, 50u32] {
        // SAFETY: `wide` is NUL-terminated UTF-16; short timeout prevents blocking Explorer UI.
        if !unsafe { WaitNamedPipeW(PCWSTR(wide.as_ptr()), timeout_ms) }.as_bool() {
            return false;
        }
        if let Ok(opened) = OpenOptions::new().read(true).write(true).open(&pipe_name) {
            file = Some(opened);
            break;
        }
    }
    let Some(mut file) = file else {
        return false;
    };

    let hello = ClientMessage::Hello {
        protocol_version: PROTOCOL_VERSION,
        client_pid: std::process::id(),
        client_name: "fileops-shellext".to_owned(),
    };
    if write_frame(&mut file, &hello).is_err() {
        return false;
    }
    match read_frame::<_, ServerMessage>(&mut file) {
        Ok(ServerMessage::HelloAck {
            integration_paused, ..
        }) => !integration_paused,
        _ => false,
    }
}

/// Attempts to start `fileops-service.exe` from the DLL's installation directory.
fn ensure_service_running(pipe_wide: &[u16]) -> bool {
    if unsafe { WaitNamedPipeW(PCWSTR(pipe_wide.as_ptr()), 100) }.as_bool() {
        return true;
    }
    let mut buf = vec![0u16; 32_768];
    let len = unsafe { GetModuleFileNameW(DLL_HMODULE, &mut buf) };
    if len == 0 {
        return false;
    }
    let dll_path = PathBuf::from(String::from_utf16_lossy(&buf[..len as usize]));
    if let Some(dir) = dll_path.parent() {
        let svc_exe = dir.join("fileops-service.exe");
        if svc_exe.exists() {
            if let Err(err) = Command::new(&svc_exe)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
            {
                // ERROR_ELEVATION_REQUIRED (740) when service manifest requires Administrator.
                if err.raw_os_error() == Some(740) {
                    let verb: Vec<u16> = OsStr::new("runas").encode_wide().chain(Some(0)).collect();
                    let file: Vec<u16> = svc_exe.as_os_str().encode_wide().chain(Some(0)).collect();
                    // SAFETY: `verb` and `file` are NUL-terminated UTF-16 strings.
                    unsafe {
                        ShellExecuteW(
                            None,
                            PCWSTR(verb.as_ptr()),
                            PCWSTR(file.as_ptr()),
                            PCWSTR::null(),
                            PCWSTR::null(),
                            SW_HIDE,
                        );
                    }
                }
            }
            // Wait up to 1.5s for pipe server initialization.
            for _ in 0..15 {
                if unsafe { WaitNamedPipeW(PCWSTR(pipe_wide.as_ptr()), 100) }.as_bool() {
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    }
    false
}

/// Dispatches a file operation to `FileOpsService` over the per-user Named Pipe.
pub fn dispatch_operation(
    kind: OperationKind,
    sources: Vec<String>,
    destination: Option<String>,
    delete_mode: Option<DeleteMode>,
) -> Result<Uuid, String> {
    if sources.is_empty() {
        return Err("No source paths selected".to_owned());
    }
    let pipe_name = user_pipe_name().map_err(|e| e.to_string())?;
    let wide: Vec<u16> = OsStr::new(&pipe_name).encode_wide().chain(Some(0)).collect();
    if !ensure_service_running(&wide) {
        return Err("FileOpsService is not running".to_owned());
    }

    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&pipe_name)
        .map_err(|e| format!("Failed to open FileOpsService pipe: {e}"))?;

    let req_id = Uuid::new_v4();
    let msg = ClientMessage::StartOperation {
        request_id: req_id,
        kind,
        sources,
        destination,
        delete_mode,
        options: OperationOptions::default(),
    };
    write_frame(&mut file, &msg).map_err(|e| e.to_string())?;

    match read_frame::<_, ServerMessage>(&mut file).map_err(|e| e.to_string())? {
        ServerMessage::OperationAccepted { op_id, .. } => Ok(op_id),
        ServerMessage::RequestRejected { message, .. } => Err(message),
        other => Err(format!("Unexpected response from service: {other:?}")),
    }
}
