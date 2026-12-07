//! High-performance Windows file/directory deletion & Recycle Bin ($R/$I v2) writer.

use std::ffi::{c_void, OsStr};
use std::fs;
use std::io::{self, Write};
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use fileops_ipc::{current_user_sid_string, DeleteMode, ErrorResolution};
use uuid::Uuid;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, DeleteFileW, FileDispositionInfoEx, MoveFileExW, RemoveDirectoryW,
    SetFileAttributesW, SetFileInformationByHandle, DELETE, FILE_ATTRIBUTE_NORMAL,
    FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
    FILE_DISPOSITION_FLAG_POSIX_SEMANTICS, FILE_DISPOSITION_INFO_EX,
    FILE_DISPOSITION_INFO_EX_FLAGS, FILE_FLAGS_AND_ATTRIBUTES,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_WRITE,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, MOVEFILE_REPLACE_EXISTING,
    OPEN_EXISTING,
};

use crate::enumerator::DiscoveredItem;
use crate::path::{to_display_path, to_extended_path, to_wide_nul, volume_root};
use crate::prompts::{AtomicProgress, EngineCallbacks, OperationControl, StickyDecisions};

static RECYCLE_SEQ: AtomicU64 = AtomicU64::new(1);

struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: `self.0` is an owned Win32 handle.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

/// Record of a Recycle Bin move, enabling instant Undo.
#[derive(Debug, Clone)]
pub struct RecycledRecord {
    /// Original display path.
    pub original_path: PathBuf,
    /// Path of the `$R...` item inside `$Recycle.Bin`.
    pub r_path: PathBuf,
    /// Path of the `$I...` metadata file inside `$Recycle.Bin`.
    pub i_path: PathBuf,
}

/// Deletes a single item permanently, securely, or to the Recycle Bin.
#[allow(clippy::too_many_arguments)]
pub fn delete_item(
    op_id: Uuid,
    item: &DiscoveredItem,
    mode: DeleteMode,
    progress: &AtomicProgress,
    control: &OperationControl,
    sticky: &StickyDecisions,
    callbacks: &dyn EngineCallbacks,
) -> Result<Option<RecycledRecord>, io::Error> {
    if !control.wait_if_paused() {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
    }

    let display_name = item
        .relative_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    progress.try_set_current_item(&display_name, item.size_bytes);

    loop {
        if !control.wait_if_paused() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }

        let res = match mode {
            DeleteMode::Permanent => permanent_delete(&item.source_path, item.is_dir).map(|()| None),
            DeleteMode::Secure => {
                if !item.is_dir && !item.is_reparse_point {
                    secure_overwrite(&item.source_path, item.size_bytes)?;
                }
                permanent_delete(&item.source_path, item.is_dir).map(|()| None)
            }
            DeleteMode::RecycleBin | DeleteMode::Ask => {
                move_to_recycle_bin(&item.source_path, item.size_bytes).map(Some)
            }
        };

        match res {
            Ok(rec) => {
                progress.items_done.fetch_add(1, Ordering::Relaxed);
                progress
                    .bytes_done
                    .fetch_add(item.size_bytes, Ordering::Relaxed);
                return Ok(rec);
            }
            Err(err) => {
                if err.kind() == io::ErrorKind::Interrupted {
                    return Err(err);
                }
                let code = err.raw_os_error().map(|c| c as u32);
                let can_elevate = code == Some(ERROR_ACCESS_DENIED.0);
                match sticky.decide_error(
                    op_id,
                    to_display_path(&item.source_path),
                    code,
                    err.to_string(),
                    can_elevate,
                    callbacks,
                ) {
                    ErrorResolution::Retry => continue,
                    ErrorResolution::Skip | ErrorResolution::SkipAll => {
                        progress.items_skipped.fetch_add(1, Ordering::Relaxed);
                        return Ok(None);
                    }
                    ErrorResolution::Abort | ErrorResolution::Elevate => return Err(err),
                }
            }
        }
    }
}

/// Permanently deletes a file or empty directory using `FileDispositionInfoEx`
/// (POSIX semantics + ignore read-only) with fallback to `DeleteFileW`/`RemoveDirectoryW`.
pub fn permanent_delete(ext_path: &Path, is_dir: bool) -> io::Result<()> {
    let wide = to_wide_nul(ext_path.as_os_str());
    let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;

    // SAFETY: Opening with `DELETE` access only; no data read/write needed.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            DELETE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            flags,
            HANDLE::default(),
        )
    };

    if let Ok(h) = handle {
        let _guard = HandleGuard(h);
        let disp = FILE_DISPOSITION_INFO_EX {
            Flags: FILE_DISPOSITION_INFO_EX_FLAGS(
                FILE_DISPOSITION_FLAG_DELETE.0
                    | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS.0
                    | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE.0,
            ),
        };
        // SAFETY: `disp` is a valid `FILE_DISPOSITION_INFO_EX` struct.
        let ok = unsafe {
            SetFileInformationByHandle(
                h,
                FileDispositionInfoEx,
                (&disp as *const FILE_DISPOSITION_INFO_EX).cast::<c_void>(),
                size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
            )
        };
        if ok.is_ok() {
            return Ok(());
        }
    }

    // Fallback for filesystems without `FileDispositionInfoEx` (e.g. FAT32/exFAT/older SMB).
    // SAFETY: `wide` is NUL-terminated UTF-16.
    let _ = unsafe {
        SetFileAttributesW(
            PCWSTR(wide.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(FILE_ATTRIBUTE_NORMAL.0),
        )
    };
    if is_dir {
        // SAFETY: `wide` is NUL-terminated.
        unsafe { RemoveDirectoryW(PCWSTR(wide.as_ptr())) }
            .map_err(|e| io::Error::from_raw_os_error(e.code().0))
    } else {
        // SAFETY: `wide` is NUL-terminated.
        unsafe { DeleteFileW(PCWSTR(wide.as_ptr())) }
            .map_err(|e| io::Error::from_raw_os_error(e.code().0))
    }
}

fn secure_overwrite(ext_path: &Path, size_bytes: u64) -> io::Result<()> {
    if size_bytes == 0 {
        return Ok(());
    }
    let wide = to_wide_nul(ext_path.as_os_str());
    // SAFETY: Clear read-only before overwriting.
    let _ = unsafe {
        SetFileAttributesW(
            PCWSTR(wide.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(FILE_ATTRIBUTE_NORMAL.0),
        )
    };
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            FILE_GENERIC_WRITE.0,
            FILE_SHARE_READ,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            HANDLE::default(),
        )
    }
    .map_err(|e| io::Error::from_raw_os_error(e.code().0))?;
    let _guard = HandleGuard(handle);

    let zeros = vec![0u8; 64 * 1024];
    let mut remaining = size_bytes;
    while remaining > 0 {
        let chunk = (remaining as usize).min(zeros.len());
        let mut written = 0u32;
        // SAFETY: `handle` and `zeros[..chunk]` are valid.
        unsafe {
            windows::Win32::Storage::FileSystem::WriteFile(
                handle,
                Some(&zeros[..chunk]),
                Some(&mut written),
                None,
            )
        }
        .map_err(|e| io::Error::from_raw_os_error(e.code().0))?;
        if written == 0 {
            break;
        }
        remaining = remaining.saturating_sub(u64::from(written));
    }
    Ok(())
}

/// Moves a file or directory to `<Volume>:\$Recycle.Bin\<UserSID>\` using Windows v2 `$R/$I` format.
///
/// Explorer can natively inspect and restore items written by this function.
pub fn move_to_recycle_bin(ext_path: &Path, size_bytes: u64) -> io::Result<RecycledRecord> {
    let display = to_display_path(ext_path);
    let root = volume_root(Path::new(&display))
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;

    // Network/UNC shares do not have a local `$Recycle.Bin`.
    if root.starts_with(r"\\") {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Network shares do not support local Recycle Bin; use permanent delete",
        ));
    }

    let sid = current_user_sid_string()
        .map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, e.to_string()))?;
    let recycle_dir = to_extended_path(&PathBuf::from(format!(r"{root}$Recycle.Bin\{sid}")));
    fs::create_dir_all(&recycle_dir)?;

    let ext = Path::new(&display)
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();

    let (token, r_path, i_path) = allocate_recycle_pair(&recycle_dir, &ext);
    let _ = token;

    // Write `$I<id><ext>` metadata file first (Windows v2 format).
    let i_bytes = encode_recycle_info_v2(&display, size_bytes, current_win32_filetime());
    let mut i_file = fs::File::create(&i_path)?;
    i_file.write_all(&i_bytes)?;
    drop(i_file);

    // Atomically rename/move source item to `$R<id><ext>`.
    let src_wide = to_wide_nul(ext_path.as_os_str());
    let r_wide = to_wide_nul(r_path.as_os_str());
    // SAFETY: Both paths are NUL-terminated UTF-16.
    let move_res = unsafe {
        MoveFileExW(
            PCWSTR(src_wide.as_ptr()),
            PCWSTR(r_wide.as_ptr()),
            MOVEFILE_REPLACE_EXISTING,
        )
    };

    if let Err(e) = move_res {
        let _ = fs::remove_file(&i_path);
        return Err(io::Error::from_raw_os_error(e.code().0));
    }

    Ok(RecycledRecord {
        original_path: PathBuf::from(display),
        r_path,
        i_path,
    })
}

/// Restores a previously recycled item back to its original path (for Undo).
pub fn restore_recycled_record(record: &RecycledRecord) -> io::Result<()> {
    if let Some(parent) = record.original_path.parent() {
        fs::create_dir_all(to_extended_path(parent))?;
    }
    let r_wide = to_wide_nul(record.r_path.as_os_str());
    let orig_ext = to_extended_path(&record.original_path);
    let orig_wide = to_wide_nul(orig_ext.as_os_str());
    // SAFETY: Both paths are NUL-terminated UTF-16.
    unsafe {
        MoveFileExW(
            PCWSTR(r_wide.as_ptr()),
            PCWSTR(orig_wide.as_ptr()),
            MOVEFILE_REPLACE_EXISTING,
        )
    }
    .map_err(|e| io::Error::from_raw_os_error(e.code().0))?;

    let _ = fs::remove_file(&record.i_path);
    Ok(())
}

/// Encodes a Windows Vista/10/11 `$I` version-2 Recycle Bin metadata header.
pub fn encode_recycle_info_v2(original_display_path: &str, file_size: u64, deletion_ft: u64) -> Vec<u8> {
    let utf16: Vec<u16> = OsStr::new(original_display_path)
        .encode_wide()
        .chain(Some(0))
        .collect();
    let char_count = utf16.len() as u32;

    let mut out = Vec::with_capacity(28 + utf16.len() * 2);
    out.extend_from_slice(&2u64.to_le_bytes()); // Version 2
    out.extend_from_slice(&file_size.to_le_bytes());
    out.extend_from_slice(&deletion_ft.to_le_bytes());
    out.extend_from_slice(&char_count.to_le_bytes());
    for unit in utf16 {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

fn allocate_recycle_pair(recycle_dir: &Path, ext: &str) -> (String, PathBuf, PathBuf) {
    loop {
        let seq = RECYCLE_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let token = format!("{:06X}", (seq ^ u64::from(pid)) & 0xFF_FFFF);
        let r_path = recycle_dir.join(format!("$R{token}{ext}"));
        let i_path = recycle_dir.join(format!("$I{token}{ext}"));
        if !r_path.exists() && !i_path.exists() {
            return (token, r_path, i_path);
        }
    }
}

fn current_win32_filetime() -> u64 {
    const EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;
    let now_100ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| (d.as_nanos() / 100) as u64)
        .unwrap_or(0);
    now_100ns.saturating_add(EPOCH_DIFF_100NS)
}
