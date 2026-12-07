//! Persistent user settings and elevated Windows logon auto-start registration.

use std::ffi::{c_void, OsStr};
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use fileops_ipc::UserSettings;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::{
    GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE_NAME: &str = "FileOpsService";
const AUTOSTART_TASK_NAME: &str = "FileOpsServiceAutoStart";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Returns the per-user FileOps data directory (`%LOCALAPPDATA%\FileOps`).
pub fn default_data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("FileOps")
}

/// Loads `UserSettings` from `path`, returning defaults if not yet created.
pub fn load_settings(path: &Path) -> UserSettings {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
        Err(_) => UserSettings::default(),
    }
}

/// Atomically persists `UserSettings` to `path` via temp-file + rename.
pub fn save_settings(path: &Path, settings: &UserSettings) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    let data = serde_json::to_vec_pretty(settings)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    fs::write(&tmp, data)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

/// Returns `true` if the current process token is elevated (running as Administrator).
pub fn is_current_process_elevated() -> bool {
    let mut token = HANDLE::default();
    // SAFETY: `GetCurrentProcess` returns a pseudo-handle; `token` receives the process token.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.is_err() {
        return false;
    }
    let mut elevation = TOKEN_ELEVATION::default();
    let mut ret_len = 0u32;
    let res = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            Some((&mut elevation as *mut TOKEN_ELEVATION).cast::<c_void>()),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        )
    };
    let _ = unsafe { CloseHandle(token) };
    res.is_ok() && elevation.TokenIsElevated != 0
}

/// Registers or removes an elevated Windows Scheduled Task (`FileOpsServiceAutoStart`)
/// so `fileops-service.exe` starts automatically as Administrator at user logon.
pub fn apply_auto_start(enabled: bool) -> Result<(), String> {
    remove_legacy_run_value();

    if enabled {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let tr = format!("\"{}\"", exe.display());
        let output = Command::new("schtasks.exe")
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "/Create",
                "/TN",
                AUTOSTART_TASK_NAME,
                "/TR",
                &tr,
                "/SC",
                "ONLOGON",
                "/RL",
                "HIGHEST",
                "/F",
            ])
            .output()
            .map_err(|e| format!("Failed to invoke schtasks.exe: {e}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!("schtasks /Create failed: {}", stderr.trim()));
        }
    } else {
        let _ = Command::new("schtasks.exe")
            .creation_flags(CREATE_NO_WINDOW)
            .args(["/Delete", "/TN", AUTOSTART_TASK_NAME, "/F"])
            .output();
    }
    Ok(())
}

fn remove_legacy_run_value() {
    let subkey_w = to_wide_nul(OsStr::new(RUN_SUBKEY));
    let val_w = to_wide_nul(OsStr::new(RUN_VALUE_NAME));
    let mut hkey = HKEY::default();
    if unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        )
    }
    .is_ok()
    {
        let _ = unsafe { RegDeleteValueW(hkey, PCWSTR(val_w.as_ptr())) };
        let _ = unsafe { RegCloseKey(hkey) };
    }
}

fn to_wide_nul(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}
