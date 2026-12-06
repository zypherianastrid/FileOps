//! SQLite WAL crash-recovery journal, history store, and Undo/Redo engine.
//!
//! Uses `PRAGMA journal_mode=WAL` and `PRAGMA synchronous=NORMAL` with
//! group-commit batching (never per-file fsync) to keep journal overhead negligible.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use fileops_ipc::{DeleteMode, HistoryEntry, OperationKind};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::delete::{move_to_recycle_bin, permanent_delete, restore_recycled_record, RecycledRecord};
use crate::path::{to_display_path, to_extended_path};

/// Errors produced by the SQLite WAL journal.
#[derive(Debug, Error)]
pub enum JournalError {
    /// Underlying SQLite error.
    #[error("SQLite journal error: {0}")]
    Sql(#[from] rusqlite::Error),

    /// Serialization error for undo records.
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),

    /// Undo/redo I/O failure.
    #[error("undo I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// Requested history entry does not exist or cannot be undone/redone.
    #[error("history entry unavailable: {0}")]
    Unavailable(String),
}

/// Action recorded for an individual item so operations can be undone or resumed.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UndoAction {
    /// A file or directory created by Copy (undo deletes it).
    CreatedCopy {
        /// Destination path created.
        dest_path: String,
        /// True if item is a directory.
        is_dir: bool,
    },
    /// An item moved from `src_path` to `dest_path` (undo moves it back).
    MovedItem {
        /// Original source path.
        src_path: String,
        /// New destination path.
        dest_path: String,
    },
    /// An item moved to Recycle Bin (undo restores `$R` to `original_path`).
    RecycledItem {
        /// Original display path.
        original_path: String,
        /// `$R...` path inside `$Recycle.Bin`.
        r_path: String,
        /// `$I...` metadata path inside `$Recycle.Bin`.
        i_path: String,
    },
}

/// Persisted crash-recovery record for an in-flight operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IncompleteOperation {
    /// Operation UUID.
    pub op_id: Uuid,
    /// Kind of operation.
    pub kind: OperationKind,
    /// Source paths.
    pub sources: Vec<String>,
    /// Destination path if applicable.
    pub destination: Option<String>,
    /// Delete mode if applicable.
    pub delete_mode: Option<DeleteMode>,
}

/// Thread-safe SQLite WAL journal manager.
pub struct JournalStore {
    conn: Mutex<Connection>,
}

impl JournalStore {
    /// Opens or creates the SQLite WAL journal database at `db_path`.
    pub fn open(db_path: &Path) -> Result<Self, JournalError> {
        if let Some(parent) = db_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(db_path)?;
        // Check if an incompatible legacy `operations` table exists without `completed_unix_ms`.
        let has_legacy_table: bool = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='operations'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0)
            > 0;
        if has_legacy_table {
            let has_col: bool = conn
                .prepare("PRAGMA table_info(operations)")?
                .query_map([], |r| r.get::<_, String>(1))?
                .filter_map(Result::ok)
                .any(|name| name == "completed_unix_ms");
            if !has_col {
                conn.execute_batch(
                    "DROP TABLE IF EXISTS undo_actions; DROP TABLE IF EXISTS operations;",
                )?;
            }
        }
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA temp_store = MEMORY;
            PRAGMA mmap_size = 67108864;

            CREATE TABLE IF NOT EXISTS operations (
                op_id TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                source_summary TEXT NOT NULL,
                destination TEXT,
                sources_json TEXT NOT NULL,
                delete_mode TEXT,
                status TEXT NOT NULL,
                total_bytes INTEGER NOT NULL DEFAULT 0,
                total_items INTEGER NOT NULL DEFAULT 0,
                elapsed_ms INTEGER NOT NULL DEFAULT 0,
                completed_unix_ms INTEGER NOT NULL DEFAULT 0,
                can_undo INTEGER NOT NULL DEFAULT 0,
                is_undone INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS undo_actions (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                op_id TEXT NOT NULL,
                action_json TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_undo_op ON undo_actions(op_id);
            CREATE INDEX IF NOT EXISTS idx_ops_completed ON operations(completed_unix_ms DESC);
            ",
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Opens an in-memory SQLite WAL journal (useful for unit tests and benchmarks).
    pub fn open_in_memory() -> Result<Self, JournalError> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(
            "
            CREATE TABLE operations (
                op_id TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                source_summary TEXT NOT NULL,
                destination TEXT,
                sources_json TEXT NOT NULL,
                delete_mode TEXT,
                status TEXT NOT NULL,
                total_bytes INTEGER NOT NULL DEFAULT 0,
                total_items INTEGER NOT NULL DEFAULT 0,
                elapsed_ms INTEGER NOT NULL DEFAULT 0,
                completed_unix_ms INTEGER NOT NULL DEFAULT 0,
                can_undo INTEGER NOT NULL DEFAULT 0,
                is_undone INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE undo_actions (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                op_id TEXT NOT NULL,
                action_json TEXT NOT NULL
            );
            ",
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Records operation start intent before workers begin.
    pub fn record_start(
        &self,
        op_id: Uuid,
        kind: OperationKind,
        source_summary: &str,
        sources: &[String],
        destination: Option<&str>,
        delete_mode: Option<DeleteMode>,
    ) -> Result<(), JournalError> {
        let kind_str = serde_json::to_string(&kind)?;
        let sources_json = serde_json::to_string(sources)?;
        let del_str = delete_mode.map(|d| serde_json::to_string(&d)).transpose()?;
        let guard = self
            .conn
            .lock()
            .map_err(|_| JournalError::Unavailable("journal lock poisoned".to_owned()))?;
        guard.execute(
            "INSERT OR REPLACE INTO operations
             (op_id, kind, source_summary, destination, sources_json, delete_mode, status)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'in_progress')",
            params![
                op_id.to_string(),
                kind_str,
                source_summary,
                destination,
                sources_json,
                del_str,
            ],
        )?;
        Ok(())
    }

    /// Appends a batch of undo/recovery actions in a single SQLite group-commit transaction.
    pub fn append_actions_batch(
        &self,
        op_id: Uuid,
        actions: &[UndoAction],
    ) -> Result<(), JournalError> {
        if actions.is_empty() {
            return Ok(());
        }
        let mut guard = self
            .conn
            .lock()
            .map_err(|_| JournalError::Unavailable("journal lock poisoned".to_owned()))?;
        let tx = guard.transaction()?;
        {
            let mut stmt =
                tx.prepare_cached("INSERT INTO undo_actions (op_id, action_json) VALUES (?1, ?2)")?;
            let op_str = op_id.to_string();
            for act in actions {
                let json = serde_json::to_string(act)?;
                stmt.execute(params![&op_str, json])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Marks an operation completed (or cancelled/failed) and enables Undo if applicable.
    pub fn record_completion(
        &self,
        op_id: Uuid,
        status: &str,
        total_bytes: u64,
        total_items: u64,
        elapsed_ms: u64,
        can_undo: bool,
    ) -> Result<(), JournalError> {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let guard = self
            .conn
            .lock()
            .map_err(|_| JournalError::Unavailable("journal lock poisoned".to_owned()))?;
        guard.execute(
            "UPDATE operations
             SET status = ?2, total_bytes = ?3, total_items = ?4,
                 elapsed_ms = ?5, completed_unix_ms = ?6, can_undo = ?7
             WHERE op_id = ?1",
            params![
                op_id.to_string(),
                status,
                total_bytes as i64,
                total_items as i64,
                elapsed_ms as i64,
                now_ms,
                i32::from(can_undo),
            ],
        )?;
        Ok(())
    }

    /// Lists incomplete (`in_progress`) operations left over from a previous crash.
    pub fn list_incomplete_operations(&self) -> Result<Vec<IncompleteOperation>, JournalError> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| JournalError::Unavailable("journal lock poisoned".to_owned()))?;
        let mut stmt = guard.prepare(
            "SELECT op_id, kind, sources_json, destination, delete_mode
             FROM operations WHERE status = 'in_progress'",
        )?;
        let rows = stmt.query_map([], |row| {
            let id_str: String = row.get(0)?;
            let kind_str: String = row.get(1)?;
            let sources_json: String = row.get(2)?;
            let destination: Option<String> = row.get(3)?;
            let del_str: Option<String> = row.get(4)?;
            Ok((id_str, kind_str, sources_json, destination, del_str))
        })?;

        let mut out = Vec::new();
        for row in rows {
            let (id_str, kind_str, sources_json, destination, del_str) = row?;
            let Ok(op_id) = Uuid::parse_str(&id_str) else {
                continue;
            };
            let kind: OperationKind = serde_json::from_str(&kind_str)?;
            let sources: Vec<String> = serde_json::from_str(&sources_json)?;
            let delete_mode: Option<DeleteMode> = del_str
                .as_deref()
                .map(serde_json::from_str)
                .transpose()?;
            out.push(IncompleteOperation {
                op_id,
                kind,
                sources,
                destination,
                delete_mode,
            });
        }
        Ok(out)
    }

    /// Queries completed history entries, optionally filtered by substring.
    pub fn query_history(
        &self,
        search: Option<&str>,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<HistoryEntry>, JournalError> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| JournalError::Unavailable("journal lock poisoned".to_owned()))?;
        let pattern = search
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("%{s}%"));

        let mut stmt = guard.prepare(
            "SELECT op_id, kind, source_summary, destination, total_bytes, total_items,
                    elapsed_ms, completed_unix_ms, can_undo, is_undone
             FROM operations
             WHERE status != 'in_progress'
               AND (?1 IS NULL OR source_summary LIKE ?1 OR COALESCE(destination, '') LIKE ?1)
             ORDER BY completed_unix_ms DESC
             LIMIT ?2 OFFSET ?3",
        )?;

        let rows = stmt.query_map(params![pattern, limit, offset], |row| {
            let id_str: String = row.get(0)?;
            let kind_str: String = row.get(1)?;
            let source_summary: String = row.get(2)?;
            let destination: Option<String> = row.get(3)?;
            let total_bytes: i64 = row.get(4)?;
            let total_items: i64 = row.get(5)?;
            let elapsed_ms: i64 = row.get(6)?;
            let completed_unix_ms: i64 = row.get(7)?;
            let can_undo: i32 = row.get(8)?;
            let is_undone: i32 = row.get(9)?;
            Ok((
                id_str,
                kind_str,
                source_summary,
                destination,
                total_bytes,
                total_items,
                elapsed_ms,
                completed_unix_ms,
                can_undo,
                is_undone,
            ))
        })?;

        let mut entries = Vec::new();
        for r in rows {
            let (
                id_str,
                kind_str,
                source_summary,
                destination,
                total_bytes,
                total_items,
                elapsed_ms,
                completed_unix_ms,
                can_undo,
                is_undone,
            ) = r?;
            if let Ok(id) = Uuid::parse_str(&id_str) {
                let kind: OperationKind = serde_json::from_str(&kind_str)?;
                entries.push(HistoryEntry {
                    id,
                    kind,
                    source_summary,
                    destination,
                    total_bytes: total_bytes.max(0) as u64,
                    total_items: total_items.max(0) as u64,
                    elapsed_ms: elapsed_ms.max(0) as u64,
                    completed_unix_ms,
                    can_undo: can_undo != 0,
                    is_undone: is_undone != 0,
                });
            }
        }
        Ok(entries)
    }

    /// Clears all completed history and associated undo logs.
    pub fn clear_history(&self) -> Result<(), JournalError> {
        let mut guard = self
            .conn
            .lock()
            .map_err(|_| JournalError::Unavailable("journal lock poisoned".to_owned()))?;
        let tx = guard.transaction()?;
        tx.execute(
            "DELETE FROM undo_actions WHERE op_id IN (SELECT op_id FROM operations WHERE status != 'in_progress')",
            [],
        )?;
        tx.execute("DELETE FROM operations WHERE status != 'in_progress'", [])?;
        tx.commit()?;
        Ok(())
    }

    /// Undoes a completed Copy, Move, or Recycle Bin Delete operation.
    pub fn undo(&self, op_id: Uuid) -> Result<String, JournalError> {
        let (can_undo, is_undone, actions) = self.load_undo_state(op_id)?;
        if !can_undo || is_undone {
            return Err(JournalError::Unavailable(
                "Operation is not undoable or already undone".to_owned(),
            ));
        }

        // Reverse order so files inside copied directories are removed before their parent dirs.
        for act in actions.iter().rev() {
            match act {
                UndoAction::CreatedCopy { dest_path, is_dir } => {
                    let ext = to_extended_path(Path::new(dest_path));
                    if ext.exists() {
                        let _ = permanent_delete(&ext, *is_dir);
                    }
                }
                UndoAction::MovedItem {
                    src_path,
                    dest_path,
                } => {
                    let src_ext = to_extended_path(Path::new(src_path));
                    let dst_ext = to_extended_path(Path::new(dest_path));
                    if let Some(parent) = src_ext.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    if dst_ext.exists() {
                        fs::rename(&dst_ext, &src_ext)?;
                    }
                }
                UndoAction::RecycledItem {
                    original_path,
                    r_path,
                    i_path,
                } => {
                    restore_recycled_record(&RecycledRecord {
                        original_path: PathBuf::from(original_path),
                        r_path: PathBuf::from(r_path),
                        i_path: PathBuf::from(i_path),
                    })?;
                }
            }
        }

        let guard = self
            .conn
            .lock()
            .map_err(|_| JournalError::Unavailable("journal lock poisoned".to_owned()))?;
        guard.execute(
            "UPDATE operations SET is_undone = 1 WHERE op_id = ?1",
            params![op_id.to_string()],
        )?;
        Ok(format!("Undid {} item(s)", actions.len()))
    }

    /// Redoes a previously undone Move or Recycle Bin Delete operation.
    pub fn redo(&self, op_id: Uuid) -> Result<String, JournalError> {
        let (can_undo, is_undone, actions) = self.load_undo_state(op_id)?;
        if !can_undo || !is_undone {
            return Err(JournalError::Unavailable(
                "Operation has not been undone".to_owned(),
            ));
        }

        let mut updated_actions = Vec::with_capacity(actions.len());
        for act in actions {
            match act {
                UndoAction::MovedItem {
                    src_path,
                    dest_path,
                } => {
                    let src_ext = to_extended_path(Path::new(&src_path));
                    let dst_ext = to_extended_path(Path::new(&dest_path));
                    if let Some(parent) = dst_ext.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    if src_ext.exists() {
                        fs::rename(&src_ext, &dst_ext)?;
                    }
                    updated_actions.push(UndoAction::MovedItem {
                        src_path,
                        dest_path,
                    });
                }
                UndoAction::RecycledItem { original_path, .. } => {
                    let ext = to_extended_path(Path::new(&original_path));
                    let size = fs::metadata(&ext).map(|m| m.len()).unwrap_or(0);
                    let rec = move_to_recycle_bin(&ext, size)?;
                    updated_actions.push(UndoAction::RecycledItem {
                        original_path: to_display_path(&rec.original_path),
                        r_path: rec.r_path.to_string_lossy().into_owned(),
                        i_path: rec.i_path.to_string_lossy().into_owned(),
                    });
                }
                UndoAction::CreatedCopy { dest_path, is_dir } => {
                    return Err(JournalError::Unavailable(format!(
                        "Redo is not supported for deleted copy target '{dest_path}' (is_dir={is_dir})"
                    )));
                }
            }
        }

        let mut guard = self
            .conn
            .lock()
            .map_err(|_| JournalError::Unavailable("journal lock poisoned".to_owned()))?;
        let tx = guard.transaction()?;
        tx.execute(
            "DELETE FROM undo_actions WHERE op_id = ?1",
            params![op_id.to_string()],
        )?;
        {
            let mut stmt =
                tx.prepare_cached("INSERT INTO undo_actions (op_id, action_json) VALUES (?1, ?2)")?;
            for act in &updated_actions {
                stmt.execute(params![op_id.to_string(), serde_json::to_string(act)?])?;
            }
        }
        tx.execute(
            "UPDATE operations SET is_undone = 0 WHERE op_id = ?1",
            params![op_id.to_string()],
        )?;
        tx.commit()?;

        Ok(format!("Redid {} item(s)", updated_actions.len()))
    }

    fn load_undo_state(&self, op_id: Uuid) -> Result<(bool, bool, Vec<UndoAction>), JournalError> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| JournalError::Unavailable("journal lock poisoned".to_owned()))?;
        let (can_undo, is_undone): (i32, i32) = guard
            .query_row(
                "SELECT can_undo, is_undone FROM operations WHERE op_id = ?1",
                params![op_id.to_string()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|_| JournalError::Unavailable("Operation not found".to_owned()))?;

        let mut stmt =
            guard.prepare("SELECT action_json FROM undo_actions WHERE op_id = ?1 ORDER BY id ASC")?;
        let rows = stmt.query_map(params![op_id.to_string()], |row| row.get::<_, String>(0))?;
        let mut actions = Vec::new();
        for r in rows {
            let json = r?;
            actions.push(serde_json::from_str(&json)?);
        }
        Ok((can_undo != 0, is_undone != 0, actions))
    }
}
