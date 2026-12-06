//! Fail-open service watchdog and non-blocking Named Pipe command dispatcher.
//!
//! Guarantees that if `FileOpsService` stops, crashes, or `integration_paused`
//! is enabled, Explorer immediately falls back to native Windows behavior.

use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, OnceLock};
use std::time::Duration;

use fileops_ipc::{
    read_frame, user_pipe_name, write_frame, ClientMessage, DeleteMode, OperationKind,
    OperationOptions, ServerMessage, PROTOCOL_VERSION,
};
use uuid::Uuid;
use windows::core::PCWSTR;
use windows::Win32::System::Pipes::WaitNamedPipeW;

static SERVICE_HEALTHY: AtomicBool = AtomicBool::new(false);
static INTEGRATION_PAUSED: AtomicBool = AtomicBool::new(false);
static BUILD_SUPPORTED: AtomicBool = AtomicBool::new(true);
static WATCHDOG_STOP: AtomicBool = AtomicBool::new(false);

/// Command queued from Explorer's UI thread to the background pipe worker.
#[derive(Debug, Clone)]
pub struct HookCommand {
    /// Operation kind.
    pub kind: OperationKind,
    /// Selected source paths.
    pub sources: Vec<String>,
    /// Destination directory (for Paste/Move).
    pub destination: Option<String>,
    /// Delete mode (for Delete).
    pub delete_mode: Option<DeleteMode>,
}

static DISPATCH_TX: OnceLock<mpsc::SyncSender<HookCommand>> = OnceLock::new();

/// Sets whether the current Windows build passed compatibility checks.
pub fn set_build_supported(supported: bool) {
    BUILD_SUPPORTED.store(supported, Ordering::Release);
}

/// Fast lock-free predicate checked on every intercepted Explorer key/UI event.
///
/// Returns `true` ONLY when build is supported, `FileOpsService` is alive,
/// and the user has not enabled "Pause Integration".
pub fn should_intercept() -> bool {
    BUILD_SUPPORTED.load(Ordering::Acquire)
        && SERVICE_HEALTHY.load(Ordering::Acquire)
        && !INTEGRATION_PAUSED.load(Ordering::Acquire)
}

/// Starts the background watchdog and non-blocking command dispatcher thread.
pub fn start_watchdog() {
    let _ = DISPATCH_TX.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<HookCommand>(64);
        std::thread::Builder::new()
            .name("fileops-hook-dispatcher".to_owned())
            .spawn(move || {
                while let Ok(cmd) = rx.recv() {
                    let _ = send_command_to_service(cmd);
                }
            })
            .ok();

        WATCHDOG_STOP.store(false, Ordering::Release);
        std::thread::Builder::new()
            .name("fileops-hook-watchdog".to_owned())
            .spawn(|| {
                while !WATCHDOG_STOP.load(Ordering::Acquire) {
                    let (healthy, paused) = probe_service_health();
                    SERVICE_HEALTHY.store(healthy, Ordering::Release);
                    INTEGRATION_PAUSED.store(paused, Ordering::Release);
                    std::thread::sleep(Duration::from_millis(1500));
                }
            })
            .ok();

        tx
    });
}

/// Stops the watchdog thread cleanly on DLL detach.
pub fn stop_watchdog() {
    WATCHDOG_STOP.store(true, Ordering::Release);
    SERVICE_HEALTHY.store(false, Ordering::Release);
}

/// Queues an intercepted Explorer action without blocking Explorer's UI thread.
pub fn enqueue_hook_command(cmd: HookCommand) -> bool {
    if !should_intercept() {
        return false;
    }
    match DISPATCH_TX.get() {
        Some(tx) => tx.try_send(cmd).is_ok(),
        None => false,
    }
}

/// Performs a single non-blocking health probe (`Hello` -> `HelloAck`) with 20 ms timeout.
pub fn probe_service_health() -> (bool, bool) {
    let Ok(pipe_name) = user_pipe_name() else {
        return (false, false);
    };
    let wide: Vec<u16> = OsStr::new(&pipe_name).encode_wide().chain(Some(0)).collect();
    // SAFETY: `wide` is NUL-terminated UTF-16; 20 ms timeout ensures fail-open responsiveness.
    if !unsafe { WaitNamedPipeW(PCWSTR(wide.as_ptr()), 20) }.as_bool() {
        return (false, false);
    }

    let Ok(mut file) = OpenOptions::new().read(true).write(true).open(&pipe_name) else {
        return (false, false);
    };
    let hello = ClientMessage::Hello {
        protocol_version: PROTOCOL_VERSION,
        client_pid: std::process::id(),
        client_name: "fileops-hook".to_owned(),
    };
    if write_frame(&mut file, &hello).is_err() {
        return (false, false);
    }
    match read_frame::<_, ServerMessage>(&mut file) {
        Ok(ServerMessage::HelloAck {
            integration_paused, ..
        }) => (true, integration_paused),
        _ => (false, false),
    }
}

fn send_command_to_service(cmd: HookCommand) -> Result<(), String> {
    let pipe_name = user_pipe_name().map_err(|e| e.to_string())?;
    let wide: Vec<u16> = OsStr::new(&pipe_name).encode_wide().chain(Some(0)).collect();
    if !unsafe { WaitNamedPipeW(PCWSTR(wide.as_ptr()), 250) }.as_bool() {
        SERVICE_HEALTHY.store(false, Ordering::Release);
        return Err("Service unavailable".to_owned());
    }
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&pipe_name)
        .map_err(|e| e.to_string())?;

    let msg = ClientMessage::StartOperation {
        request_id: Uuid::new_v4(),
        kind: cmd.kind,
        sources: cmd.sources,
        destination: cmd.destination,
        delete_mode: cmd.delete_mode,
        options: OperationOptions::default(),
    };
    write_frame(&mut file, &msg).map_err(|e| e.to_string())?;
    let _ = read_frame::<_, ServerMessage>(&mut file);
    Ok(())
}
