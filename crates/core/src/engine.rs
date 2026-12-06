//! High-level FileOps engine coordinator.
//!
//! Orchestrates streaming enumeration, media-aware adaptive worker pools,
//! <= 30 Hz lock-free progress reporting, SQLite WAL group-commit journaling,
//! and safe same-volume / cross-volume move semantics.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::unbounded;
use fileops_ipc::{
    DeleteMode, FailedItem, OperationKind, OperationOptions, OperationPhase, OperationSummary,
};
use uuid::Uuid;

use crate::copy::{copy_item, CopyContext};
use crate::delete::delete_item;
use crate::enumerator::{stream_enumerate, DiscoveredItem, DiscoveryCounters};
use crate::journal::{JournalStore, UndoAction};
use crate::media::{apply_thread_io_priority, probe_volume, select_worker_count};
use crate::move_op::try_same_volume_atomic_move;
use crate::path::{is_same_volume, to_display_path, to_extended_path};
use crate::prompts::{AtomicProgress, EngineCallbacks, OperationControl, StickyDecisions};

const PROGRESS_INTERVAL_MS: u64 = 33; // ~30 Hz max UI update rate
const JOURNAL_BATCH_SIZE: usize = 512;

/// Input specification for executing a file operation.
#[derive(Debug, Clone)]
pub struct OperationSpec {
    /// Unique operation ID.
    pub op_id: Uuid,
    /// Kind of operation (`Copy`, `Move`, `Delete`).
    pub kind: OperationKind,
    /// Source file/directory paths.
    pub sources: Vec<PathBuf>,
    /// Target directory (required for `Copy` and `Move`).
    pub destination: Option<PathBuf>,
    /// Delete behavior (required for `Delete`).
    pub delete_mode: Option<DeleteMode>,
    /// Execution options.
    pub options: OperationOptions,
}

/// Executes a complete FileOps operation synchronously on a scoped worker pool,
/// streaming progress at <= 30 Hz and recording group-committed journal entries.
pub fn execute_operation(
    spec: &OperationSpec,
    control: &Arc<OperationControl>,
    journal: Option<&Arc<JournalStore>>,
    callbacks: &dyn EngineCallbacks,
) -> OperationSummary {
    let start = Instant::now();
    let source_summary = summarize_sources(&spec.sources);
    let dest_str = spec.destination.as_ref().map(|p| to_display_path(p));

    if let Some(j) = journal {
        let src_strings: Vec<String> = spec.sources.iter().map(|p| to_display_path(p)).collect();
        let _ = j.record_start(
            spec.op_id,
            spec.kind,
            &source_summary,
            &src_strings,
            dest_str.as_deref(),
            spec.delete_mode,
        );
    }

    let src_caps = spec
        .sources
        .first()
        .map(|p| probe_volume(p))
        .unwrap_or_else(|| probe_volume(Path::new(r"C:\")));
    let dst_caps = spec.destination.as_deref().map(probe_volume);

    let worker_count = select_worker_count(
        &src_caps,
        dst_caps.as_ref(),
        spec.options.performance_mode,
        spec.options.thread_override,
    );

    let progress = Arc::new(AtomicProgress::default());
    let counters = Arc::new(DiscoveryCounters::default());
    let sticky = Arc::new(StickyDecisions::new(spec.options.conflict_policy));
    let failed_items: Arc<Mutex<Vec<FailedItem>>> = Arc::new(Mutex::new(Vec::new()));
    let undo_buffer: Arc<Mutex<Vec<UndoAction>>> = Arc::new(Mutex::new(Vec::with_capacity(JOURNAL_BATCH_SIZE)));
    let cancel_bool = Arc::new(AtomicBool::new(false));

    // Fast path: Recycle Bin moves each top-level source item (file or folder) directly
    // into `$Recycle.Bin` using `$R/$I` v2 format, matching Windows Explorer restore semantics.
    if spec.kind == OperationKind::Delete && spec.delete_mode == Some(DeleteMode::RecycleBin) {
        return execute_recycle_bin_top_level(
            spec,
            &source_summary,
            src_caps.media_type,
            &progress,
            &sticky,
            &failed_items,
            journal,
            callbacks,
            start,
        );
    }

    // Fast path: same-volume Move uses O(1) atomic rename for each top-level source.
    if spec.kind == OperationKind::Move {
        if let Some(dest_dir) = spec.destination.as_deref() {
            if spec.sources.iter().all(|s| is_same_volume(s, dest_dir)) {
                return execute_same_volume_move(
                    spec,
                    dest_dir,
                    &source_summary,
                    dest_str.as_deref(),
                    src_caps.media_type,
                    &progress,
                    &sticky,
                    &failed_items,
                    journal,
                    callbacks,
                    start,
                );
            }
        }
    }

    let copy_ctx = Arc::new(CopyContext::new(
        spec.options.throttle_bps,
        src_caps.supports_refs_block_clone && dst_caps.as_ref().is_some_and(|d| d.supports_refs_block_clone),
        worker_count,
    ));

    let (tx, rx) = unbounded::<DiscoveredItem>();
    let stop_ticker = Arc::new((Mutex::new(false), Condvar::new()));
    let bottom_up = spec.kind == OperationKind::Delete
        && matches!(
            spec.delete_mode,
            Some(DeleteMode::Permanent | DeleteMode::Secure)
        );
    let deferred_dirs: Arc<Mutex<Vec<DiscoveredItem>>> = Arc::new(Mutex::new(Vec::new()));

    let mut aborted = false;

    std::thread::scope(|scope| {
        // 1. 30 Hz progress ticker thread (never blocks workers, wakes immediately on stop).
        let t_stop = Arc::clone(&stop_ticker);
        let t_prog = Arc::clone(&progress);
        let t_cnt = Arc::clone(&counters);
        let t_ctrl = Arc::clone(control);
        let t_cancel = Arc::clone(&cancel_bool);
        let src_sum_clone = source_summary.clone();
        let dest_clone = dest_str.clone();

        scope.spawn(move || {
            let (lock, cv) = &*t_stop;
            let mut guard = match lock.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            while !*guard {
                if t_ctrl.is_cancelled() {
                    t_cancel.store(true, Ordering::Release);
                }
                let enum_done = t_cnt.completed.load(Ordering::Acquire);
                let phase = if enum_done {
                    OperationPhase::Transferring
                } else {
                    OperationPhase::Enumerating
                };
                let snap = t_prog.snapshot(
                    spec.op_id,
                    spec.kind,
                    phase,
                    &src_sum_clone,
                    dest_clone.as_deref(),
                    t_cnt.bytes_total.load(Ordering::Relaxed),
                    t_cnt.items_total.load(Ordering::Relaxed),
                    enum_done,
                    start.elapsed().as_secs_f64(),
                    spec.options.priority,
                    src_caps.media_type,
                );
                callbacks.on_progress(snap);
                if let Ok((next_g, _)) =
                    cv.wait_timeout(guard, Duration::from_millis(PROGRESS_INTERVAL_MS))
                {
                    guard = next_g;
                } else {
                    break;
                }
            }
        });

        // 2. Streaming enumerator thread.
        let e_sources = spec.sources.clone();
        let e_cnt = Arc::clone(&counters);
        let e_cancel = Arc::clone(&cancel_bool);
        let e_ctrl = Arc::clone(control);
        let e_policy = spec.options.symlink_policy;
        let e_media = src_caps.media_type;

        scope.spawn(move || {
            if e_ctrl.is_cancelled() {
                e_cancel.store(true, Ordering::Release);
            }
            stream_enumerate(
                &e_sources,
                e_policy,
                e_media,
                bottom_up,
                &e_cnt,
                &e_cancel,
                &tx,
            );
            drop(tx);
        });

        // 3. Worker threads (parallel file workers even during bottom-up delete; dirs deferred).
        let effective_workers = worker_count;
        let mut handles = Vec::with_capacity(usize::from(effective_workers));

        for _ in 0..effective_workers {
            let w_rx = rx.clone();
            let w_ctrl = Arc::clone(control);
            let w_prog = Arc::clone(&progress);
            let w_sticky = Arc::clone(&sticky);
            let w_ctx = Arc::clone(&copy_ctx);
            let w_failed = Arc::clone(&failed_items);
            let w_undo = Arc::clone(&undo_buffer);
            let w_dirs = Arc::clone(&deferred_dirs);
            let w_prio = spec.options.priority;
            let w_dest = spec.destination.clone();
            let w_del_mode = spec.delete_mode.unwrap_or(DeleteMode::RecycleBin);

            handles.push(scope.spawn(move || -> bool {
                apply_thread_io_priority(w_prio);
                w_prog.active_workers.fetch_add(1, Ordering::Relaxed);
                let mut local_undo: Vec<UndoAction> = Vec::with_capacity(64);
                let mut worker_aborted = false;

                while let Ok(item) = w_rx.recv() {
                    if !w_ctrl.wait_if_paused() {
                        worker_aborted = true;
                        break;
                    }

                    match spec.kind {
                        OperationKind::Copy | OperationKind::Move => {
                            let Some(dest_root) = w_dest.as_deref() else {
                                worker_aborted = true;
                                break;
                            };
                            match copy_item(
                                spec.op_id,
                                &item,
                                dest_root,
                                &spec.options,
                                &w_ctx,
                                &w_prog,
                                &w_ctrl,
                                &w_sticky,
                                callbacks,
                            ) {
                                Ok(Some(created_dest)) => {
                                    if spec.kind == OperationKind::Copy {
                                        local_undo.push(UndoAction::CreatedCopy {
                                            dest_path: to_display_path(&created_dest),
                                            is_dir: item.is_dir,
                                        });
                                    } else {
                                        local_undo.push(UndoAction::MovedItem {
                                            src_path: to_display_path(&item.source_path),
                                            dest_path: to_display_path(&created_dest),
                                        });
                                    }
                                }
                                Ok(None) => {}
                                Err(e) => {
                                    if let Ok(mut fg) = w_failed.lock() {
                                        if fg.len() < 1000 {
                                            fg.push(FailedItem {
                                                path: to_display_path(&item.source_path),
                                                win32_code: e.raw_os_error().map(|c| c as u32),
                                                message: e.to_string(),
                                            });
                                        }
                                    }
                                    worker_aborted = true;
                                    break;
                                }
                            }
                        }
                        OperationKind::Delete => {
                            if bottom_up && item.is_dir {
                                if let Ok(mut dg) = w_dirs.lock() {
                                    dg.push(item);
                                }
                                continue;
                            }
                            match delete_item(
                                spec.op_id,
                                &item,
                                w_del_mode,
                                &w_prog,
                                &w_ctrl,
                                &w_sticky,
                                callbacks,
                            ) {
                                Ok(Some(rec)) => {
                                    local_undo.push(UndoAction::RecycledItem {
                                        original_path: to_display_path(&rec.original_path),
                                        r_path: rec.r_path.to_string_lossy().into_owned(),
                                        i_path: rec.i_path.to_string_lossy().into_owned(),
                                    });
                                }
                                Ok(None) => {}
                                Err(e) => {
                                    if let Ok(mut fg) = w_failed.lock() {
                                        if fg.len() < 1000 {
                                            fg.push(FailedItem {
                                                path: to_display_path(&item.source_path),
                                                win32_code: e.raw_os_error().map(|c| c as u32),
                                                message: e.to_string(),
                                            });
                                        }
                                    }
                                    worker_aborted = true;
                                    break;
                                }
                            }
                        }
                    }

                    if local_undo.len() >= 128 {
                        flush_undo_batch(spec.op_id, &mut local_undo, &w_undo, journal);
                    }
                }

                flush_undo_batch(spec.op_id, &mut local_undo, &w_undo, journal);
                w_prog.active_workers.fetch_sub(1, Ordering::Relaxed);
                worker_aborted
            }));
        }

        for h in handles {
            if let Ok(was_aborted) = h.join() {
                if was_aborted {
                    aborted = true;
                }
            }
        }

        // Remove deferred empty directories deepest-first after all file workers complete.
        if bottom_up && !aborted && !control.is_cancelled() {
            if let Ok(mut dirs) = deferred_dirs.lock() {
                dirs.sort_by_key(|a| std::cmp::Reverse(a.relative_path.components().count()));
                let del_mode = spec.delete_mode.unwrap_or(DeleteMode::Permanent);
                for dir in dirs.drain(..) {
                    if delete_item(
                        spec.op_id,
                        &dir,
                        del_mode,
                        &progress,
                        control,
                        &sticky,
                        callbacks,
                    )
                    .is_err()
                    {
                        aborted = true;
                        break;
                    }
                }
            }
        }

        if !aborted && !control.is_cancelled() {
            let final_snap = progress.snapshot(
                spec.op_id,
                spec.kind,
                OperationPhase::Completed,
                &source_summary,
                dest_str.as_deref(),
                counters.bytes_total.load(Ordering::Relaxed),
                counters.items_total.load(Ordering::Relaxed),
                true,
                start.elapsed().as_secs_f64(),
                spec.options.priority,
                src_caps.media_type,
            );
            callbacks.on_progress(final_snap);
        }

        let (lock, cv) = &*stop_ticker;
        if let Ok(mut g) = lock.lock() {
            *g = true;
            cv.notify_all();
        }
    });

    // Finalize group-committed undo buffer.
    if let (Some(j), Ok(mut buf)) = (journal, undo_buffer.lock()) {
        if !buf.is_empty() {
            let _ = j.append_actions_batch(spec.op_id, &buf);
            buf.clear();
        }
    }

    // For cross-volume Move: ONLY delete sources after copy+verify+journal succeeded without abort/cancel.
    if spec.kind == OperationKind::Move && !aborted && !control.is_cancelled() {
        let skipped = progress.items_skipped.load(Ordering::Relaxed);
        if skipped == 0 {
            for src in &spec.sources {
                let ext = to_extended_path(src);
                if ext.is_dir() {
                    let _ = std::fs::remove_dir_all(&ext);
                } else {
                    let _ = crate::delete::permanent_delete(&ext, false);
                }
            }
        }
    }

    let elapsed_ms = start.elapsed().as_millis() as u64;
    let bytes_done = progress.bytes_done.load(Ordering::Relaxed);
    let items_done = progress.items_done.load(Ordering::Relaxed);
    let items_skipped = progress.items_skipped.load(Ordering::Relaxed);

    let final_phase = if control.is_cancelled() {
        OperationPhase::Cancelled
    } else if aborted {
        OperationPhase::Failed
    } else {
        OperationPhase::Completed
    };

    let can_undo = final_phase == OperationPhase::Completed
        && (spec.kind == OperationKind::Copy
            || spec.kind == OperationKind::Move
            || (spec.kind == OperationKind::Delete
                && spec.delete_mode == Some(DeleteMode::RecycleBin)));

    if let Some(j) = journal {
        let status_str = match final_phase {
            OperationPhase::Completed => "completed",
            OperationPhase::Cancelled => "cancelled",
            _ => "failed",
        };
        let _ = j.record_completion(
            spec.op_id,
            status_str,
            bytes_done,
            items_done,
            elapsed_ms,
            can_undo,
        );
    }

    let avg_speed_bps = bytes_done
        .saturating_mul(1000)
        .checked_div(elapsed_ms)
        .unwrap_or(0);

    let failed = failed_items
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();

    OperationSummary {
        op_id: spec.op_id,
        kind: spec.kind,
        final_phase,
        bytes_done,
        items_done,
        items_skipped,
        elapsed_ms,
        avg_speed_bps,
        failed_items: failed,
    }
}

#[allow(clippy::too_many_arguments)]
fn execute_recycle_bin_top_level(
    spec: &OperationSpec,
    source_summary: &str,
    media_type: fileops_ipc::MediaType,
    progress: &AtomicProgress,
    sticky: &StickyDecisions,
    failed_items: &Arc<Mutex<Vec<FailedItem>>>,
    journal: Option<&Arc<JournalStore>>,
    callbacks: &dyn EngineCallbacks,
    start: Instant,
) -> OperationSummary {
    let mut undo_actions = Vec::with_capacity(spec.sources.len());
    let total = spec.sources.len() as u64;
    let mut aborted = false;

    for src in &spec.sources {
        let ext = to_extended_path(src);
        let size = std::fs::metadata(&ext).map(|m| m.len()).unwrap_or(0);
        match crate::delete::move_to_recycle_bin(&ext, size) {
            Ok(rec) => {
                progress.items_done.fetch_add(1, Ordering::Relaxed);
                progress.bytes_done.fetch_add(size, Ordering::Relaxed);
                undo_actions.push(UndoAction::RecycledItem {
                    original_path: to_display_path(&rec.original_path),
                    r_path: rec.r_path.to_string_lossy().into_owned(),
                    i_path: rec.i_path.to_string_lossy().into_owned(),
                });
            }
            Err(e) => {
                let code = e.raw_os_error().map(|c| c as u32);
                match sticky.decide_error(
                    spec.op_id,
                    to_display_path(src),
                    code,
                    e.to_string(),
                    false,
                    callbacks,
                ) {
                    fileops_ipc::ErrorResolution::Skip | fileops_ipc::ErrorResolution::SkipAll => {
                        progress.items_skipped.fetch_add(1, Ordering::Relaxed);
                    }
                    _ => {
                        if let Ok(mut fg) = failed_items.lock() {
                            fg.push(FailedItem {
                                path: to_display_path(src),
                                win32_code: code,
                                message: e.to_string(),
                            });
                        }
                        aborted = true;
                        break;
                    }
                }
            }
        }
    }

    let snap = progress.snapshot(
        spec.op_id,
        OperationKind::Delete,
        OperationPhase::Completed,
        source_summary,
        None,
        progress.bytes_done.load(Ordering::Relaxed),
        total,
        true,
        start.elapsed().as_secs_f64(),
        spec.options.priority,
        media_type,
    );
    callbacks.on_progress(snap);

    let elapsed_ms = start.elapsed().as_millis() as u64;
    let bytes_done = progress.bytes_done.load(Ordering::Relaxed);
    let items_done = progress.items_done.load(Ordering::Relaxed);
    let items_skipped = progress.items_skipped.load(Ordering::Relaxed);
    let final_phase = if aborted {
        OperationPhase::Failed
    } else {
        OperationPhase::Completed
    };

    if let Some(j) = journal {
        let _ = j.append_actions_batch(spec.op_id, &undo_actions);
        let _ = j.record_completion(
            spec.op_id,
            if aborted { "failed" } else { "completed" },
            bytes_done,
            items_done,
            elapsed_ms,
            !aborted,
        );
    }

    let failed = failed_items.lock().map(|g| g.clone()).unwrap_or_default();
    OperationSummary {
        op_id: spec.op_id,
        kind: OperationKind::Delete,
        final_phase,
        bytes_done,
        items_done,
        items_skipped,
        elapsed_ms,
        avg_speed_bps: bytes_done
            .saturating_mul(1000)
            .checked_div(elapsed_ms)
            .unwrap_or(0),
        failed_items: failed,
    }
}

#[allow(clippy::too_many_arguments)]
fn execute_same_volume_move(
    spec: &OperationSpec,
    dest_dir: &Path,
    source_summary: &str,
    dest_str: Option<&str>,
    media_type: fileops_ipc::MediaType,
    progress: &AtomicProgress,
    sticky: &StickyDecisions,
    failed_items: &Arc<Mutex<Vec<FailedItem>>>,
    journal: Option<&Arc<JournalStore>>,
    callbacks: &dyn EngineCallbacks,
    start: Instant,
) -> OperationSummary {
    let mut undo_actions = Vec::with_capacity(spec.sources.len());
    let total = spec.sources.len() as u64;
    let mut aborted = false;

    for src in &spec.sources {
        match try_same_volume_atomic_move(spec.op_id, src, dest_dir, sticky, callbacks) {
            Ok(Some(dest_path)) => {
                progress.items_done.fetch_add(1, Ordering::Relaxed);
                undo_actions.push(UndoAction::MovedItem {
                    src_path: to_display_path(src),
                    dest_path: to_display_path(&dest_path),
                });
            }
            Ok(None) => {
                progress.items_skipped.fetch_add(1, Ordering::Relaxed);
            }
            Err(e) => {
                if let Ok(mut fg) = failed_items.lock() {
                    fg.push(FailedItem {
                        path: to_display_path(src),
                        win32_code: e.raw_os_error().map(|c| c as u32),
                        message: e.to_string(),
                    });
                }
                aborted = true;
                break;
            }
        }
    }

    let snap = progress.snapshot(
        spec.op_id,
        OperationKind::Move,
        OperationPhase::Completed,
        source_summary,
        dest_str,
        0,
        total,
        true,
        start.elapsed().as_secs_f64(),
        spec.options.priority,
        media_type,
    );
    callbacks.on_progress(snap);

    let elapsed_ms = start.elapsed().as_millis() as u64;
    let items_done = progress.items_done.load(Ordering::Relaxed);
    let items_skipped = progress.items_skipped.load(Ordering::Relaxed);
    let final_phase = if aborted {
        OperationPhase::Failed
    } else {
        OperationPhase::Completed
    };

    if let Some(j) = journal {
        let _ = j.append_actions_batch(spec.op_id, &undo_actions);
        let _ = j.record_completion(
            spec.op_id,
            if aborted { "failed" } else { "completed" },
            0,
            items_done,
            elapsed_ms,
            !aborted,
        );
    }

    let failed = failed_items.lock().map(|g| g.clone()).unwrap_or_default();
    OperationSummary {
        op_id: spec.op_id,
        kind: OperationKind::Move,
        final_phase,
        bytes_done: 0,
        items_done,
        items_skipped,
        elapsed_ms,
        avg_speed_bps: 0,
        failed_items: failed,
    }
}

fn flush_undo_batch(
    op_id: Uuid,
    local: &mut Vec<UndoAction>,
    shared: &Arc<Mutex<Vec<UndoAction>>>,
    journal: Option<&Arc<JournalStore>>,
) {
    if local.is_empty() {
        return;
    }
    if let Ok(mut guard) = shared.lock() {
        guard.append(local);
        if guard.len() >= JOURNAL_BATCH_SIZE {
            if let Some(j) = journal {
                let _ = j.append_actions_batch(op_id, &guard);
                guard.clear();
            }
        }
    }
}

fn summarize_sources(sources: &[PathBuf]) -> String {
    match sources {
        [] => String::new(),
        [only] => to_display_path(only),
        [first, ..] => format!("{} (+{} lainnya)", to_display_path(first), sources.len() - 1),
    }
}
