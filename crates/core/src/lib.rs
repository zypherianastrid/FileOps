//! FileOps core file operations engine.
//!
//! Provides streaming directory enumeration, media-aware adaptive scheduling,
//! overlapped/pooled copy pipelines, POSIX permanent delete, Windows v2
//! Recycle Bin (`$R/$I`) support, and SQLite WAL group-commit journaling.

pub mod copy;
pub mod delete;
pub mod engine;
pub mod enumerator;
pub mod journal;
pub mod media;
pub mod move_op;
pub mod path;
pub mod pool;
pub mod prompts;

pub use engine::{execute_operation, OperationSpec};
pub use journal::{IncompleteOperation, JournalError, JournalStore, UndoAction};
pub use media::{is_ioring_supported, probe_volume, select_worker_count, VolumeCapabilities};
pub use prompts::{AtomicProgress, EngineCallbacks, HeadlessCallbacks, OperationControl};

/// Returns the core engine crate version.
pub fn engine_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::Arc;

    use fileops_ipc::{
        ConflictPolicy, ConflictResolution, DeleteMode, OperationKind, OperationOptions,
        OperationPhase, VerificationMode,
    };
    use tempfile::TempDir;
    use uuid::Uuid;

    use super::*;
    use crate::delete::{encode_recycle_info_v2, move_to_recycle_bin, restore_recycled_record};

    #[test]
    fn copy_nested_unicode_and_long_paths_with_blake3() -> Result<(), Box<dyn std::error::Error>> {
        let tmp = TempDir::new()?;
        let src_root = tmp.path().join("src_folder");
        let deep_sub = src_root
            .join("dir_alpha_αβγ")
            .join("a".repeat(90))
            .join("b".repeat(90))
            .join("c".repeat(90));
        fs::create_dir_all(crate::path::to_extended_path(&deep_sub))?;

        let deep_file = deep_sub.join("berkas_uji_日本語.txt");
        let payload = b"FileOps production engine verification payload 1234567890!";
        fs::write(crate::path::to_extended_path(&deep_file), payload)?;

        // Also create a >256 KB file to exercise the overlapped multi-buffer pipeline.
        let large_file = src_root.join("large_blob.bin");
        let large_data = vec![0x5Au8; 600 * 1024];
        fs::write(&large_file, &large_data)?;

        let dest_root = tmp.path().join("dest_folder");
        fs::create_dir_all(&dest_root)?;

        let journal = Arc::new(JournalStore::open_in_memory()?);
        let control = Arc::new(OperationControl::default());
        let callbacks = HeadlessCallbacks::default();

        let spec = OperationSpec {
            op_id: Uuid::new_v4(),
            kind: OperationKind::Copy,
            sources: vec![src_root.clone()],
            destination: Some(dest_root.clone()),
            delete_mode: None,
            options: OperationOptions {
                verification: VerificationMode::Blake3,
                ..Default::default()
            },
        };

        let summary = execute_operation(&spec, &control, Some(&journal), &callbacks);
        assert_eq!(summary.final_phase, OperationPhase::Completed);
        assert_eq!(summary.items_skipped, 0);

        let copied_deep = dest_root
            .join("src_folder")
            .join("dir_alpha_αβγ")
            .join("a".repeat(90))
            .join("b".repeat(90))
            .join("c".repeat(90))
            .join("berkas_uji_日本語.txt");
        let read_back = fs::read(crate::path::to_extended_path(&copied_deep))?;
        assert_eq!(read_back, payload);

        let copied_large = dest_root.join("src_folder").join("large_blob.bin");
        assert_eq!(fs::read(&copied_large)?.len(), large_data.len());

        // Test Undo of Copy removes copied files.
        let history = journal.query_history(None, 10, 0)?;
        assert_eq!(history.len(), 1);
        assert!(history[0].can_undo);
        journal.undo(spec.op_id)?;
        assert!(!crate::path::to_extended_path(&copied_deep).exists());
        Ok(())
    }

    #[test]
    fn conflict_keep_both_and_skip_policies() -> Result<(), Box<dyn std::error::Error>> {
        let tmp = TempDir::new()?;
        let src = tmp.path().join("sample.txt");
        let dst_dir = tmp.path().join("out");
        fs::create_dir_all(&dst_dir)?;
        fs::write(&src, b"new_content")?;
        fs::write(dst_dir.join("sample.txt"), b"existing_content")?;

        let control = Arc::new(OperationControl::default());
        let callbacks = HeadlessCallbacks {
            default_conflict: Some(ConflictResolution::KeepBoth),
            default_error: None,
        };

        let spec = OperationSpec {
            op_id: Uuid::new_v4(),
            kind: OperationKind::Copy,
            sources: vec![src],
            destination: Some(dst_dir.clone()),
            delete_mode: None,
            options: OperationOptions {
                conflict_policy: ConflictPolicy::KeepBoth,
                ..Default::default()
            },
        };

        let summary = execute_operation(&spec, &control, None, &callbacks);
        assert_eq!(summary.final_phase, OperationPhase::Completed);
        assert_eq!(fs::read(dst_dir.join("sample.txt"))?, b"existing_content");
        assert_eq!(fs::read(dst_dir.join("sample (2).txt"))?, b"new_content");
        Ok(())
    }

    #[test]
    fn same_volume_move_and_permanent_delete_readonly() -> Result<(), Box<dyn std::error::Error>> {
        let tmp = TempDir::new()?;
        let folder = tmp.path().join("move_me");
        fs::create_dir_all(&folder)?;
        let file = folder.join("ro.txt");
        fs::write(&file, b"readonly")?;
        let mut perms = fs::metadata(&file)?.permissions();
        perms.set_readonly(true);
        fs::set_permissions(&file, perms)?;

        let dest_dir = tmp.path().join("moved_dest");
        let control = Arc::new(OperationControl::default());
        let callbacks = HeadlessCallbacks::default();
        let journal = Arc::new(JournalStore::open_in_memory()?);

        let move_spec = OperationSpec {
            op_id: Uuid::new_v4(),
            kind: OperationKind::Move,
            sources: vec![folder.clone()],
            destination: Some(dest_dir.clone()),
            delete_mode: None,
            options: OperationOptions::default(),
        };
        let move_res = execute_operation(&move_spec, &control, Some(&journal), &callbacks);
        assert_eq!(move_res.final_phase, OperationPhase::Completed);
        assert!(!folder.exists());
        assert!(dest_dir.join("move_me").join("ro.txt").exists());

        // Permanent delete of read-only file inside moved folder.
        let del_spec = OperationSpec {
            op_id: Uuid::new_v4(),
            kind: OperationKind::Delete,
            sources: vec![dest_dir.join("move_me")],
            destination: None,
            delete_mode: Some(DeleteMode::Permanent),
            options: OperationOptions::default(),
        };
        let del_res = execute_operation(&del_spec, &control, None, &callbacks);
        assert_eq!(del_res.final_phase, OperationPhase::Completed);
        assert!(!dest_dir.join("move_me").exists());
        Ok(())
    }

    #[test]
    fn recycle_bin_v2_format_and_restore_roundtrip() -> Result<(), Box<dyn std::error::Error>> {
        // Verify binary `$I` v2 header layout.
        let info_bytes = encode_recycle_info_v2(r"C:\Temp\demo.txt", 4096, 133_000_000_000_000_000);
        assert_eq!(u64::from_le_bytes(info_bytes[0..8].try_into()?), 2);
        assert_eq!(u64::from_le_bytes(info_bytes[8..16].try_into()?), 4096);

        // Create a real file in temp, recycle it to `$Recycle.Bin`, verify `$R`/`$I` exist, and restore!
        let tmp = TempDir::new()?;
        let victim = tmp.path().join("recycle_restore_test.txt");
        fs::write(&victim, b"restore me from recycle bin")?;
        let ext_victim = crate::path::to_extended_path(&victim);

        let record = move_to_recycle_bin(&ext_victim, 27)?;
        assert!(!victim.exists());
        assert!(record.r_path.exists());
        assert!(record.i_path.exists());

        // Verify $I header starts with version 2.
        let i_data = fs::read(&record.i_path)?;
        assert!(i_data.len() >= 28);
        assert_eq!(u64::from_le_bytes(i_data[0..8].try_into()?), 2);

        restore_recycled_record(&record)?;
        assert!(victim.exists());
        assert_eq!(fs::read(&victim)?, b"restore me from recycle bin");
        assert!(!record.r_path.exists());
        assert!(!record.i_path.exists());
        Ok(())
    }

    #[test]
    fn journal_crash_recovery_lists_incomplete_ops() -> Result<(), Box<dyn std::error::Error>> {
        let journal = JournalStore::open_in_memory()?;
        let id = Uuid::new_v4();
        journal.record_start(
            id,
            OperationKind::Copy,
            r"C:\A",
            &[r"C:\A".to_owned()],
            Some(r"D:\B"),
            None,
        )?;
        let incomplete = journal.list_incomplete_operations()?;
        assert_eq!(incomplete.len(), 1);
        assert_eq!(incomplete[0].op_id, id);
        let _: PathBuf = PathBuf::from(&incomplete[0].sources[0]);
        Ok(())
    }

    #[test]
    fn journal_handles_incompatible_legacy_schema_without_crashing(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let tmp = TempDir::new()?;
        let db_path = tmp.path().join("legacy_journal.db");
        {
            let conn = rusqlite::Connection::open(&db_path)?;
            conn.execute_batch("CREATE TABLE operations (id TEXT PRIMARY KEY, status TEXT);")?;
        }
        let journal = JournalStore::open(&db_path)?;
        let history = journal.query_history(None, 10, 0)?;
        assert!(history.is_empty());
        Ok(())
    }
}
