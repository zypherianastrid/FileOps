//! Hides or disables native Windows Explorer Ribbon / Command Bar action surfaces
//! when FileOps interception is active, and restores them on fail-open or pause.

use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, GetClassNameW, ShowWindow, SW_HIDE, SW_SHOW,
};

use crate::watchdog::should_intercept;

/// Synchronizes native Explorer Ribbon/CommandBar visibility with `should_intercept()`.
///
/// Called periodically from a non-UI background thread or on Explorer window activation.
pub fn sync_native_ui_visibility(explorer_hwnd: HWND) {
    if explorer_hwnd.is_invalid() {
        return;
    }
    let hide = should_intercept();
    let flag = LPARAM(isize::from(hide));
    // SAFETY: `enum_child_proc` only reads child class names and toggles `EnableWindow`/`ShowWindow`.
    let _ = unsafe { EnumChildWindows(explorer_hwnd, Some(enum_child_proc), flag) };
}

unsafe extern "system" fn enum_child_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let hide = lparam.0 != 0;
    let mut buf = [0u16; 128];
    // SAFETY: `buf` has 128 UTF-16 code units.
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len > 0 {
        let class_name = String::from_utf16_lossy(&buf[..len as usize]);
        // Target Win10 Ribbon command bar dock and Win11 XAML CommandBar host.
        if class_name == "UIRibbonCommandBarDock"
            || class_name == "Microsoft.UI.Content.DesktopChildSiteBridge"
        {
            // SAFETY: Restores or hides native command surfaces without destroying them.
            unsafe {
                let _ = EnableWindow(hwnd, !hide);
                let _ = ShowWindow(hwnd, if hide { SW_HIDE } else { SW_SHOW });
            }
        }
    }
    BOOL(1)
}
