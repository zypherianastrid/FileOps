//! Operation queue manager, conflict/error prompt router, and service state.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex};

use fileops_core::{
    execute_operation, is_ioring_supported, EngineCallbacks, JournalStore, OperationControl,
    OperationSpec,
};
use fileops_ipc::{
    ConflictInfo, ConflictResolution, DeleteChoice, DeleteMode, DeletePromptInfo, ErrorInfo,
    ErrorResolution, HistoryEntry, IoPriority, MediaType, OperationKind, OperationOptions,
    OperationPhase, OperationProgress, OperationSummary, ServerMessage, ServiceStatusInfo,
    UserSettings,
};
use tokio::sync::broadcast;
use tracing::{error, info, warn};
use uuid::Uuid;

use crate::config::{apply_auto_start, load_settings, save_settings};

const MAX_CONCURRENT_OPS: usize = 2;

struct QueuedJob {
    spec: OperationSpec,
    control: Arc<OperationControl>,
}

struct ActiveJob {
    control: Arc<OperationControl>,
    latest_progress: OperationProgress,
}

/// Shared application state accessed by all Named Pipe client sessions.
pub struct ServiceState {
    settings_path: PathBuf,
    settings: Mutex<UserSettings>,
    journal: Arc<JournalStore>,
    events_tx: broadcast::Sender<ServerMessage>,
    queue: Mutex<VecDeque<QueuedJob>>,
    active: Mutex<HashMap<Uuid, ActiveJob>>,
    pending_conflicts: Mutex<HashMap<Uuid, mpsc::SyncSender<(ConflictResolution, bool)>>>,
    pending_errors: Mutex<HashMap<Uuid, mpsc::SyncSender<ErrorResolution>>>,
    pending_deletes: Mutex<HashMap<Uuid, mpsc::SyncSender<DeleteChoice>>>,
}

impl ServiceState {
    /// Initializes service state, loads settings, opens SQLite WAL journal, and logs any crash-recovery items.
    pub fn new(data_dir: PathBuf, journal: Arc<JournalStore>) -> Arc<Self> {
        let settings_path = data_dir.join("settings.json");
        let settings = load_settings(&settings_path);
        let (events_tx, _) = broadcast::channel(512);

        if let Ok(incomplete) = journal.list_incomplete_operations() {
            if !incomplete.is_empty() {
                warn!(
                    count = incomplete.len(),
                    "Detected incomplete operations from previous session"
                );
            }
        }

        Arc::new(Self {
            settings_path,
            settings: Mutex::new(settings),
            journal,
            events_tx,
            queue: Mutex::new(VecDeque::new()),
            active: Mutex::new(HashMap::new()),
            pending_conflicts: Mutex::new(HashMap::new()),
            pending_errors: Mutex::new(HashMap::new()),
            pending_deletes: Mutex::new(HashMap::new()),
        })
    }

    /// Subscribes to real-time `ServerMessage` broadcasts.
    pub fn subscribe(&self) -> broadcast::Receiver<ServerMessage> {
        self.events_tx.subscribe()
    }

    /// Returns whether Explorer integration is currently paused (kill switch).
    pub fn is_integration_paused(&self) -> bool {
        self.settings
            .lock()
            .map(|g| g.integration_paused)
            .unwrap_or(false)
    }

    /// Returns current `UserSettings`.
    pub fn get_settings(&self) -> UserSettings {
        self.settings
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    /// Updates and persists `UserSettings`, applying auto-start if changed.
    pub fn update_settings(&self, new_settings: UserSettings) -> Result<(), String> {
        let prev_auto = self.get_settings().auto_start;
        if let Ok(mut guard) = self.settings.lock() {
            *guard = new_settings.clone();
        }
        save_settings(&self.settings_path, &new_settings).map_err(|e| e.to_string())?;
        if prev_auto != new_settings.auto_start {
            if let Err(e) = apply_auto_start(new_settings.auto_start) {
                warn!("Failed to update auto-start registry key: {e}");
            }
        }
        let _ = self.events_tx.send(ServerMessage::SettingsSnapshot {
            settings: new_settings,
        });
        Ok(())
    }

    /// Toggles the Explorer integration kill switch.
    pub fn set_integration_paused(&self, paused: bool) -> Result<(), String> {
        let mut s = self.get_settings();
        s.integration_paused = paused;
        self.update_settings(s)
    }

    /// Returns current `ServiceStatusInfo`.
    pub fn status(&self) -> ServiceStatusInfo {
        let active_operations = self.active.lock().map(|g| g.len()).unwrap_or(0);
        let queued_operations = self.queue.lock().map(|g| g.len()).unwrap_or(0);
        ServiceStatusInfo {
            service_pid: std::process::id(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            integration_paused: self.is_integration_paused(),
            ioring_supported: is_ioring_supported(),
            active_operations,
            queued_operations,
            is_elevated: crate::config::is_current_process_elevated(),
        }
    }

    /// Enqueues a file operation and dispatches it immediately if a worker slot is available.
    pub fn enqueue_operation(
        self: &Arc<Self>,
        kind: OperationKind,
        sources: Vec<String>,
        destination: Option<String>,
        delete_mode: Option<DeleteMode>,
        options: OperationOptions,
    ) -> Uuid {
        let op_id = Uuid::new_v4();
        let src_paths: Vec<PathBuf> = sources.iter().map(PathBuf::from).collect();
        let dst_path = destination.as_deref().map(PathBuf::from);
        let source_summary = match sources.as_slice() {
            [] => String::new(),
            [only] => only.clone(),
            [first, ..] => format!("{first} (+{} lainnya)", sources.len() - 1),
        };

        let spec = OperationSpec {
            op_id,
            kind,
            sources: src_paths,
            destination: dst_path,
            delete_mode,
            options: options.clone(),
        };
        let control = Arc::new(OperationControl::default());

        let initial_progress = OperationProgress {
            op_id,
            kind,
            phase: OperationPhase::Queued,
            source_summary,
            destination,
            current_item: String::new(),
            current_item_bytes: 0,
            current_item_total_bytes: 0,
            bytes_done: 0,
            bytes_total: 0,
            items_done: 0,
            items_total: 0,
            enumeration_complete: false,
            speed_bps: 0,
            eta_seconds: None,
            priority: options.priority,
            active_workers: 0,
            media_type: MediaType::Unknown,
        };

        if let Ok(mut q) = self.queue.lock() {
            q.push_back(QueuedJob { spec, control });
        }
        if self.events_tx.receiver_count() == 0 {
            crate::tray::launch_ui_process(&[]);
        }
        let _ = self.events_tx.send(ServerMessage::Progress(initial_progress));
        self.pump_queue();
        op_id
    }

    /// Dispatches queued operations up to `MAX_CONCURRENT_OPS`.
    fn pump_queue(self: &Arc<Self>) {
        loop {
            let active_len = self.active.lock().map(|g| g.len()).unwrap_or(MAX_CONCURRENT_OPS);
            if active_len >= MAX_CONCURRENT_OPS {
                break;
            }
            let next_job = self.queue.lock().ok().and_then(|mut q| q.pop_front());
            let Some(job) = next_job else {
                break;
            };

            let op_id = job.spec.op_id;
            let init_prog = OperationProgress {
                op_id,
                kind: job.spec.kind,
                phase: OperationPhase::Enumerating,
                source_summary: job
                    .spec
                    .sources
                    .first()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                destination: job
                    .spec
                    .destination
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned()),
                current_item: String::new(),
                current_item_bytes: 0,
                current_item_total_bytes: 0,
                bytes_done: 0,
                bytes_total: 0,
                items_done: 0,
                items_total: 0,
                enumeration_complete: false,
                speed_bps: 0,
                eta_seconds: None,
                priority: job.spec.options.priority,
                active_workers: 0,
                media_type: MediaType::Unknown,
            };

            if let Ok(mut act) = self.active.lock() {
                act.insert(
                    op_id,
                    ActiveJob {
                        control: Arc::clone(&job.control),
                        latest_progress: init_prog,
                    },
                );
            }

            let state = Arc::clone(self);
            std::thread::spawn(move || {
                let mut spec = job.spec;
                if spec.kind == OperationKind::Delete && spec.delete_mode == Some(DeleteMode::Ask) {
                    let choice = state.prompt_delete_choice(op_id, &spec.sources);
                    match choice {
                        DeleteChoice::RecycleBin => {
                            spec.delete_mode = Some(DeleteMode::RecycleBin);
                        }
                        DeleteChoice::Permanent => {
                            spec.delete_mode = Some(DeleteMode::Permanent);
                        }
                        DeleteChoice::Cancel => {
                            if let Ok(mut act) = state.active.lock() {
                                act.remove(&op_id);
                            }
                            let _ = state.events_tx.send(ServerMessage::OperationCompleted(
                                OperationSummary {
                                    op_id,
                                    kind: spec.kind,
                                    final_phase: OperationPhase::Cancelled,
                                    bytes_done: 0,
                                    items_done: 0,
                                    items_skipped: 0,
                                    elapsed_ms: 0,
                                    avg_speed_bps: 0,
                                    failed_items: Vec::new(),
                                },
                            ));
                            state.pump_queue();
                            return;
                        }
                    }
                }

                info!(%op_id, kind = ?spec.kind, "Starting queued operation");
                let callbacks = ServiceCallbacks {
                    state: Arc::clone(&state),
                };
                let summary = execute_operation(
                    &spec,
                    &job.control,
                    Some(&state.journal),
                    &callbacks,
                );
                if let Ok(mut act) = state.active.lock() {
                    act.remove(&op_id);
                }
                let _ = state
                    .events_tx
                    .send(ServerMessage::OperationCompleted(summary));
                state.pump_queue();
            });
        }
    }

    /// Pauses an active operation.
    pub fn pause_operation(&self, op_id: Uuid) {
        if let Ok(act) = self.active.lock() {
            if let Some(job) = act.get(&op_id) {
                job.control.pause();
            }
        }
    }

    /// Resumes a paused operation.
    pub fn resume_operation(&self, op_id: Uuid) {
        if let Ok(act) = self.active.lock() {
            if let Some(job) = act.get(&op_id) {
                job.control.resume();
            }
        }
    }

    /// Cancels an active or queued operation.
    pub fn cancel_operation(&self, op_id: Uuid) {
        if let Ok(mut q) = self.queue.lock() {
            q.retain(|j| j.spec.op_id != op_id);
        }
        if let Ok(act) = self.active.lock() {
            if let Some(job) = act.get(&op_id) {
                job.control.cancel();
            }
        }
    }

    /// Updates priority of a queued operation (or records change).
    pub fn set_priority(&self, op_id: Uuid, priority: IoPriority) {
        if let Ok(mut q) = self.queue.lock() {
            for job in q.iter_mut() {
                if job.spec.op_id == op_id {
                    job.spec.options.priority = priority;
                }
            }
        }
    }

    /// Delivers a conflict resolution from the UI to the waiting worker thread.
    pub fn resolve_conflict(
        &self,
        conflict_id: Uuid,
        resolution: ConflictResolution,
        apply_to_all: bool,
    ) {
        if let Ok(mut map) = self.pending_conflicts.lock() {
            if let Some(tx) = map.remove(&conflict_id) {
                let _ = tx.send((resolution, apply_to_all));
            }
        }
    }

    /// Delivers an error resolution from the UI to the waiting worker thread.
    pub fn resolve_error(&self, error_id: Uuid, resolution: ErrorResolution) {
        if let Ok(mut map) = self.pending_errors.lock() {
            if let Some(tx) = map.remove(&error_id) {
                let _ = tx.send(resolution);
            }
        }
    }

    /// Delivers a delete mode choice from the UI to the waiting worker thread.
    pub fn resolve_delete(&self, prompt_id: Uuid, choice: DeleteChoice) {
        if let Ok(mut map) = self.pending_deletes.lock() {
            if let Some(tx) = map.remove(&prompt_id) {
                let _ = tx.send(choice);
            }
        }
    }

    fn prompt_delete_choice(&self, op_id: Uuid, sources: &[PathBuf]) -> DeleteChoice {
        if self.events_tx.receiver_count() == 0 {
            crate::tray::launch_ui_process(&[]);
            for _ in 0..100 {
                if self.events_tx.receiver_count() > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(80));
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }

        let prompt_id = Uuid::new_v4();
        let (tx, rx) = mpsc::sync_channel(1);
        if let Ok(mut map) = self.pending_deletes.lock() {
            map.insert(prompt_id, tx);
        }

        let preview: Vec<String> = sources
            .iter()
            .take(5)
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        let info = DeletePromptInfo {
            op_id,
            prompt_id,
            sources: preview,
            item_count: sources.len(),
        };

        if self
            .events_tx
            .send(ServerMessage::DeletePrompt(info))
            .is_err()
        {
            if let Ok(mut map) = self.pending_deletes.lock() {
                map.remove(&prompt_id);
            }
            return DeleteChoice::Cancel;
        }
        rx.recv().unwrap_or(DeleteChoice::Cancel)
    }

    /// Returns a snapshot of all active and queued operations.
    pub fn queue_snapshot(&self) -> Vec<OperationProgress> {
        let mut out = Vec::new();
        if let Ok(act) = self.active.lock() {
            for job in act.values() {
                out.push(job.latest_progress.clone());
            }
        }
        if let Ok(q) = self.queue.lock() {
            for job in q.iter() {
                out.push(OperationProgress {
                    op_id: job.spec.op_id,
                    kind: job.spec.kind,
                    phase: OperationPhase::Queued,
                    source_summary: job
                        .spec
                        .sources
                        .first()
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    destination: job
                        .spec
                        .destination
                        .as_ref()
                        .map(|p| p.to_string_lossy().into_owned()),
                    current_item: String::new(),
                    current_item_bytes: 0,
                    current_item_total_bytes: 0,
                    bytes_done: 0,
                    bytes_total: 0,
                    items_done: 0,
                    items_total: 0,
                    enumeration_complete: false,
                    speed_bps: 0,
                    eta_seconds: None,
                    priority: job.spec.options.priority,
                    active_workers: 0,
                    media_type: MediaType::Unknown,
                });
            }
        }
        out
    }

    /// Queries operation history from SQLite WAL journal.
    pub fn query_history(
        &self,
        search: Option<&str>,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<HistoryEntry>, String> {
        self.journal
            .query_history(search, limit, offset)
            .map_err(|e| e.to_string())
    }

    /// Clears operation history.
    pub fn clear_history(&self) -> Result<(), String> {
        self.journal.clear_history().map_err(|e| e.to_string())
    }

    /// Undoes a completed operation.
    pub fn undo(&self, history_id: Uuid) -> Result<String, String> {
        self.journal.undo(history_id).map_err(|e| e.to_string())
    }

    /// Redoes an undone operation.
    pub fn redo(&self, history_id: Uuid) -> Result<String, String> {
        self.journal.redo(history_id).map_err(|e| e.to_string())
    }
}

struct ServiceCallbacks {
    state: Arc<ServiceState>,
}

impl EngineCallbacks for ServiceCallbacks {
    fn on_progress(&self, progress: OperationProgress) {
        if let Ok(mut act) = self.state.active.lock() {
            if let Some(job) = act.get_mut(&progress.op_id) {
                job.latest_progress = progress.clone();
            }
        }
        let _ = self.state.events_tx.send(ServerMessage::Progress(progress));
    }

    fn resolve_conflict(&self, info: ConflictInfo) -> (ConflictResolution, bool) {
        let (tx, rx) = mpsc::sync_channel(1);
        let conflict_id = info.conflict_id;
        if let Ok(mut map) = self.state.pending_conflicts.lock() {
            map.insert(conflict_id, tx);
        }
        if self
            .state
            .events_tx
            .send(ServerMessage::ConflictPrompt(info))
            .is_err()
        {
            if let Ok(mut map) = self.state.pending_conflicts.lock() {
                map.remove(&conflict_id);
            }
            return (ConflictResolution::Skip, false);
        }
        rx.recv().unwrap_or((ConflictResolution::Skip, false))
    }

    fn resolve_error(&self, info: ErrorInfo) -> ErrorResolution {
        let (tx, rx) = mpsc::sync_channel(1);
        let error_id = info.error_id;
        if let Ok(mut map) = self.state.pending_errors.lock() {
            map.insert(error_id, tx);
        }
        if self
            .state
            .events_tx
            .send(ServerMessage::ErrorPrompt(info))
            .is_err()
        {
            error!("No UI listener for error prompt; defaulting to Skip");
            if let Ok(mut map) = self.state.pending_errors.lock() {
                map.remove(&error_id);
            }
            return ErrorResolution::Skip;
        }
        rx.recv().unwrap_or(ErrorResolution::Skip)
    }
}
