//! FileOps Explorer interception and fail-open watchdog DLL.
//!
//! Designed to be minimal, defensive, and non-blocking inside `explorer.exe`.
//! Automatically fails open to native Windows Explorer behavior if:
//! - The Windows build is unrecognized
//! - `FileOpsService` stops or crashes
//! - The user enables "Pause Integration"

pub mod compat;
pub mod input_hook;
pub mod ui_hide;
pub mod watchdog;

use core::ffi::c_void;

use windows::Win32::Foundation::{BOOL, HINSTANCE, HMODULE};
use windows::Win32::System::SystemServices::{DLL_PROCESS_ATTACH, DLL_PROCESS_DETACH};

use crate::compat::{detect_windows_compat, is_explorer_process};
use crate::input_hook::{install_thread_hook, uninstall_thread_hook};
use crate::watchdog::{set_build_supported, should_intercept, start_watchdog, stop_watchdog};

/// Returns the hook crate version.
pub fn hook_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Win32 DLL entrypoint. Only activates hooks when loaded inside `explorer.exe`
/// on a recognized Windows 10/11 build.
///
/// # Safety
/// Called by the Windows loader with valid `HMODULE` and attach/detach reason flags.
#[no_mangle]
pub unsafe extern "system" fn DllMain(
    hinst_dll: HMODULE,
    fdw_reason: u32,
    _lpv_reserved: *mut c_void,
) -> BOOL {
    match fdw_reason {
        DLL_PROCESS_ATTACH => {
            let compat = detect_windows_compat();
            set_build_supported(compat.is_supported());
            if compat.is_supported() && is_explorer_process() {
                start_watchdog();
                let _ = install_thread_hook(HINSTANCE(hinst_dll.0));
            }
        }
        DLL_PROCESS_DETACH => {
            uninstall_thread_hook();
            stop_watchdog();
        }
        _ => {}
    }
    BOOL(1)
}

/// Explicitly reports whether Explorer interception is currently active (not failed-open).
#[no_mangle]
pub extern "C" fn fileops_hook_is_active() -> bool {
    should_intercept()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input_hook::{is_editable_class_name, is_supported_explorer_root};
    use crate::watchdog::{enqueue_hook_command, HookCommand};
    use fileops_ipc::OperationKind;

    #[test]
    fn detects_supported_windows_10_or_11_build() {
        let compat = detect_windows_compat();
        assert!(compat.is_supported());
    }

    #[test]
    fn fails_open_when_service_is_offline() {
        // Without a running FileOpsService, `should_intercept()` must be false (fail-open).
        stop_watchdog();
        assert!(!should_intercept());
        let accepted = enqueue_hook_command(HookCommand {
            kind: OperationKind::Copy,
            sources: vec![r"C:\test.txt".to_owned()],
            destination: Some(r"D:\out".to_owned()),
            delete_mode: None,
        });
        assert!(!accepted);
    }

    #[test]
    fn never_intercepts_inside_editable_controls() {
        assert!(is_editable_class_name("Edit"));
        assert!(is_editable_class_name("RichEditD2DPT"));
        assert!(is_editable_class_name("ComboBox"));
        assert!(!is_editable_class_name("SysListView32"));
        assert!(!is_editable_class_name("DirectUIHWND"));

        assert!(is_supported_explorer_root("CabinetWClass"));
        assert!(is_supported_explorer_root("Progman"));
        assert!(is_supported_explorer_root("#32770"));
        assert!(!is_supported_explorer_root("Notepad"));
    }
}
