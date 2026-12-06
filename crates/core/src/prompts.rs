//! Non-blocking conflict/error prompt handling and lock-free atomic progress counters.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};

use fileops_ipc::{
    ConflictInfo, ConflictPolicy, ConflictResolution, ErrorInfo, ErrorResolution,
    FileMetadataSummary, IoPriority, MediaType, OperationKind, OperationPhase, OperationProgress,
};
use uuid::Uuid;

/// Lock-free atomic progress counters updated by I/O workers on hot paths.
#[derive(Debug)]
pub struct AtomicProgress {
    /// Total bytes processed so far.
    pub bytes_done: AtomicU64,
    /// Total items processed so far.
    pub items_done: AtomicU64,
    /// Total items skipped due to conflicts or errors.
    pub items_skipped: AtomicU64,
    /// Current file bytes processed.
    pub current_item_bytes: AtomicU64,
    /// Current file total bytes.
    pub current_item_total_bytes: AtomicU64,
    /// Active worker threads.
    pub active_workers: AtomicU64,
    /// Latest active item name (updated infrequently, never blocks workers).
    current_item_name: Mutex<String>,
}

impl Default for AtomicProgress {
    fn default() -> Self {
        Self {
            bytes_done: AtomicU64::new(0),
            items_done: AtomicU64::new(0),
            items_skipped: AtomicU64::new(0),
            current_item_bytes: AtomicU64::new(0),
            current_item_total_bytes: AtomicU64::new(0),
            active_workers: AtomicU64::new(0),
            current_item_name: Mutex::new(String::new()),
        }
    }
}

impl AtomicProgress {
    /// Updates the current item display name without blocking if lock is contended.
    pub fn try_set_current_item(&self, name: &str, total_bytes: u64) {
        self.current_item_bytes.store(0, Ordering::Relaxed);
        self.current_item_total_bytes
            .store(total_bytes, Ordering::Relaxed);
        if let Ok(mut guard) = self.current_item_name.try_lock() {
            guard.clear();
            guard.push_str(name);
        }
    }

    /// Builds a point-in-time `OperationProgress` snapshot for UI emission (<= 30 Hz).
    #[allow(clippy::too_many_arguments)]
    pub fn snapshot(
        &self,
        op_id: Uuid,
        kind: OperationKind,
        phase: OperationPhase,
        source_summary: &str,
        destination: Option<&str>,
        bytes_total: u64,
        items_total: u64,
        enumeration_complete: bool,
        elapsed_secs: f64,
        priority: IoPriority,
        media_type: MediaType,
    ) -> OperationProgress {
        let bytes_done = self.bytes_done.load(Ordering::Relaxed);
        let items_done = self.items_done.load(Ordering::Relaxed);
        let speed_bps = if elapsed_secs > 0.05 {
            (bytes_done as f64 / elapsed_secs) as u64
        } else {
            0
        };
        let eta_seconds = if speed_bps > 0 && bytes_total > bytes_done {
            Some((bytes_total - bytes_done) / speed_bps)
        } else {
            None
        };
        let current_item = self
            .current_item_name
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();

        OperationProgress {
            op_id,
            kind,
            phase,
            source_summary: source_summary.to_owned(),
            destination: destination.map(str::to_owned),
            current_item,
            current_item_bytes: self.current_item_bytes.load(Ordering::Relaxed),
            current_item_total_bytes: self.current_item_total_bytes.load(Ordering::Relaxed),
            bytes_done,
            bytes_total,
            items_done,
            items_total,
            enumeration_complete,
            speed_bps,
            eta_seconds,
            priority,
            active_workers: self.active_workers.load(Ordering::Relaxed) as u16,
            media_type,
        }
    }
}

/// Cooperative pause/cancel control shared across enumerator and all workers.
#[derive(Debug, Default)]
pub struct OperationControl {
    cancelled: AtomicBool,
    paused: Mutex<bool>,
    pause_cv: Condvar,
}

impl OperationControl {
    /// Requests cancellation of the operation.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        if let Ok(mut guard) = self.paused.lock() {
            *guard = false;
            self.pause_cv.notify_all();
        }
    }

    /// Pauses all workers at the next safe checkpoint.
    pub fn pause(&self) {
        if let Ok(mut guard) = self.paused.lock() {
            *guard = true;
        }
    }

    /// Resumes all paused workers.
    pub fn resume(&self) {
        if let Ok(mut guard) = self.paused.lock() {
            *guard = false;
            self.pause_cv.notify_all();
        }
    }

    /// Returns `true` if cancellation was requested.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    /// Blocks the calling worker while paused; returns `false` if cancelled.
    pub fn wait_if_paused(&self) -> bool {
        if self.is_cancelled() {
            return false;
        }
        if let Ok(mut guard) = self.paused.lock() {
            while *guard && !self.is_cancelled() {
                if let Ok(next) = self.pause_cv.wait(guard) {
                    guard = next;
                } else {
                    break;
                }
            }
        }
        !self.is_cancelled()
    }
}

/// Callback trait for resolving interactive conflicts, errors, and progress updates.
pub trait EngineCallbacks: Send + Sync {
    /// Called at most ~30 Hz with a progress snapshot.
    fn on_progress(&self, progress: OperationProgress);

    /// Called when a destination conflict occurs and `ConflictPolicy::Ask` is active.
    /// Must block ONLY the calling worker thread until resolved.
    fn resolve_conflict(&self, info: ConflictInfo) -> (ConflictResolution, bool);

    /// Called when an item-level I/O error occurs.
    /// Must block ONLY the calling worker thread until resolved.
    fn resolve_error(&self, info: ErrorInfo) -> ErrorResolution;
}

/// Non-interactive default callbacks (used by tests, benchmarks, and headless CLI).
#[derive(Debug, Default)]
pub struct HeadlessCallbacks {
    /// Default conflict resolution when `ConflictPolicy::Ask` is encountered headlessly.
    pub default_conflict: Option<ConflictResolution>,
    /// Default error resolution.
    pub default_error: Option<ErrorResolution>,
}

impl EngineCallbacks for HeadlessCallbacks {
    fn on_progress(&self, _progress: OperationProgress) {}

    fn resolve_conflict(&self, _info: ConflictInfo) -> (ConflictResolution, bool) {
        (
            self.default_conflict.unwrap_or(ConflictResolution::Overwrite),
            true,
        )
    }

    fn resolve_error(&self, _info: ErrorInfo) -> ErrorResolution {
        self.default_error.unwrap_or(ErrorResolution::Skip)
    }
}

/// Shared sticky "apply to all" state for conflicts and errors within one operation.
#[derive(Debug)]
pub struct StickyDecisions {
    conflict_override: Mutex<Option<ConflictResolution>>,
    skip_all_errors: AtomicBool,
}

impl StickyDecisions {
    /// Initializes sticky state from the operation's `ConflictPolicy`.
    pub fn new(policy: ConflictPolicy) -> Self {
        let initial = match policy {
            ConflictPolicy::Ask => None,
            ConflictPolicy::Overwrite => Some(ConflictResolution::Overwrite),
            ConflictPolicy::Skip => Some(ConflictResolution::Skip),
            ConflictPolicy::KeepBoth => Some(ConflictResolution::KeepBoth),
            ConflictPolicy::OverwriteIfNewer => Some(ConflictResolution::OverwriteIfNewer),
            ConflictPolicy::OverwriteIfSizeDiffers => {
                Some(ConflictResolution::OverwriteIfSizeDiffers)
            }
        };
        Self {
            conflict_override: Mutex::new(initial),
            skip_all_errors: AtomicBool::new(false),
        }
    }

    /// Resolves a conflict using sticky policy or by prompting the UI callback.
    pub fn decide_conflict(
        &self,
        op_id: Uuid,
        source: FileMetadataSummary,
        destination: FileMetadataSummary,
        callbacks: &dyn EngineCallbacks,
    ) -> ConflictResolution {
        if let Ok(guard) = self.conflict_override.lock() {
            if let Some(res) = *guard {
                return res;
            }
        }
        let info = ConflictInfo {
            op_id,
            conflict_id: Uuid::new_v4(),
            source,
            destination,
        };
        let (res, apply_all) = callbacks.resolve_conflict(info);
        if apply_all {
            if let Ok(mut guard) = self.conflict_override.lock() {
                *guard = Some(res);
            }
        }
        res
    }

    /// Resolves an error using `SkipAll` state or by prompting the UI callback.
    pub fn decide_error(
        &self,
        op_id: Uuid,
        path: String,
        win32_code: Option<u32>,
        message: String,
        can_elevate: bool,
        callbacks: &dyn EngineCallbacks,
    ) -> ErrorResolution {
        if self.skip_all_errors.load(Ordering::Acquire) {
            return ErrorResolution::Skip;
        }
        let info = ErrorInfo {
            op_id,
            error_id: Uuid::new_v4(),
            path,
            win32_code,
            message,
            can_elevate,
        };
        let res = callbacks.resolve_error(info);
        if res == ErrorResolution::SkipAll {
            self.skip_all_errors.store(true, Ordering::Release);
            return ErrorResolution::Skip;
        }
        res
    }
}
