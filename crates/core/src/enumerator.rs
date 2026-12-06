//! Streaming directory enumerator using `FindFirstFileExW`
//! (`FindExInfoBasic` + `FIND_FIRST_EX_LARGE_FETCH`).

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use crossbeam_channel::Sender;
use fileops_ipc::{MediaType, SymlinkPolicy};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{ERROR_NO_MORE_FILES, HANDLE};
use windows::Win32::Storage::FileSystem::{
    FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW,
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SPARSE_FILE,
    FIND_FIRST_EX_LARGE_FETCH, WIN32_FIND_DATAW,
};

use crate::path::{to_extended_path, to_wide_nul};

/// A discovered file or directory item emitted by the streaming enumerator.
#[derive(Debug, Clone)]
pub struct DiscoveredItem {
    /// Full extended-length source path.
    pub source_path: PathBuf,
    /// Relative path from the root source item.
    pub relative_path: PathBuf,
    /// File size in bytes (0 for directories).
    pub size_bytes: u64,
    /// Raw Win32 `dwFileAttributes`.
    pub attributes: u32,
    /// True if item is a directory.
    pub is_dir: bool,
    /// True if item is a reparse point (symlink/junction).
    pub is_reparse_point: bool,
    /// True if item is a sparse file.
    pub is_sparse: bool,
    /// Creation time (Win32 FILETIME).
    pub creation_time: u64,
    /// Last access time (Win32 FILETIME).
    pub last_access_time: u64,
    /// Last write time (Win32 FILETIME).
    pub last_write_time: u64,
}

/// Shared atomic discovery counters updated during streaming enumeration.
#[derive(Debug, Default)]
pub struct DiscoveryCounters {
    /// Total items discovered so far.
    pub items_total: AtomicU64,
    /// Total bytes discovered so far.
    pub bytes_total: AtomicU64,
    /// True once enumeration has completed.
    pub completed: AtomicBool,
}

struct FindHandleGuard(HANDLE);

impl Drop for FindHandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` was returned by `FindFirstFileExW`.
            let _ = unsafe { FindClose(self.0) };
        }
    }
}

/// Streams all files and directories from `sources` into `tx` without waiting for full scan completion.
///
/// For `bottom_up == true` (used by permanent delete), directories are emitted after their children.
pub fn stream_enumerate(
    sources: &[PathBuf],
    symlink_policy: SymlinkPolicy,
    media_type: MediaType,
    bottom_up: bool,
    counters: &Arc<DiscoveryCounters>,
    cancel_flag: &AtomicBool,
    tx: &Sender<DiscoveredItem>,
) {
    for root in sources {
        if cancel_flag.load(Ordering::Relaxed) {
            break;
        }
        let ext_root = to_extended_path(root);
        let root_name = root
            .file_name()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("item"));
        enumerate_entry(
            &ext_root,
            &root_name,
            symlink_policy,
            media_type,
            bottom_up,
            counters,
            cancel_flag,
            tx,
        );
    }
    counters.completed.store(true, Ordering::Release);
}

#[allow(clippy::too_many_arguments)]
fn enumerate_entry(
    ext_path: &Path,
    rel_path: &Path,
    symlink_policy: SymlinkPolicy,
    media_type: MediaType,
    bottom_up: bool,
    counters: &Arc<DiscoveryCounters>,
    cancel_flag: &AtomicBool,
    tx: &Sender<DiscoveredItem>,
) {
    if cancel_flag.load(Ordering::Relaxed) {
        return;
    }

    let wide = to_wide_nul(ext_path.as_os_str());
    let mut data = WIN32_FIND_DATAW::default();
    // SAFETY: `wide` is NUL-terminated UTF-16; `data` is zero-initialized.
    let handle = unsafe {
        FindFirstFileExW(
            PCWSTR(wide.as_ptr()),
            FindExInfoBasic,
            (&mut data as *mut WIN32_FIND_DATAW).cast(),
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_LARGE_FETCH,
        )
    };

    let Ok(handle) = handle else {
        return;
    };
    let _guard = FindHandleGuard(handle);

    let item = build_item(ext_path.to_path_buf(), rel_path.to_path_buf(), &data);
    process_discovered_item(
        item,
        symlink_policy,
        media_type,
        bottom_up,
        counters,
        cancel_flag,
        tx,
    );
}

#[allow(clippy::too_many_arguments)]
fn process_discovered_item(
    item: DiscoveredItem,
    symlink_policy: SymlinkPolicy,
    media_type: MediaType,
    bottom_up: bool,
    counters: &Arc<DiscoveryCounters>,
    cancel_flag: &AtomicBool,
    tx: &Sender<DiscoveredItem>,
) {
    if item.is_reparse_point && symlink_policy == SymlinkPolicy::Skip {
        return;
    }

    if item.is_dir {
        if item.is_reparse_point && symlink_policy == SymlinkPolicy::CopyLink {
            counters.items_total.fetch_add(1, Ordering::Relaxed);
            let _ = tx.send(item);
            return;
        }

        if !bottom_up {
            counters.items_total.fetch_add(1, Ordering::Relaxed);
            let _ = tx.send(item.clone());
        }

        enumerate_directory_children(
            &item.source_path,
            &item.relative_path,
            symlink_policy,
            media_type,
            bottom_up,
            counters,
            cancel_flag,
            tx,
        );

        if bottom_up {
            counters.items_total.fetch_add(1, Ordering::Relaxed);
            let _ = tx.send(item);
        }
    } else {
        counters.items_total.fetch_add(1, Ordering::Relaxed);
        counters
            .bytes_total
            .fetch_add(item.size_bytes, Ordering::Relaxed);
        let _ = tx.send(item);
    }
}

#[allow(clippy::too_many_arguments)]
fn enumerate_directory_children(
    dir_ext_path: &Path,
    dir_rel_path: &Path,
    symlink_policy: SymlinkPolicy,
    media_type: MediaType,
    bottom_up: bool,
    counters: &Arc<DiscoveryCounters>,
    cancel_flag: &AtomicBool,
    tx: &Sender<DiscoveredItem>,
) {
    let mut pattern = dir_ext_path.as_os_str().to_os_string();
    pattern.push(r"\*");
    let wide = to_wide_nul(&pattern);
    let mut data = WIN32_FIND_DATAW::default();

    // SAFETY: `wide` is a valid NUL-terminated search pattern (`\\?\...\*`).
    let handle = unsafe {
        FindFirstFileExW(
            PCWSTR(wide.as_ptr()),
            FindExInfoBasic,
            (&mut data as *mut WIN32_FIND_DATAW).cast(),
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_LARGE_FETCH,
        )
    };
    let Ok(handle) = handle else {
        return;
    };
    let _guard = FindHandleGuard(handle);

    let mut subdirs: Vec<DiscoveredItem> = Vec::new();
    let mut files: Vec<DiscoveredItem> = Vec::new();

    loop {
        if cancel_flag.load(Ordering::Relaxed) {
            break;
        }
        let name = extract_file_name(&data.cFileName);
        if name != "." && name != ".." {
            let child_src = dir_ext_path.join(&name);
            let child_rel = dir_rel_path.join(&name);
            let item = build_item(child_src, child_rel, &data);

            if media_type == MediaType::Hdd {
                if item.is_dir {
                    subdirs.push(item);
                } else {
                    files.push(item);
                }
            } else if item.is_dir {
                subdirs.push(item);
            } else {
                if !(item.is_reparse_point && symlink_policy == SymlinkPolicy::Skip) {
                    counters.items_total.fetch_add(1, Ordering::Relaxed);
                    counters
                        .bytes_total
                        .fetch_add(item.size_bytes, Ordering::Relaxed);
                    let _ = tx.send(item);
                }
            }
        }

        // SAFETY: `handle` is valid and `data` is writable.
        if let Err(err) = unsafe { FindNextFileW(handle, &mut data) } {
            if err.code() == ERROR_NO_MORE_FILES.to_hresult() {
                break;
            }
            break;
        }
    }

    // For HDDs, emit files in directory-sorted order before recursing into subdirectories.
    if media_type == MediaType::Hdd {
        files.sort_by(|a, b| a.source_path.cmp(&b.source_path));
        for f in files {
            if !(f.is_reparse_point && symlink_policy == SymlinkPolicy::Skip) {
                counters.items_total.fetch_add(1, Ordering::Relaxed);
                counters
                    .bytes_total
                    .fetch_add(f.size_bytes, Ordering::Relaxed);
                let _ = tx.send(f);
            }
        }
        subdirs.sort_by(|a, b| a.source_path.cmp(&b.source_path));
    }

    for subdir in subdirs {
        if cancel_flag.load(Ordering::Relaxed) {
            break;
        }
        process_discovered_item(
            subdir,
            symlink_policy,
            media_type,
            bottom_up,
            counters,
            cancel_flag,
            tx,
        );
    }
}

fn extract_file_name(raw: &[u16; 260]) -> OsString {
    let len = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
    OsString::from_wide(&raw[..len])
}

fn build_item(source_path: PathBuf, relative_path: PathBuf, data: &WIN32_FIND_DATAW) -> DiscoveredItem {
    let attrs = data.dwFileAttributes;
    let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY.0) != 0;
    let is_reparse_point = (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0;
    let is_sparse = (attrs & FILE_ATTRIBUTE_SPARSE_FILE.0) != 0;
    let size_bytes = if is_dir {
        0
    } else {
        (u64::from(data.nFileSizeHigh) << 32) | u64::from(data.nFileSizeLow)
    };

    let creation_time =
        (u64::from(data.ftCreationTime.dwHighDateTime) << 32) | u64::from(data.ftCreationTime.dwLowDateTime);
    let last_access_time =
        (u64::from(data.ftLastAccessTime.dwHighDateTime) << 32) | u64::from(data.ftLastAccessTime.dwLowDateTime);
    let last_write_time =
        (u64::from(data.ftLastWriteTime.dwHighDateTime) << 32) | u64::from(data.ftLastWriteTime.dwLowDateTime);

    DiscoveredItem {
        source_path,
        relative_path,
        size_bytes,
        attributes: attrs,
        is_dir,
        is_reparse_point,
        is_sparse,
        creation_time,
        last_access_time,
        last_write_time,
    }
}
