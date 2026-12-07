//! Strongly-typed IPC message definitions for FileOps.
//!
//! All communication between Explorer extensions/hooks, the Tauri UI,
//! and the background `FileOpsService` flows through these messages.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Current wire protocol version.
pub const PROTOCOL_VERSION: u32 = 1;

/// Maximum allowed serialized frame payload size (16 MiB).
pub const MAX_FRAME_SIZE: usize = 16 * 1024 * 1024;

/// Base name for the per-user ACL-protected Windows Named Pipe.
pub const PIPE_BASE_NAME: &str = "FileOpsService";

/// Supported file operation kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationKind {
    /// Copy files or directories from sources to destination.
    Copy,
    /// Move (cut) files or directories from sources to destination.
    Move,
    /// Delete files or directories.
    Delete,
}

/// Delete behavior mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeleteMode {
    /// Move items to the Windows Recycle Bin ($R/$I compatible).
    RecycleBin,
    /// Permanently unlink items bypassing Recycle Bin.
    Permanent,
    /// Overwrite file contents before unlinking.
    Secure,
    /// Prompt the user to choose Recycle Bin or Permanent delete before executing.
    Ask,
}

/// User decision for an interactive delete mode prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeleteChoice {
    /// Move selected items to the Windows Recycle Bin.
    RecycleBin,
    /// Permanently delete selected items bypassing Recycle Bin.
    Permanent,
    /// Cancel the delete operation.
    Cancel,
}

/// Default policy when a destination item already exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ConflictPolicy {
    /// Prompt the user interactively.
    #[default]
    Ask,
    /// Replace destination unconditionally.
    Overwrite,
    /// Keep existing destination and skip source.
    Skip,
    /// Automatically rename the incoming file (e.g., `file (2).ext`).
    KeepBoth,
    /// Replace destination only when source has a newer modification timestamp.
    OverwriteIfNewer,
    /// Replace destination only when file sizes differ.
    OverwriteIfSizeDiffers,
}

/// User decision for a specific conflict prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictResolution {
    /// Replace the destination file.
    Overwrite,
    /// Skip copying/moving this item.
    Skip,
    /// Keep both files by auto-renaming the incoming item.
    KeepBoth,
    /// Replace only if source is newer.
    OverwriteIfNewer,
    /// Replace only if sizes differ.
    OverwriteIfSizeDiffers,
}

/// User decision for a per-item I/O error prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorResolution {
    /// Retry the failed item.
    Retry,
    /// Skip only this failed item.
    Skip,
    /// Skip this item and any subsequent errors of the same class.
    SkipAll,
    /// Abort the entire operation.
    Abort,
    /// Request UAC-elevated helper for this item.
    Elevate,
}

/// I/O scheduling priority for an operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum IoPriority {
    /// Low priority; yields to interactive disk activity.
    Background,
    /// Standard user-initiated priority.
    #[default]
    Normal,
    /// Elevated I/O priority.
    High,
}

/// Overall engine performance profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PerformanceMode {
    /// Automatically calibrate concurrency per storage media.
    #[default]
    Auto,
    /// Limit threads and I/O rate to preserve battery and responsiveness.
    Eco,
    /// Maximize throughput up to safe hardware limits.
    Maximum,
}

/// Post-copy / streaming integrity verification mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum VerificationMode {
    /// Disabled by default for maximum speed.
    #[default]
    None,
    /// Streaming BLAKE3 hash verification.
    Blake3,
}

/// Detected storage medium class used by the adaptive scheduler.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MediaType {
    /// NVMe solid-state drive.
    Nvme,
    /// SATA/SAS/USB solid-state drive without seek penalty.
    Ssd,
    /// Rotational hard disk drive with seek penalty.
    Hdd,
    /// Network SMB/CIFS or UNC share.
    Smb,
    /// Removable USB/SD media.
    Removable,
    /// Unclassified or virtual volume.
    #[default]
    Unknown,
}

/// Handling policy for symbolic links and junctions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SymlinkPolicy {
    /// Recreate the link/reparse point at the destination.
    #[default]
    CopyLink,
    /// Dereference and copy the target contents.
    Follow,
    /// Ignore symbolic links and junctions.
    Skip,
}

/// UI language selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    /// Indonesian (Bahasa Indonesia).
    #[default]
    Id,
    /// English.
    En,
}

/// UI color theme preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    /// Follow Windows system light/dark mode.
    #[default]
    System,
    /// Force light theme.
    Light,
    /// Force dark theme.
    Dark,
}

/// Per-operation execution options.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationOptions {
    /// Default conflict resolution policy.
    pub conflict_policy: ConflictPolicy,
    /// Integrity verification mode.
    pub verification: VerificationMode,
    /// I/O scheduling priority.
    pub priority: IoPriority,
    /// Engine performance profile.
    pub performance_mode: PerformanceMode,
    /// Symbolic link / junction policy.
    pub symlink_policy: SymlinkPolicy,
    /// Preserve NTFS ACL / security descriptors when supported.
    pub preserve_acl: bool,
    /// Preserve creation/modification/access timestamps.
    pub preserve_timestamps: bool,
    /// Preserve Alternate Data Streams when present.
    pub preserve_ads: bool,
    /// Optional manual worker thread override (`None` = auto).
    pub thread_override: Option<u16>,
    /// Optional bandwidth throttle in bytes per second (`None` = unlimited).
    pub throttle_bps: Option<u64>,
}

impl Default for OperationOptions {
    fn default() -> Self {
        Self {
            conflict_policy: ConflictPolicy::Ask,
            verification: VerificationMode::None,
            priority: IoPriority::Normal,
            performance_mode: PerformanceMode::Auto,
            symlink_policy: SymlinkPolicy::CopyLink,
            preserve_acl: true,
            preserve_timestamps: true,
            preserve_ads: true,
            thread_override: None,
            throttle_bps: None,
        }
    }
}

/// Persistent user settings managed by the service and edited in the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserSettings {
    /// Default conflict handling policy.
    pub default_conflict_policy: ConflictPolicy,
    /// Default verification mode.
    pub default_verification: VerificationMode,
    /// Default performance profile.
    pub performance_mode: PerformanceMode,
    /// Manual thread override (`None` = auto-calibrated).
    pub thread_override: Option<u16>,
    /// Bandwidth cap in bytes per second (`None` = unlimited).
    pub throttle_bps: Option<u64>,
    /// Ask confirmation before Recycle Bin delete.
    pub confirm_recycle_delete: bool,
    /// Ask confirmation before permanent delete.
    pub confirm_permanent_delete: bool,
    /// Preferred UI language.
    pub language: Language,
    /// Preferred UI theme.
    pub theme: ThemePreference,
    /// Start service automatically at user logon.
    pub auto_start: bool,
    /// Temporarily disable Explorer interception without uninstalling.
    pub integration_paused: bool,
}

impl Default for UserSettings {
    fn default() -> Self {
        Self {
            default_conflict_policy: ConflictPolicy::Ask,
            default_verification: VerificationMode::None,
            performance_mode: PerformanceMode::Auto,
            thread_override: None,
            throttle_bps: None,
            confirm_recycle_delete: false,
            confirm_permanent_delete: true,
            language: Language::Id,
            theme: ThemePreference::System,
            auto_start: true,
            integration_paused: false,
        }
    }
}

/// Current phase of a running operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationPhase {
    /// Operation is waiting in the queue.
    Queued,
    /// Streaming enumeration is actively discovering items.
    Enumerating,
    /// Data transfer or deletion is in progress.
    Transferring,
    /// Verifying integrity hashes.
    Verifying,
    /// Finalizing metadata and journal state.
    Finalizing,
    /// Paused by user or waiting on interactive prompt.
    Paused,
    /// Finished successfully or with skipped items.
    Completed,
    /// Cancelled by user.
    Cancelled,
    /// Aborted due to fatal error.
    Failed,
}

/// Lightweight metadata shown in conflict comparison dialogs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileMetadataSummary {
    /// Full path of the file.
    pub path: String,
    /// File size in bytes.
    pub size_bytes: u64,
    /// Last modified time as Unix epoch milliseconds.
    pub modified_unix_ms: i64,
    /// Whether the item is a directory.
    pub is_dir: bool,
}

/// Live progress snapshot emitted at <= 30 Hz.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationProgress {
    /// Unique operation identifier.
    pub op_id: Uuid,
    /// Kind of operation.
    pub kind: OperationKind,
    /// Current lifecycle phase.
    pub phase: OperationPhase,
    /// Source root summary for display.
    pub source_summary: String,
    /// Destination directory if applicable.
    pub destination: Option<String>,
    /// Currently active file name or relative path.
    pub current_item: String,
    /// Bytes processed on the current file.
    pub current_item_bytes: u64,
    /// Total bytes of the current file.
    pub current_item_total_bytes: u64,
    /// Total bytes processed so far.
    pub bytes_done: u64,
    /// Total discovered bytes so far (grows while streaming enumeration runs).
    pub bytes_total: u64,
    /// Total items processed so far.
    pub items_done: u64,
    /// Total discovered items so far.
    pub items_total: u64,
    /// True once streaming enumeration has finished discovering all items.
    pub enumeration_complete: bool,
    /// Smoothed transfer speed in bytes per second.
    pub speed_bps: u64,
    /// Estimated remaining seconds (`None` if unknown).
    pub eta_seconds: Option<u64>,
    /// Active I/O priority.
    pub priority: IoPriority,
    /// Active worker count.
    pub active_workers: u16,
    /// Detected source/destination media type.
    pub media_type: MediaType,
}

/// Interactive conflict prompt sent to the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictInfo {
    /// Operation identifier.
    pub op_id: Uuid,
    /// Unique conflict prompt identifier.
    pub conflict_id: Uuid,
    /// Source file metadata.
    pub source: FileMetadataSummary,
    /// Existing destination file metadata.
    pub destination: FileMetadataSummary,
}

/// Interactive error prompt sent to the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorInfo {
    /// Operation identifier.
    pub op_id: Uuid,
    /// Unique error prompt identifier.
    pub error_id: Uuid,
    /// Path that failed.
    pub path: String,
    /// Win32 error code if available.
    pub win32_code: Option<u32>,
    /// Human-readable localized error description.
    pub message: String,
    /// Whether UAC elevation might resolve this error (e.g. `ERROR_ACCESS_DENIED`).
    pub can_elevate: bool,
}

/// Interactive delete mode choice prompt sent to the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeletePromptInfo {
    /// Operation identifier.
    pub op_id: Uuid,
    /// Unique delete prompt identifier.
    pub prompt_id: Uuid,
    /// Preview of source paths targeted for deletion.
    pub sources: Vec<String>,
    /// Total number of top-level items selected for deletion.
    pub item_count: usize,
}

/// Record of an item that failed and was skipped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedItem {
    /// Item path.
    pub path: String,
    /// Win32 error code if available.
    pub win32_code: Option<u32>,
    /// Failure description.
    pub message: String,
}

/// Summary emitted when an operation finishes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationSummary {
    /// Operation identifier.
    pub op_id: Uuid,
    /// Operation kind.
    pub kind: OperationKind,
    /// Final phase (`Completed`, `Cancelled`, or `Failed`).
    pub final_phase: OperationPhase,
    /// Total bytes transferred/processed.
    pub bytes_done: u64,
    /// Total items processed.
    pub items_done: u64,
    /// Total items skipped due to conflict or error.
    pub items_skipped: u64,
    /// Elapsed wall-clock milliseconds.
    pub elapsed_ms: u64,
    /// Average speed in bytes per second.
    pub avg_speed_bps: u64,
    /// Failed items list (bounded).
    pub failed_items: Vec<FailedItem>,
}

/// Persisted operation history entry stored in SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    /// Unique history record identifier.
    pub id: Uuid,
    /// Operation kind.
    pub kind: OperationKind,
    /// Source paths summary.
    pub source_summary: String,
    /// Destination path if applicable.
    pub destination: Option<String>,
    /// Total bytes affected.
    pub total_bytes: u64,
    /// Total items affected.
    pub total_items: u64,
    /// Elapsed milliseconds.
    pub elapsed_ms: u64,
    /// Unix epoch timestamp in milliseconds when completed.
    pub completed_unix_ms: i64,
    /// Whether this entry can currently be undone.
    pub can_undo: bool,
    /// Whether this entry has been undone and can be redone.
    pub is_undone: bool,
}

/// Overall service health and capability status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceStatusInfo {
    /// Service process PID.
    pub service_pid: u32,
    /// Service version string.
    pub version: String,
    /// Whether Explorer integration is paused (kill-switch).
    pub integration_paused: bool,
    /// Whether IoRing is supported on this Windows build.
    pub ioring_supported: bool,
    /// Number of currently active operations.
    pub active_operations: usize,
    /// Number of queued operations.
    pub queued_operations: usize,
    /// Whether `FileOpsService` is running with Administrator privileges.
    #[serde(default)]
    pub is_elevated: bool,
}

/// Messages sent from clients (UI, shell extension, Explorer hook, CLI) to `FileOpsService`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum ClientMessage {
    /// Initial handshake identifying the client.
    Hello {
        /// Client protocol version.
        protocol_version: u32,
        /// OS process ID of the client.
        client_pid: u32,
        /// Human-readable client identifier (e.g. `"explorer-hook"`, `"tauri-ui"`).
        client_name: String,
    },
    /// Enqueue and start a file operation.
    StartOperation {
        /// Client-generated correlation ID.
        request_id: Uuid,
        /// Operation type.
        kind: OperationKind,
        /// Source file or directory paths.
        sources: Vec<String>,
        /// Target directory or file path (required for Copy/Move).
        destination: Option<String>,
        /// Delete mode (required for Delete).
        delete_mode: Option<DeleteMode>,
        /// Execution options.
        options: OperationOptions,
    },
    /// Pause an active operation.
    PauseOperation {
        /// Target operation ID.
        op_id: Uuid,
    },
    /// Resume a paused operation.
    ResumeOperation {
        /// Target operation ID.
        op_id: Uuid,
    },
    /// Cancel an active or queued operation.
    CancelOperation {
        /// Target operation ID.
        op_id: Uuid,
    },
    /// Adjust priority of a running or queued operation.
    SetOperationPriority {
        /// Target operation ID.
        op_id: Uuid,
        /// New I/O priority.
        priority: IoPriority,
    },
    /// Answer an interactive conflict prompt.
    ResolveConflict {
        /// Target operation ID.
        op_id: Uuid,
        /// Conflict prompt ID.
        conflict_id: Uuid,
        /// Chosen resolution.
        resolution: ConflictResolution,
        /// Apply the same resolution to all remaining conflicts in this operation.
        apply_to_all: bool,
    },
    /// Answer an interactive error prompt.
    ResolveError {
        /// Target operation ID.
        op_id: Uuid,
        /// Error prompt ID.
        error_id: Uuid,
        /// Chosen resolution.
        resolution: ErrorResolution,
    },
    /// Answer an interactive delete mode choice prompt.
    ResolveDelete {
        /// Target operation ID.
        op_id: Uuid,
        /// Delete prompt ID.
        prompt_id: Uuid,
        /// Chosen delete mode (`RecycleBin`, `Permanent`, or `Cancel`).
        choice: DeleteChoice,
    },
    /// Request current active and queued operations.
    QueryQueue,
    /// Query persisted operation history.
    QueryHistory {
        /// Optional substring filter.
        search: Option<String>,
        /// Maximum entries to return.
        limit: u32,
        /// Pagination offset.
        offset: u32,
    },
    /// Clear persisted operation history.
    ClearHistory,
    /// Undo a completed operation from history.
    UndoOperation {
        /// History entry ID.
        history_id: Uuid,
    },
    /// Redo a previously undone operation.
    RedoOperation {
        /// History entry ID.
        history_id: Uuid,
    },
    /// Retrieve current user settings.
    GetSettings,
    /// Persist updated user settings.
    UpdateSettings {
        /// New settings payload.
        settings: UserSettings,
    },
    /// Toggle Explorer integration pause (fail-open kill switch).
    SetIntegrationPaused {
        /// True to pause interception and pass actions back to Windows Explorer.
        paused: bool,
    },
    /// Query service health and capabilities.
    GetStatus,
    /// Lightweight liveness check used by the Explorer watchdog.
    Ping {
        /// Sequence number echoed back in `Pong`.
        seq: u64,
    },
}

/// Messages sent from `FileOpsService` to connected clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum ServerMessage {
    /// Handshake acknowledgement.
    HelloAck {
        /// Negotiated protocol version.
        protocol_version: u32,
        /// Service process ID.
        server_pid: u32,
        /// Current integration kill-switch state.
        integration_paused: bool,
    },
    /// Operation was validated and accepted into the scheduler.
    OperationAccepted {
        /// Correlation ID from `StartOperation`.
        request_id: Uuid,
        /// Assigned operation ID.
        op_id: Uuid,
    },
    /// Periodic progress update (throttled to <= 30 Hz).
    Progress(OperationProgress),
    /// Conflict requiring user input.
    ConflictPrompt(ConflictInfo),
    /// Delete mode choice requiring user input.
    DeletePrompt(DeletePromptInfo),
    /// Item error requiring user input.
    ErrorPrompt(ErrorInfo),
    /// Operation completed, cancelled, or failed.
    OperationCompleted(OperationSummary),
    /// Snapshot of all active and queued operations.
    QueueSnapshot {
        /// Operations list.
        operations: Vec<OperationProgress>,
    },
    /// Paginated history response.
    HistoryList {
        /// History entries.
        entries: Vec<HistoryEntry>,
    },
    /// Result of an undo or redo request.
    UndoResult {
        /// Target history ID.
        history_id: Uuid,
        /// Whether undo/redo succeeded.
        success: bool,
        /// Human-readable status message.
        message: String,
    },
    /// Current user settings snapshot.
    SettingsSnapshot {
        /// Settings data.
        settings: UserSettings,
    },
    /// Service status snapshot.
    ServiceStatus(ServiceStatusInfo),
    /// Response to `Ping`.
    Pong {
        /// Sequence number echoed from `Ping`.
        seq: u64,
    },
    /// Validation or execution error for a client request.
    RequestRejected {
        /// Optional correlation ID.
        request_id: Option<Uuid>,
        /// Machine-readable error code.
        code: String,
        /// Human-readable error message.
        message: String,
    },
}
