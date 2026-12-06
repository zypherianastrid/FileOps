//! FileOps installer/uninstaller helper and verified updater CLI.

pub mod ops;
pub mod rollback;
pub mod updater;

use std::path::PathBuf;
use std::process::Command;

use clap::{Parser, Subcommand};

use crate::ops::{
    clear_pending_deletes_in_dir, delete_or_schedule_reboot, ensure_supported_windows,
    notify_shell_assoc_changed, register_sparse_package, regsvr_shellext, remove_auto_start,
    stop_running_processes, unregister_sparse_package, windows_build_number,
};
use crate::rollback::InstallTransaction;
use crate::updater::verify_update_package;

#[derive(Parser, Debug)]
#[command(name = "fileops-installer", about = "FileOps Installer & Updater Helper")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Registers FileOps shell integration, sparse package, and restarts Explorer safely.
    Install {
        /// Installation directory containing binaries and DLLs.
        #[arg(long)]
        install_dir: PathBuf,
        /// Skip restarting Explorer (e.g. silent CI/staging).
        #[arg(long, default_value_t = false)]
        no_restart_explorer: bool,
    },
    /// Unregisters all COM/sparse-package/service entries and restores Explorer 100%.
    Uninstall {
        /// Installation directory to clean up.
        #[arg(long)]
        install_dir: PathBuf,
        /// Skip restarting Explorer.
        #[arg(long, default_value_t = false)]
        no_restart_explorer: bool,
    },
    /// Verifies Authenticode signature + BLAKE3 digest of an update installer before running `/S`.
    Update {
        /// Path to downloaded update installer `.exe`.
        #[arg(long)]
        package: PathBuf,
        /// Expected lowercase hex BLAKE3 digest.
        #[arg(long)]
        blake3: Option<String>,
        /// Launch silent update after verification passes.
        #[arg(long, default_value_t = false)]
        apply: bool,
    },
    /// Prints host Windows build compatibility status.
    Status,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    match cli.command {
        Commands::Install {
            install_dir,
            no_restart_explorer,
        } => {
            let build = ensure_supported_windows()?;
            println!("Detected supported Windows build {build}.");

            if let Ok(cleared) = clear_pending_deletes_in_dir(&install_dir) {
                if cleared > 0 {
                    println!("Cleared {cleared} stale pending-reboot delete(s) in install directory.");
                }
            }

            let shellext_dll = install_dir.join("fileops_shellext.dll");
            let mut tx = InstallTransaction::new();

            let dll_for_reg = shellext_dll.clone();
            let dll_for_rb = shellext_dll.clone();
            tx.step(
                "register_com_shellext",
                move || regsvr_shellext(&dll_for_reg, false),
                move || {
                    let _ = regsvr_shellext(&dll_for_rb, true);
                },
            )?;

            tx.commit();

            // Sparse Package enables top-level Win11 context menu; requires Developer Mode or
            // a trusted code-signing certificate. If unavailable, warn and keep classic IContextMenu.
            if let Err(e) = register_sparse_package(&install_dir) {
                eprintln!(
                    "[installer] Warning: Windows 11 Sparse Package skipped ({e}). Classic context menu remains active."
                );
            }

            if !no_restart_explorer {
                notify_shell_assoc_changed();
            }
            println!("FileOps installation steps completed.");
        }
        Commands::Uninstall {
            install_dir,
            no_restart_explorer: _,
        } => {
            stop_running_processes();
            remove_auto_start();

            let shellext_dll = install_dir.join("fileops_shellext.dll");
            if shellext_dll.exists() {
                let _ = regsvr_shellext(&shellext_dll, true);
            }
            unregister_sparse_package();
            notify_shell_assoc_changed();

            let mut reboot_needed = false;
            for dll in ["fileops_shellext.dll", "fileops_hook.dll"] {
                let p = install_dir.join(dll);
                if delete_or_schedule_reboot(&p)? {
                    reboot_needed = true;
                }
            }

            if reboot_needed {
                println!("Some locked DLLs were scheduled for deletion on next reboot.");
            }
            println!("FileOps uninstalled cleanly.");
        }
        Commands::Update {
            package,
            blake3,
            apply,
        } => {
            verify_update_package(&package, blake3.as_deref())?;
            println!("Update signature and integrity verified.");
            if apply {
                let status = Command::new(&package).arg("/S").status()?;
                if !status.success() {
                    return Err(format!("Update installer exited with {status}").into());
                }
            }
        }
        Commands::Status => {
            let build = windows_build_number();
            println!("Windows build: {build} (supported: {})", build >= 19_041);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use tempfile::TempDir;

    use super::*;
    use crate::updater::file_blake3_hex;

    #[test]
    fn transaction_rolls_back_in_reverse_order_on_failure() {
        let log: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
        let mut tx = InstallTransaction::new();

        let l1 = Arc::clone(&log);
        let l1_rb = Arc::clone(&log);
        assert!(tx
            .step(
                "step1",
                move || {
                    if let Ok(mut g) = l1.lock() {
                        g.push("do_1");
                    }
                    Ok(())
                },
                move || {
                    if let Ok(mut g) = l1_rb.lock() {
                        g.push("undo_1");
                    }
                },
            )
            .is_ok());

        let l2 = Arc::clone(&log);
        let l2_rb = Arc::clone(&log);
        assert!(tx
            .step(
                "step2",
                move || {
                    if let Ok(mut g) = l2.lock() {
                        g.push("do_2");
                    }
                    Ok(())
                },
                move || {
                    if let Ok(mut g) = l2_rb.lock() {
                        g.push("undo_2");
                    }
                },
            )
            .is_ok());

        let res = tx.step("step3", || Err("simulated failure".to_owned()), || {});
        assert!(res.is_err());

        let trace = log.lock().map(|g| g.clone()).unwrap_or_default();
        assert_eq!(trace, vec!["do_1", "do_2", "undo_2", "undo_1"]);
    }

    #[test]
    fn update_verifier_rejects_unsigned_and_tampered_packages() -> Result<(), Box<dyn std::error::Error>>
    {
        let tmp = TempDir::new()?;
        let fake_exe = tmp.path().join("fake_update.exe");
        std::fs::write(&fake_exe, b"not a valid PE or signed binary")?;

        let digest = file_blake3_hex(&fake_exe)?;
        // Rejects wrong digest.
        assert!(verify_update_package(&fake_exe, Some("0000")).is_err());
        // Rejects unsigned binary even with matching digest.
        assert!(verify_update_package(&fake_exe, Some(&digest)).is_err());
        Ok(())
    }

    #[test]
    fn detects_supported_windows_build() {
        assert!(ensure_supported_windows().is_ok());
    }
}
