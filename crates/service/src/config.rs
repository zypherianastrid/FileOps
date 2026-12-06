//! Persistent user settings and per-user Windows auto-start registration.

use std::ffi::OsStr;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use fileops_ipc::UserSettings;
use windows::core::PCWSTR;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
};

const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE_NAME: &str = "FileOpsService";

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

/// Registers or removes `HKCU\...\Run\FileOpsService` for per-user logon auto-start.
pub fn apply_auto_start(enabled: bool) -> Result<(), String> {
    let subkey_w = to_wide_nul(OsStr::new(RUN_SUBKEY));
    let val_w = to_wide_nul(OsStr::new(RUN_VALUE_NAME));
    let mut hkey = HKEY::default();

    // SAFETY: `subkey_w` is NUL-terminated UTF-16; `hkey` receives the opened key.
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            0,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        )
    };
    if status.is_err() {
        return Err(format!("RegCreateKeyExW failed: {:?}", status));
    }

    let res = if enabled {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let cmd = format!("\"{}\"", exe.display());
        let cmd_w = to_wide_nul(OsStr::new(&cmd));
        let byte_slice = unsafe {
            std::slice::from_raw_parts(cmd_w.as_ptr().cast::<u8>(), cmd_w.len() * 2)
        };
        // SAFETY: `hkey` is open with `KEY_SET_VALUE`, `byte_slice` is NUL-terminated UTF-16LE.
        unsafe {
            RegSetValueExW(
                hkey,
                PCWSTR(val_w.as_ptr()),
                0,
                REG_SZ,
                Some(byte_slice),
            )
        }
    } else {
        // SAFETY: `hkey` is open with `KEY_SET_VALUE`.
        unsafe { RegDeleteValueW(hkey, PCWSTR(val_w.as_ptr())) }
    };

    // SAFETY: `hkey` was opened by `RegCreateKeyExW`.
    let _ = unsafe { RegCloseKey(hkey) };

    if res.is_err() && enabled {
        return Err(format!("RegSetValueExW failed: {:?}", res));
    }
    Ok(())
}

fn to_wide_nul(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}
