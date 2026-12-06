//! Same-volume atomic move (rename) and safe cross-volume move.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use fileops_ipc::{ConflictResolution, FileMetadataSummary};
use uuid::Uuid;
use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING};

use crate::path::{next_keep_both_path, to_display_path, to_extended_path, to_wide_nul};
use crate::prompts::{EngineCallbacks, StickyDecisions};

/// Performs an O(1) atomic rename/move on the same volume without recursive enumeration.
///
/// Returns `Ok(Some(final_dest_path))` if moved, or `Ok(None)` if skipped due to conflict.
pub fn try_same_volume_atomic_move(
    op_id: Uuid,
    src: &Path,
    dest_dir: &Path,
    sticky: &StickyDecisions,
    callbacks: &dyn EngineCallbacks,
) -> io::Result<Option<PathBuf>> {
    let src_ext = to_extended_path(src);
    let dest_dir_ext = to_extended_path(dest_dir);
    fs::create_dir_all(&dest_dir_ext)?;

    let item_name = src
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "source has no file name"))?;
    let mut target = dest_dir_ext.join(item_name);

    if let (Ok(src_meta), Ok(dst_meta)) = (fs::metadata(&src_ext), fs::metadata(&target)) {
        if !src_meta.is_dir() && !dst_meta.is_dir() {
            let src_ms = sys_time_ms(src_meta.modified().ok());
            let dst_ms = sys_time_ms(dst_meta.modified().ok());
            let decision = sticky.decide_conflict(
                op_id,
                FileMetadataSummary {
                    path: to_display_path(&src_ext),
                    size_bytes: src_meta.len(),
                    modified_unix_ms: src_ms,
                    is_dir: false,
                },
                FileMetadataSummary {
                    path: to_display_path(&target),
                    size_bytes: dst_meta.len(),
                    modified_unix_ms: dst_ms,
                    is_dir: false,
                },
                callbacks,
            );
            match decision {
                ConflictResolution::Skip => return Ok(None),
                ConflictResolution::Overwrite => {}
                ConflictResolution::KeepBoth => {
                    target = to_extended_path(&next_keep_both_path(&target));
                }
                ConflictResolution::OverwriteIfNewer => {
                    if src_ms <= dst_ms {
                        return Ok(None);
                    }
                }
                ConflictResolution::OverwriteIfSizeDiffers => {
                    if src_meta.len() == dst_meta.len() {
                        return Ok(None);
                    }
                }
            }
        }
    }

    let src_wide = to_wide_nul(src_ext.as_os_str());
    let dst_wide = to_wide_nul(target.as_os_str());
    // SAFETY: Both paths are NUL-terminated UTF-16.
    unsafe {
        MoveFileExW(
            PCWSTR(src_wide.as_ptr()),
            PCWSTR(dst_wide.as_ptr()),
            MOVEFILE_REPLACE_EXISTING,
        )
    }
    .map_err(|e| io::Error::from_raw_os_error(e.code().0))?;

    Ok(Some(target))
}

fn sys_time_ms(t: Option<std::time::SystemTime>) -> i64 {
    t.and_then(|st| st.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
