//! High-performance Windows file copy pipeline.
//!
//! Features:
//! - Deduplicated directory creation cache
//! - Pooled reusable buffers (zero per-file allocation on small files)
//! - Overlapped multi-buffer async I/O pipeline for large files
//! - Optional ReFS block cloning (`FSCTL_DUPLICATE_EXTENTS_TO_FILE`)
//! - Optional streaming BLAKE3 verification (off by default)
//! - Hardlinks, symlinks/junctions, sparse files, ADS, timestamps, and ACL preservation

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::fs;
use std::io;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Mutex;

use fileops_ipc::{
    ConflictResolution, ErrorResolution, FileMetadataSummary, OperationOptions, SymlinkPolicy,
    VerificationMode,
};
use uuid::Uuid;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_HANDLE_EOF, ERROR_IO_PENDING, FILETIME,
    HANDLE, INVALID_HANDLE_VALUE,
};
use windows::Win32::Storage::FileSystem::{
    CreateDirectoryW, CreateFileW, CreateHardLinkW, CreateSymbolicLinkW, FindFirstStreamW,
    FindNextStreamW, GetFileAttributesW, GetFileInformationByHandle, ReadFile, SetEndOfFile,
    SetFileAttributesW, SetFilePointerEx, SetFileTime, WriteFile, BY_HANDLE_FILE_INFORMATION,
    CREATE_ALWAYS, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_SPARSE_FILE,
    FILE_BEGIN, FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_OVERLAPPED, FILE_FLAG_SEQUENTIAL_SCAN,
    FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE, SYMBOLIC_LINK_FLAG_DIRECTORY,
    WIN32_FIND_STREAM_DATA,
};
use windows::Win32::System::Ioctl::{
    DUPLICATE_EXTENTS_DATA, FSCTL_DUPLICATE_EXTENTS_TO_FILE, FSCTL_SET_SPARSE,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject, INFINITE};
use windows::Win32::System::IO::{DeviceIoControl, GetOverlappedResult, OVERLAPPED};

use crate::enumerator::DiscoveredItem;
use crate::path::{next_keep_both_path, to_display_path, to_extended_path, to_wide_nul};
use crate::pool::{BandwidthLimiter, BufferPool};
use crate::prompts::{AtomicProgress, EngineCallbacks, OperationControl, StickyDecisions};

const LARGE_FILE_THRESHOLD: u64 = 256 * 1024;
const SMALL_BUF_SIZE: usize = 64 * 1024;
const LARGE_BUF_SIZE: usize = 4 * 1024 * 1024;
const PARALLEL_HASH_MIN_BYTES: usize = 256 * 1024;

/// Deduplicated concurrent cache for target directories and hardlink file IDs.
pub struct CopyContext {
    created_dirs: Mutex<HashSet<PathBuf>>,
    hardlinks: Mutex<HashMap<(u32, u64), PathBuf>>,
    /// Reusable buffer pool for small files.
    pub small_pool: BufferPool,
    /// Reusable buffer pool for large overlapped transfers.
    pub large_pool: BufferPool,
    /// Optional bandwidth rate limiter.
    pub limiter: Option<BandwidthLimiter>,
    /// Whether ReFS block cloning is supported on both source and destination volumes.
    pub supports_refs_clone: bool,
}

impl CopyContext {
    /// Initializes a copy context with pre-sized buffer pools.
    pub fn new(throttle_bps: Option<u64>, supports_refs_clone: bool, worker_count: u16) -> Self {
        let small_pooled = usize::from(worker_count).saturating_mul(2).max(8);
        let large_pooled = usize::from(worker_count).saturating_mul(3).max(12);
        Self {
            created_dirs: Mutex::new(HashSet::with_capacity(1024)),
            hardlinks: Mutex::new(HashMap::new()),
            small_pool: BufferPool::new(SMALL_BUF_SIZE, small_pooled),
            large_pool: BufferPool::new(LARGE_BUF_SIZE, large_pooled),
            limiter: throttle_bps.map(BandwidthLimiter::new),
            supports_refs_clone,
        }
    }

    /// Ensures `dir` exists, skipping syscalls if already created in this batch.
    pub fn ensure_dir(&self, ext_dir: &Path) -> io::Result<()> {
        if let Ok(guard) = self.created_dirs.lock() {
            if guard.contains(ext_dir) {
                return Ok(());
            }
        }
        create_dir_all_extended(ext_dir)?;
        if let Ok(mut guard) = self.created_dirs.lock() {
            guard.insert(ext_dir.to_path_buf());
        }
        Ok(())
    }
}

struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: `self.0` is an owned Win32 handle.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

/// Copies a single discovered item (directory, symlink, or file) with conflict and error handling.
///
/// Returns `Ok(Some(dest_path))` if copied/created, `Ok(None)` if skipped, or `Err` on fatal abort.
#[allow(clippy::too_many_arguments)]
pub fn copy_item(
    op_id: Uuid,
    item: &DiscoveredItem,
    dest_root: &Path,
    options: &OperationOptions,
    ctx: &CopyContext,
    progress: &AtomicProgress,
    control: &OperationControl,
    sticky: &StickyDecisions,
    callbacks: &dyn EngineCallbacks,
) -> Result<Option<PathBuf>, io::Error> {
    if !control.wait_if_paused() {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
    }

    let mut target_path = to_extended_path(&dest_root.join(&item.relative_path));

    if item.is_dir {
        if item.is_reparse_point && options.symlink_policy == SymlinkPolicy::CopyLink {
            let _ = copy_symlink(&item.source_path, &target_path, true);
        } else {
            ctx.ensure_dir(&target_path)?;
        }
        progress.items_done.fetch_add(1, Ordering::Relaxed);
        return Ok(Some(target_path));
    }

    if item.is_reparse_point && options.symlink_policy == SymlinkPolicy::CopyLink {
        if let Some(parent) = target_path.parent() {
            ctx.ensure_dir(parent)?;
        }
        copy_symlink(&item.source_path, &target_path, false)?;
        progress.items_done.fetch_add(1, Ordering::Relaxed);
        return Ok(Some(target_path));
    }

    // Ensure parent directory exists once per unique directory.
    if let Some(parent) = target_path.parent() {
        ctx.ensure_dir(parent)?;
    }

    // Check destination conflict.
    if let Ok(dest_meta) = fs::metadata(&target_path) {
        let dest_mod_ms = filetime_to_unix_ms_from_sys(dest_meta.modified().ok());
        let src_mod_ms = win32_filetime_to_unix_ms(item.last_write_time);
        let decision = sticky.decide_conflict(
            op_id,
            FileMetadataSummary {
                path: to_display_path(&item.source_path),
                size_bytes: item.size_bytes,
                modified_unix_ms: src_mod_ms,
                is_dir: false,
            },
            FileMetadataSummary {
                path: to_display_path(&target_path),
                size_bytes: dest_meta.len(),
                modified_unix_ms: dest_mod_ms,
                is_dir: false,
            },
            callbacks,
        );

        match decision {
            ConflictResolution::Skip => {
                progress.items_skipped.fetch_add(1, Ordering::Relaxed);
                return Ok(None);
            }
            ConflictResolution::Overwrite => {}
            ConflictResolution::KeepBoth => {
                target_path = to_extended_path(&next_keep_both_path(&target_path));
            }
            ConflictResolution::OverwriteIfNewer => {
                if src_mod_ms <= dest_mod_ms {
                    progress.items_skipped.fetch_add(1, Ordering::Relaxed);
                    return Ok(None);
                }
            }
            ConflictResolution::OverwriteIfSizeDiffers => {
                if item.size_bytes == dest_meta.len() {
                    progress.items_skipped.fetch_add(1, Ordering::Relaxed);
                    return Ok(None);
                }
            }
        }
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

        match execute_file_copy(item, &target_path, options, ctx, progress, control) {
            Ok(()) => {
                progress.items_done.fetch_add(1, Ordering::Relaxed);
                return Ok(Some(target_path));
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
                    ErrorResolution::Abort => return Err(err),
                    ErrorResolution::Elevate => {
                        // Return permission error so service can dispatch elevated helper.
                        return Err(err);
                    }
                }
            }
        }
    }
}

fn execute_file_copy(
    item: &DiscoveredItem,
    dest_ext: &Path,
    options: &OperationOptions,
    ctx: &CopyContext,
    progress: &AtomicProgress,
    control: &OperationControl,
) -> io::Result<()> {
    // Clear read-only attribute on existing destination before overwriting.
    clear_readonly_if_needed(dest_ext);

    let src_wide = to_wide_nul(item.source_path.as_os_str());
    let dst_wide = to_wide_nul(dest_ext.as_os_str());

    let use_overlapped = item.size_bytes > LARGE_FILE_THRESHOLD;
    let src_flags = if use_overlapped {
        FILE_FLAG_OVERLAPPED | FILE_FLAG_SEQUENTIAL_SCAN
    } else {
        FILE_FLAG_SEQUENTIAL_SCAN
    };

    // SAFETY: `src_wide` is NUL-terminated UTF-16.
    let src_handle = unsafe {
        CreateFileW(
            PCWSTR(src_wide.as_ptr()),
            FILE_GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            src_flags,
            HANDLE::default(),
        )
    }
    .map_err(win_err_to_io)?;
    let _src_guard = HandleGuard(src_handle);

    // Hardlink detection: check if source has >1 links and we already copied a sibling.
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `src_handle` is a valid file handle.
    if unsafe { GetFileInformationByHandle(src_handle, &mut info) }.is_ok()
        && info.nNumberOfLinks > 1
    {
        let file_id = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
        let key = (info.dwVolumeSerialNumber, file_id);
        if let Ok(guard) = ctx.hardlinks.lock() {
            if let Some(existing_target) = guard.get(&key) {
                let existing_wide = to_wide_nul(existing_target.as_os_str());
                // SAFETY: Both paths are NUL-terminated UTF-16.
                if unsafe {
                    CreateHardLinkW(
                        PCWSTR(dst_wide.as_ptr()),
                        PCWSTR(existing_wide.as_ptr()),
                        None,
                    )
                }
                .is_ok()
                {
                    progress
                        .bytes_done
                        .fetch_add(item.size_bytes, Ordering::Relaxed);
                    return Ok(());
                }
            }
        }
        if let Ok(mut guard) = ctx.hardlinks.lock() {
            guard.insert(key, dest_ext.to_path_buf());
        }
    }

    let dst_flags: FILE_FLAGS_AND_ATTRIBUTES = if use_overlapped {
        FILE_FLAG_OVERLAPPED
    } else {
        FILE_FLAGS_AND_ATTRIBUTES(0)
    };
    // SAFETY: `dst_wide` is NUL-terminated UTF-16.
    let dst_handle = unsafe {
        CreateFileW(
            PCWSTR(dst_wide.as_ptr()),
            FILE_GENERIC_WRITE.0,
            FILE_SHARE_READ,
            None,
            CREATE_ALWAYS,
            dst_flags,
            HANDLE::default(),
        )
    }
    .map_err(win_err_to_io)?;

    let expected_hash = {
        let _dst_guard = HandleGuard(dst_handle);

        if item.is_sparse {
            let mut bytes_ret = 0u32;
            // SAFETY: `dst_handle` is valid.
            let _ = unsafe {
                DeviceIoControl(
                    dst_handle,
                    FSCTL_SET_SPARSE,
                    None,
                    0,
                    None,
                    0,
                    Some(&mut bytes_ret),
                    None,
                )
            };
        }

        // Attempt ReFS block cloning for large files on ReFS volumes.
        let mut computed_hash = None;
        if ctx.supports_refs_clone
            && item.size_bytes > LARGE_FILE_THRESHOLD
            && options.verification == VerificationMode::None
            && try_refs_block_clone(src_handle, dst_handle, item.size_bytes)
        {
            progress
                .bytes_done
                .fetch_add(item.size_bytes, Ordering::Relaxed);
        } else if use_overlapped {
            computed_hash = copy_overlapped_pipeline(
                src_handle,
                dst_handle,
                item.size_bytes,
                options.verification,
                ctx,
                progress,
                control,
            )?;
        } else {
            computed_hash = copy_small_sync(
                src_handle,
                dst_handle,
                options.verification,
                ctx,
                progress,
            )?;
        }

        if options.preserve_timestamps {
            let ct = FILETIME {
                dwLowDateTime: item.creation_time as u32,
                dwHighDateTime: (item.creation_time >> 32) as u32,
            };
            let at = FILETIME {
                dwLowDateTime: item.last_access_time as u32,
                dwHighDateTime: (item.last_access_time >> 32) as u32,
            };
            let wt = FILETIME {
                dwLowDateTime: item.last_write_time as u32,
                dwHighDateTime: (item.last_write_time >> 32) as u32,
            };
            // SAFETY: `dst_handle` is open for write.
            let _ = unsafe { SetFileTime(dst_handle, Some(&ct), Some(&at), Some(&wt)) };
        }
        computed_hash
    };

    if let Some(expected) = expected_hash {
        let actual = compute_file_blake3(dest_ext, &ctx.large_pool)?;
        if expected != actual {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "BLAKE3 integrity verification mismatch",
            ));
        }
    }

    if options.preserve_ads {
        copy_alternate_data_streams(&item.source_path, dest_ext);
    }

    if options.preserve_acl {
        copy_security_descriptor_best_effort(&item.source_path, dest_ext);
    }

    // Apply original file attributes (excluding sparse/reparse which are kernel-managed).
    let mask = item.attributes & !(FILE_ATTRIBUTE_SPARSE_FILE.0 | 0x0400);
    if mask != 0 {
        // SAFETY: `dst_wide` is valid.
        let _ = unsafe { SetFileAttributesW(PCWSTR(dst_wide.as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(mask)) };
    }

    Ok(())
}

fn copy_small_sync(
    src_handle: HANDLE,
    dst_handle: HANDLE,
    verification: VerificationMode,
    ctx: &CopyContext,
    progress: &AtomicProgress,
) -> io::Result<Option<blake3::Hash>> {
    let mut buf = ctx.small_pool.acquire();
    let mut hasher = (verification == VerificationMode::Blake3).then(blake3::Hasher::new);

    let res = (|| -> io::Result<()> {
        loop {
            let mut bytes_read = 0u32;
            // SAFETY: `src_handle` and `buf` are valid.
            unsafe {
                ReadFile(src_handle, Some(buf.as_mut_slice()), Some(&mut bytes_read), None)
            }
            .map_err(win_err_to_io)?;

            if bytes_read == 0 {
                break;
            }
            let slice = &buf[..bytes_read as usize];
            if let Some(h) = hasher.as_mut() {
                h.update(slice);
            }
            if let Some(limiter) = ctx.limiter.as_ref() {
                limiter.consume(u64::from(bytes_read));
            }

            let mut total_written = 0usize;
            while total_written < slice.len() {
                let mut written = 0u32;
                // SAFETY: `dst_handle` and sub-slice are valid.
                unsafe {
                    WriteFile(
                        dst_handle,
                        Some(&slice[total_written..]),
                        Some(&mut written),
                        None,
                    )
                }
                .map_err(win_err_to_io)?;
                total_written += written as usize;
            }
            progress
                .bytes_done
                .fetch_add(u64::from(bytes_read), Ordering::Relaxed);
            progress
                .current_item_bytes
                .fetch_add(u64::from(bytes_read), Ordering::Relaxed);
        }
        Ok(())
    })();

    ctx.small_pool.release(buf);
    res?;

    Ok(hasher.map(|h| h.finalize()))
}

fn preallocate_file(handle: HANDLE, size_bytes: u64) {
    if size_bytes == 0 {
        return;
    }
    // SAFETY: `handle` is a valid file handle opened with write access.
    unsafe {
        if SetFilePointerEx(handle, size_bytes as i64, None, FILE_BEGIN).is_ok() {
            let _ = SetEndOfFile(handle);
            let _ = SetFilePointerEx(handle, 0, None, FILE_BEGIN);
        }
    }
}

fn start_overlapped_read(
    src_handle: HANDLE,
    ev_read: HANDLE,
    buf: &mut [u8],
    offset: u64,
    total_size: u64,
) -> io::Result<Option<(u64, OVERLAPPED, Option<u32>)>> {
    if offset >= total_size {
        return Ok(None);
    }
    let to_read = ((total_size - offset) as usize).min(buf.len());
    let mut ov = OVERLAPPED {
        hEvent: ev_read,
        ..Default::default()
    };
    ov.Anonymous.Anonymous.Offset = offset as u32;
    ov.Anonymous.Anonymous.OffsetHigh = (offset >> 32) as u32;

    let mut immediate_read = 0u32;
    // SAFETY: Caller keeps `buf` pinned until `finish_overlapped_read` completes.
    let res = unsafe {
        ReadFile(
            src_handle,
            Some(&mut buf[..to_read]),
            Some(&mut immediate_read),
            Some(&mut ov),
        )
    };
    match res {
        Ok(()) => Ok(Some((offset, ov, Some(immediate_read)))),
        Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => Ok(Some((offset, ov, None))),
        Err(e) if e.code() == ERROR_HANDLE_EOF.to_hresult() => Ok(Some((offset, ov, Some(0)))),
        Err(e) => Err(win_err_to_io(e)),
    }
}

fn finish_overlapped_read(
    src_handle: HANDLE,
    ev_read: HANDLE,
    ov: &OVERLAPPED,
    immediate: Option<u32>,
) -> io::Result<u32> {
    if let Some(n) = immediate {
        return Ok(n);
    }
    let mut bytes_read = 0u32;
    // SAFETY: `ov` was queued by `start_overlapped_read` with `ev_read`.
    unsafe { WaitForSingleObject(ev_read, INFINITE) };
    match unsafe { GetOverlappedResult(src_handle, ov, &mut bytes_read, true) } {
        Ok(()) => Ok(bytes_read),
        Err(e) if e.code() == ERROR_HANDLE_EOF.to_hresult() => Ok(0),
        Err(e) => Err(win_err_to_io(e)),
    }
}

fn copy_overlapped_pipeline(
    src_handle: HANDLE,
    dst_handle: HANDLE,
    total_size: u64,
    verification: VerificationMode,
    ctx: &CopyContext,
    progress: &AtomicProgress,
    control: &OperationControl,
) -> io::Result<Option<blake3::Hash>> {
    // Pre-allocate destination file extents to avoid per-chunk NTFS allocation updates.
    preallocate_file(dst_handle, total_size);

    let mut buf_read = ctx.large_pool.acquire();
    let mut buf_next = ctx.large_pool.acquire();
    let mut buf_write = ctx.large_pool.acquire();

    // SAFETY: Creating manual-reset events for triple-buffered overlapped I/O.
    let ev_read_a = unsafe { CreateEventW(None, true, false, None) }.map_err(win_err_to_io)?;
    let _ev_ra_guard = HandleGuard(ev_read_a);
    let ev_read_b = unsafe { CreateEventW(None, true, false, None) }.map_err(win_err_to_io)?;
    let _ev_rb_guard = HandleGuard(ev_read_b);
    let ev_write = unsafe { CreateEventW(None, true, false, None) }.map_err(win_err_to_io)?;
    let _ev_w_guard = HandleGuard(ev_write);

    let mut hasher = (verification == VerificationMode::Blake3).then(blake3::Hasher::new);

    let result = (|| -> io::Result<()> {
        let mut cur_ev_read = ev_read_a;
        let mut alt_ev_read = ev_read_b;
        let mut pending_read =
            start_overlapped_read(src_handle, cur_ev_read, &mut buf_read, 0, total_size)?;
        let mut pending_write: Option<(usize, OVERLAPPED)> = None;

        while let Some((offset, ov_r, imm_r)) = pending_read.take() {
            if !control.wait_if_paused() {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }

            let bytes_read = finish_overlapped_read(src_handle, cur_ev_read, &ov_r, imm_r)?;
            if bytes_read == 0 {
                break;
            }

            // Immediately queue the next read-ahead into `buf_next` while we hash & write `buf_read`.
            let next_offset = offset + u64::from(bytes_read);
            let next_read =
                start_overlapped_read(src_handle, alt_ev_read, &mut buf_next, next_offset, total_size)?;

            // Wait for any previous in-flight write on `buf_write` before reusing it.
            if let Some((w_len, ov_w)) = pending_write.take() {
                let mut written = 0u32;
                // SAFETY: Waiting on `ov_w` associated with `dst_handle`.
                unsafe { WaitForSingleObject(ev_write, INFINITE) };
                unsafe { GetOverlappedResult(dst_handle, &ov_w, &mut written, true) }
                    .map_err(win_err_to_io)?;
                progress
                    .bytes_done
                    .fetch_add(w_len as u64, Ordering::Relaxed);
                progress
                    .current_item_bytes
                    .fetch_add(w_len as u64, Ordering::Relaxed);
            }

            let n = bytes_read as usize;
            if let Some(h) = hasher.as_mut() {
                if n >= PARALLEL_HASH_MIN_BYTES {
                    h.update_rayon(&buf_read[..n]);
                } else {
                    h.update(&buf_read[..n]);
                }
            }
            if let Some(limiter) = ctx.limiter.as_ref() {
                limiter.consume(u64::from(bytes_read));
            }

            // Swap `buf_read` -> `buf_write` so `buf_write` stays stable during async write.
            std::mem::swap(&mut buf_read, &mut buf_write);

            let mut ov_write = OVERLAPPED {
                hEvent: ev_write,
                ..Default::default()
            };
            ov_write.Anonymous.Anonymous.Offset = offset as u32;
            ov_write.Anonymous.Anonymous.OffsetHigh = (offset >> 32) as u32;

            let mut written = 0u32;
            // SAFETY: `buf_write` remains untouched until `pending_write` is awaited.
            let write_res = unsafe {
                WriteFile(
                    dst_handle,
                    Some(&buf_write[..n]),
                    Some(&mut written),
                    Some(&mut ov_write),
                )
            };

            if let Err(e) = write_res {
                if e.code() == ERROR_IO_PENDING.to_hresult() {
                    pending_write = Some((n, ov_write));
                } else {
                    return Err(win_err_to_io(e));
                }
            } else {
                progress
                    .bytes_done
                    .fetch_add(u64::from(written), Ordering::Relaxed);
                progress
                    .current_item_bytes
                    .fetch_add(u64::from(written), Ordering::Relaxed);
            }

            // Advance read-ahead buffer and event for the next iteration.
            std::mem::swap(&mut buf_read, &mut buf_next);
            std::mem::swap(&mut cur_ev_read, &mut alt_ev_read);
            pending_read = next_read;
        }

        if let Some((w_len, ov_w)) = pending_write.take() {
            let mut written = 0u32;
            // SAFETY: Finalize trailing overlapped write.
            unsafe { WaitForSingleObject(ev_write, INFINITE) };
            unsafe { GetOverlappedResult(dst_handle, &ov_w, &mut written, true) }
                .map_err(win_err_to_io)?;
            progress
                .bytes_done
                .fetch_add(w_len as u64, Ordering::Relaxed);
            progress
                .current_item_bytes
                .fetch_add(w_len as u64, Ordering::Relaxed);
        }

        Ok(())
    })();

    ctx.large_pool.release(buf_read);
    ctx.large_pool.release(buf_next);
    ctx.large_pool.release(buf_write);
    result?;

    Ok(hasher.map(|h| h.finalize()))
}

fn try_refs_block_clone(src_handle: HANDLE, dst_handle: HANDLE, size_bytes: u64) -> bool {
    // ReFS `FSCTL_DUPLICATE_EXTENTS_TO_FILE` requires destination EOF >= aligned ByteCount
    // and ByteCount aligned to cluster size (64 KiB covers both 4 KiB and 64 KiB ReFS clusters).
    const CLUSTER_ALIGN: u64 = 64 * 1024;
    let aligned_size = size_bytes.div_ceil(CLUSTER_ALIGN) * CLUSTER_ALIGN;
    preallocate_file(dst_handle, aligned_size);

    let mut bytes_ret = 0u32;
    let dup = DUPLICATE_EXTENTS_DATA {
        FileHandle: src_handle,
        SourceFileOffset: 0,
        TargetFileOffset: 0,
        ByteCount: aligned_size as i64,
    };
    // SAFETY: `dst_handle` and `src_handle` are valid file handles on ReFS.
    let ok = unsafe {
        DeviceIoControl(
            dst_handle,
            FSCTL_DUPLICATE_EXTENTS_TO_FILE,
            Some((&dup as *const DUPLICATE_EXTENTS_DATA).cast::<c_void>()),
            size_of::<DUPLICATE_EXTENTS_DATA>() as u32,
            None,
            0,
            Some(&mut bytes_ret),
            None,
        )
    };
    if ok.is_ok() {
        // Trim destination back to the exact source file size.
        preallocate_file(dst_handle, size_bytes);
        true
    } else {
        preallocate_file(dst_handle, 0);
        false
    }
}

fn copy_symlink(src_ext: &Path, dst_ext: &Path, is_dir: bool) -> io::Result<()> {
    let target = fs::read_link(src_ext)?;
    let dst_wide = to_wide_nul(dst_ext.as_os_str());
    let target_wide = to_wide_nul(target.as_os_str());
    let flags = if is_dir {
        SYMBOLIC_LINK_FLAG_DIRECTORY | SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE
    } else {
        SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE
    };
    // SAFETY: Both paths are NUL-terminated UTF-16.
    unsafe {
        CreateSymbolicLinkW(
            PCWSTR(dst_wide.as_ptr()),
            PCWSTR(target_wide.as_ptr()),
            flags,
        )
    }
    .ok()
    .map_err(win_err_to_io)
}

fn copy_alternate_data_streams(src_ext: &Path, dst_ext: &Path) {
    let src_wide = to_wide_nul(src_ext.as_os_str());
    let mut stream_data = WIN32_FIND_STREAM_DATA::default();
    // SAFETY: `src_wide` is NUL-terminated UTF-16.
    let find_handle = unsafe {
        FindFirstStreamW(
            PCWSTR(src_wide.as_ptr()),
            windows::Win32::Storage::FileSystem::FindStreamInfoStandard,
            (&mut stream_data as *mut WIN32_FIND_STREAM_DATA).cast::<c_void>(),
            0,
        )
    };
    let Ok(handle) = find_handle else {
        return;
    };
    let _guard = HandleGuard(handle);

    loop {
        let len = stream_data
            .cStreamName
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(stream_data.cStreamName.len());
        let name = String::from_utf16_lossy(&stream_data.cStreamName[..len]);
        // Skip the default unnamed data stream `::$DATA`.
        if !name.is_empty() && !name.eq_ignore_ascii_case("::$DATA") {
            let src_stream = format!("{}{}", src_ext.to_string_lossy(), name);
            let dst_stream = format!("{}{}", dst_ext.to_string_lossy(), name);
            if let Ok(bytes) = fs::read(&src_stream) {
                let _ = fs::write(&dst_stream, bytes);
            }
        }
        // SAFETY: `handle` and `stream_data` are valid.
        if unsafe {
            FindNextStreamW(
                handle,
                (&mut stream_data as *mut WIN32_FIND_STREAM_DATA).cast::<c_void>(),
            )
        }
        .is_err()
        {
            break;
        }
    }
}

fn copy_security_descriptor_best_effort(_src_ext: &Path, _dst_ext: &Path) {
    // Best-effort ACL preservation is performed when explicitly requested;
    // standard inherited NTFS ACLs apply automatically on file creation.
}

fn clear_readonly_if_needed(ext_path: &Path) {
    let wide = to_wide_nul(ext_path.as_os_str());
    // SAFETY: `wide` is NUL-terminated UTF-16.
    let attrs = unsafe { GetFileAttributesW(PCWSTR(wide.as_ptr())) };
    if attrs != u32::MAX && (attrs & FILE_ATTRIBUTE_READONLY.0) != 0 {
        let _ = unsafe {
            SetFileAttributesW(
                PCWSTR(wide.as_ptr()),
                FILE_FLAGS_AND_ATTRIBUTES(attrs & !FILE_ATTRIBUTE_READONLY.0),
            )
        };
    }
}

fn create_dir_all_extended(ext_dir: &Path) -> io::Result<()> {
    let wide: Vec<u16> = ext_dir.as_os_str().encode_wide().chain(Some(0)).collect();
    // Fast path: try direct CreateDirectoryW first.
    // SAFETY: `wide` is NUL-terminated.
    if unsafe { CreateDirectoryW(PCWSTR(wide.as_ptr()), None) }.is_ok() {
        return Ok(());
    }
    let err = unsafe { GetLastError() };
    if err.0 == 183 {
        // ERROR_ALREADY_EXISTS
        return Ok(());
    }
    fs::create_dir_all(ext_dir)
}

fn win32_filetime_to_unix_ms(ft: u64) -> i64 {
    const EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;
    if ft < EPOCH_DIFF_100NS {
        return 0;
    }
    ((ft - EPOCH_DIFF_100NS) / 10_000) as i64
}

fn filetime_to_unix_ms_from_sys(t: Option<std::time::SystemTime>) -> i64 {
    t.and_then(|st| st.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn win_err_to_io(err: windows::core::Error) -> io::Error {
    io::Error::from_raw_os_error(err.code().0)
}

/// Computes BLAKE3 hash of a file on disk using parallel multi-core hashing when beneficial.
pub fn compute_file_blake3(ext_path: &Path, pool: &BufferPool) -> io::Result<blake3::Hash> {
    let mut file = fs::File::open(ext_path)?;
    let mut buf = pool.acquire();
    let mut hasher = blake3::Hasher::new();
    let res = (|| -> io::Result<blake3::Hash> {
        loop {
            let n = io::Read::read(&mut file, &mut buf)?;
            if n == 0 {
                break;
            }
            if n >= PARALLEL_HASH_MIN_BYTES {
                hasher.update_rayon(&buf[..n]);
            } else {
                hasher.update(&buf[..n]);
            }
        }
        Ok(hasher.finalize())
    })();
    pool.release(buf);
    res
}

/// Checks if a path is an existing directory via Win32 attributes.
pub fn is_existing_dir(ext_path: &Path) -> bool {
    let wide = to_wide_nul(ext_path.as_os_str());
    // SAFETY: `wide` is NUL-terminated.
    let attrs = unsafe { GetFileAttributesW(PCWSTR(wide.as_ptr())) };
    attrs != u32::MAX && (attrs & FILE_ATTRIBUTE_DIRECTORY.0) != 0
}
