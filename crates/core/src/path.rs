//! Extended-length path (`\\?\`) and volume helpers for Windows.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use thiserror::Error;
use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::GetVolumePathNameW;

/// Errors returned by path and volume utilities.
#[derive(Debug, Error)]
pub enum PathError {
    /// Path could not be represented or resolved on Windows.
    #[error("invalid path '{path}': {reason}")]
    Invalid {
        /// Original path string.
        path: String,
        /// Failure reason.
        reason: String,
    },
}

/// Converts a Rust `OsStr` to a NUL-terminated UTF-16 vector for Win32 APIs.
pub fn to_wide_nul(s: &OsStr) -> Vec<u16> {
    let mut wide: Vec<u16> = s.encode_wide().collect();
    wide.push(0);
    wide
}

/// Converts a path into a Windows extended-length path (`\\?\` or `\\?\UNC\`)
/// so operations bypass the legacy 260-character `MAX_PATH` limit.
pub fn to_extended_path(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if s.starts_with(r"\\?\") {
        return path.to_path_buf();
    }
    if let Some(unc_tail) = s.strip_prefix(r"\\") {
        return PathBuf::from(format!(r"\\?\UNC\{unc_tail}"));
    }
    // Normalize forward slashes to backslashes for Win32 `\\?\` paths.
    let normalized = s.replace('/', "\\");
    if normalized.len() >= 2 && normalized.as_bytes()[1] == b':' {
        return PathBuf::from(format!(r"\\?\{normalized}"));
    }
    path.to_path_buf()
}

/// Strips the `\\?\` or `\\?\UNC\` prefix for display purposes.
pub fn to_display_path(path: &Path) -> String {
    let s = path.to_string_lossy();
    if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{unc}");
    }
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        return stripped.to_owned();
    }
    s.into_owned()
}

/// Extracts the Windows volume mount point (e.g., `C:\` or `\\server\share\`) for a path.
pub fn volume_root(path: &Path) -> Result<String, PathError> {
    let display = to_display_path(path);
    if display.starts_with(r"\\") {
        let parts: Vec<&str> = display.trim_start_matches('\\').split('\\').collect();
        if parts.len() >= 2 {
            return Ok(format!(r"\\{}\{}", parts[0], parts[1]));
        }
    }

    let wide = to_wide_nul(OsStr::new(&display));
    let mut out_buf = vec![0u16; 512];
    // SAFETY: `wide` is NUL-terminated and `out_buf` has 512 UTF-16 code units.
    let ok = unsafe { GetVolumePathNameW(PCWSTR(wide.as_ptr()), &mut out_buf) };
    if ok.is_ok() {
        let end = out_buf.iter().position(|&c| c == 0).unwrap_or(out_buf.len());
        let root = String::from_utf16_lossy(&out_buf[..end]);
        if !root.is_empty() {
            return Ok(root);
        }
    }

    // Fallback to drive letter if path does not yet exist on disk.
    let bytes = display.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Ok(format!(r"{}:\", (bytes[0] as char).to_ascii_uppercase()));
    }

    Err(PathError::Invalid {
        path: display,
        reason: "unable to determine volume root".to_owned(),
    })
}

/// Returns `true` when both paths reside on the same Windows volume.
pub fn is_same_volume(a: &Path, b: &Path) -> bool {
    match (volume_root(a), volume_root(b)) {
        (Ok(va), Ok(vb)) => va.eq_ignore_ascii_case(&vb),
        _ => false,
    }
}

/// Generates an auto-renamed sibling path (`name (2).ext`, `name (3).ext`, ...).
pub fn next_keep_both_path(dest: &Path) -> PathBuf {
    let parent = dest.parent().unwrap_or_else(|| Path::new(""));
    let stem = dest
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_owned());
    let ext = dest
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();

    for idx in 2..100_000u32 {
        let candidate = parent.join(format!("{stem} ({idx}){ext}"));
        if !to_extended_path(&candidate).exists() {
            return candidate;
        }
    }
    parent.join(format!("{stem} (copy){ext}"))
}
