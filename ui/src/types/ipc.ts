export type OperationKind = "copy" | "move" | "delete";
export type OperationPhase =
  | "queued"
  | "enumerating"
  | "transferring"
  | "verifying"
  | "finalizing"
  | "paused"
  | "completed"
  | "cancelled"
  | "failed";

export type ConflictPolicy =
  | "ask"
  | "overwrite"
  | "skip"
  | "keep_both"
  | "overwrite_if_newer"
  | "overwrite_if_size_differs";

export type ConflictResolution =
  | "overwrite"
  | "skip"
  | "keep_both"
  | "overwrite_if_newer"
  | "overwrite_if_size_differs";

export type ErrorResolution = "retry" | "skip" | "skip_all" | "abort" | "elevate";
export type DeleteChoice = "recycle_bin" | "permanent" | "cancel";
export type IoPriority = "background" | "normal" | "high";
export type PerformanceMode = "auto" | "eco" | "maximum";
export type VerificationMode = "none" | "blake3";
export type Language = "id" | "en";
export type ThemePreference = "system" | "light" | "dark";
export type MediaType = "nvme" | "ssd" | "hdd" | "smb" | "removable" | "unknown";

export interface FileMetadataSummary {
  path: string;
  size_bytes: number;
  modified_unix_ms: number;
  is_dir: boolean;
}

export interface OperationProgress {
  op_id: string;
  kind: OperationKind;
  phase: OperationPhase;
  source_summary: string;
  destination: string | null;
  current_item: string;
  current_item_bytes: number;
  current_item_total_bytes: number;
  bytes_done: number;
  bytes_total: number;
  items_done: number;
  items_total: number;
  enumeration_complete: boolean;
  speed_bps: number;
  eta_seconds: number | null;
  priority: IoPriority;
  active_workers: number;
  media_type: MediaType;
}

export interface ConflictInfo {
  op_id: string;
  conflict_id: string;
  source: FileMetadataSummary;
  destination: FileMetadataSummary;
}

export interface ErrorInfo {
  op_id: string;
  error_id: string;
  path: string;
  win32_code: number | null;
  message: string;
  can_elevate: boolean;
}

export interface DeletePromptInfo {
  op_id: string;
  prompt_id: string;
  sources: string[];
  item_count: number;
}

export interface HistoryEntry {
  id: string;
  kind: OperationKind;
  source_summary: string;
  destination: string | null;
  total_bytes: number;
  total_items: number;
  elapsed_ms: number;
  completed_unix_ms: number;
  can_undo: boolean;
  is_undone: boolean;
}

export interface UserSettings {
  default_conflict_policy: ConflictPolicy;
  default_verification: VerificationMode;
  performance_mode: PerformanceMode;
  thread_override: number | null;
  throttle_bps: number | null;
  confirm_recycle_delete: boolean;
  confirm_permanent_delete: boolean;
  language: Language;
  theme: ThemePreference;
  auto_start: boolean;
  integration_paused: boolean;
}

export interface ServiceStatusInfo {
  service_pid: number;
  version: string;
  integration_paused: boolean;
  ioring_supported: boolean;
  active_operations: number;
  queued_operations: number;
  is_elevated?: boolean;
}

export type ServerMessage =
  | { type: "progress"; payload: OperationProgress }
  | { type: "conflict_prompt"; payload: ConflictInfo }
  | { type: "delete_prompt"; payload: DeletePromptInfo }
  | { type: "error_prompt"; payload: ErrorInfo }
  | { type: "operation_completed"; payload: { op_id: string; final_phase: OperationPhase } }
  | { type: "queue_snapshot"; payload: { operations: OperationProgress[] } }
  | { type: "history_list"; payload: { entries: HistoryEntry[] } }
  | { type: "undo_result"; payload: { history_id: string; success: boolean; message: string } }
  | { type: "settings_snapshot"; payload: { settings: UserSettings } }
  | { type: "service_status"; payload: ServiceStatusInfo };
