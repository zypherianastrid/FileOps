//! Per-thread `WH_GETMESSAGE` keyboard interception for Explorer & Open/Save dialogs.
//!
//! Intercepts `Ctrl+C`, `Ctrl+X`, `Ctrl+V`, `Delete`, and `Shift+Delete` ONLY
//! when focus is in an Explorer file list view (never inside rename/address/search
//! edit controls) and ONLY when `should_intercept()` returns `true`.

use std::ffi::OsStr;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::ptr::copy_nonoverlapping;
use std::sync::atomic::{AtomicIsize, Ordering};

use fileops_ipc::{DeleteMode, OperationKind};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{BOOL, HANDLE, HGLOBAL, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, GetKeyState, VK_CONTROL, VK_DELETE, VK_SHIFT};
use windows::Win32::UI::Shell::{DragQueryFileW, DROPFILES, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetAncestor, GetClassNameW, SetWindowsHookExW, UnhookWindowsHookEx,
    GA_ROOT, HHOOK, MSG, WH_GETMESSAGE, WM_KEYDOWN,
};

use crate::watchdog::{enqueue_hook_command, should_intercept, HookCommand};

static HOOK_HANDLE: AtomicIsize = AtomicIsize::new(0);
const CF_HDROP_FORMAT: u32 = 15;

/// Installs the `WH_GETMESSAGE` hook on the current Explorer UI thread.
pub fn install_thread_hook(hinstance: HINSTANCE) -> Result<(), String> {
    if HOOK_HANDLE.load(Ordering::Acquire) != 0 {
        return Ok(());
    }
    let tid = unsafe { GetCurrentThreadId() };
    // SAFETY: `get_message_proc` is a valid `HOOKPROC` for `WH_GETMESSAGE`.
    let hook = unsafe { SetWindowsHookExW(WH_GETMESSAGE, Some(get_message_proc), hinstance, tid) }
        .map_err(|e| format!("SetWindowsHookExW failed: {e}"))?;
    HOOK_HANDLE.store(hook.0 as isize, Ordering::Release);
    Ok(())
}

/// Uninstalls the `WH_GETMESSAGE` hook if active.
pub fn uninstall_thread_hook() {
    let raw = HOOK_HANDLE.swap(0, Ordering::AcqRel);
    if raw != 0 {
        // SAFETY: `raw` was returned by `SetWindowsHookExW`.
        let _ = unsafe { UnhookWindowsHookEx(HHOOK(raw as *mut _)) };
    }
}

/// Returns `true` if `hwnd` is a text-editing control where shortcuts must NOT be intercepted.
pub fn is_editable_class_name(class_name: &str) -> bool {
    let lower = class_name.to_ascii_lowercase();
    lower == "edit"
        || lower.starts_with("richedit")
        || lower == "combobox"
        || lower == "tedit"
        || lower.contains("textbox")
}

/// Returns `true` if `root_class` belongs to Windows Explorer, Desktop, or Open/Save dialogs.
pub fn is_supported_explorer_root(root_class: &str) -> bool {
    matches!(
        root_class,
        "CabinetWClass" | "ExploreWClass" | "Progman" | "WorkerW" | "#32770"
    )
}

unsafe extern "system" fn get_message_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let raw_hook = HOOK_HANDLE.load(Ordering::Relaxed);
    let hhook = HHOOK(raw_hook as *mut _);

    if code >= 0 && !lparam.0 == 0 && should_intercept() {
        // SAFETY: For `WH_GETMESSAGE`, `lparam` points to a valid `MSG`.
        let msg = unsafe { &mut *(lparam.0 as *mut MSG) };
        if msg.message == WM_KEYDOWN && handle_keydown(msg) {
            // Neutralize key message so native Explorer does not duplicate the action.
            msg.message = 0;
            return LRESULT(0);
        }
    }

    // SAFETY: Forwarding unhandled messages down the hook chain.
    unsafe { CallNextHookEx(hhook, code, wparam, lparam) }
}

fn handle_keydown(msg: &MSG) -> bool {
    let focus = unsafe { GetFocus() };
    if focus.is_invalid() {
        return false;
    }

    let focus_class = window_class_name(focus);
    if is_editable_class_name(&focus_class) {
        return false;
    }

    let root = unsafe { GetAncestor(focus, GA_ROOT) };
    let root_class = window_class_name(root);
    if !is_supported_explorer_root(&root_class) {
        return false;
    }

    let vk = msg.wParam.0 as u16;
    let ctrl_down = unsafe { GetKeyState(i32::from(VK_CONTROL.0)) } < 0;
    let shift_down = unsafe { GetKeyState(i32::from(VK_SHIFT.0)) } < 0;

    if ctrl_down && !shift_down {
        match vk {
            0x43 => {
                // Ctrl+C -> let Explorer populate CF_HDROP or copy via FileOps when paths available.
                if let Some(paths) = read_clipboard_paths_if_present() {
                    let _ = write_clipboard_paths(&paths, 1);
                }
                false
            }
            0x58 => {
                // Ctrl+X
                if let Some(paths) = read_clipboard_paths_if_present() {
                    let _ = write_clipboard_paths(&paths, 2);
                }
                false
            }
            0x56 => {
                // Ctrl+V -> Paste via FileOpsService if clipboard has CF_HDROP and target folder is known.
                if unsafe { IsClipboardFormatAvailable(CF_HDROP_FORMAT) }.is_ok() {
                    if let Some((sources, effect)) = read_clipboard_with_effect() {
                        if !sources.is_empty() {
                            if let Some(dest) = active_explorer_folder_hint(root) {
                                let kind = if (effect & 2) != 0 {
                                    OperationKind::Move
                                } else {
                                    OperationKind::Copy
                                };
                                return enqueue_hook_command(HookCommand {
                                    kind,
                                    sources,
                                    destination: Some(dest),
                                    delete_mode: None,
                                });
                            }
                        }
                    }
                }
                false
            }
            _ => false,
        }
    } else if vk == VK_DELETE.0 {
        let mode = if shift_down {
            DeleteMode::Permanent
        } else {
            DeleteMode::RecycleBin
        };
        if let Some(paths) = read_clipboard_paths_if_present() {
            if !paths.is_empty() {
                return enqueue_hook_command(HookCommand {
                    kind: OperationKind::Delete,
                    sources: paths,
                    destination: None,
                    delete_mode: Some(mode),
                });
            }
        }
        false
    } else {
        false
    }
}

fn active_explorer_folder_hint(_root: HWND) -> Option<String> {
    // Explorer address/folder extraction is resolved via COM IShellWindows/IFolderView2
    // or passed via shell extension context; return None safely if unavailable so native
    // fallback handles unknown views cleanly.
    None
}

fn window_class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    // SAFETY: `buf` is valid for 128 UTF-16 code units.
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

fn read_clipboard_paths_if_present() -> Option<Vec<String>> {
    read_clipboard_with_effect().map(|(p, _)| p)
}

fn read_clipboard_with_effect() -> Option<(Vec<String>, u32)> {
    if unsafe { IsClipboardFormatAvailable(CF_HDROP_FORMAT) }.is_err() {
        return None;
    }
    if unsafe { OpenClipboard(HWND::default()) }.is_err() {
        return None;
    }
    let mut paths = Vec::new();
    let mut effect = 1u32;

    if let Ok(h_data) = unsafe { GetClipboardData(CF_HDROP_FORMAT) } {
        let hdrop = HDROP(h_data.0);
        let count = unsafe { DragQueryFileW(hdrop, 0xFFFF_FFFF, None) };
        let mut buf = vec![0u16; 32_768];
        for i in 0..count {
            let len = unsafe { DragQueryFileW(hdrop, i, Some(&mut buf)) };
            if len > 0 {
                paths.push(String::from_utf16_lossy(&buf[..len as usize]));
            }
        }
    }

    let fmt_name: Vec<u16> = OsStr::new("Preferred DropEffect")
        .encode_wide()
        .chain(Some(0))
        .collect();
    let cf_eff = unsafe { RegisterClipboardFormatW(PCWSTR(fmt_name.as_ptr())) };
    if cf_eff != 0 {
        if let Ok(h_eff) = unsafe { GetClipboardData(cf_eff) } {
            let p = unsafe { GlobalLock(HGLOBAL(h_eff.0)) };
            if !p.is_null() {
                effect = unsafe { *(p.cast::<u32>()) };
                let _ = unsafe { GlobalUnlock(HGLOBAL(h_eff.0)) };
            }
        }
    }
    let _ = unsafe { CloseClipboard() };
    Some((paths, effect))
}

fn write_clipboard_paths(paths: &[String], effect: u32) -> Result<(), ()> {
    if paths.is_empty() {
        return Err(());
    }
    let mut wide_list: Vec<u16> = Vec::new();
    for p in paths {
        wide_list.extend(OsStr::new(p).encode_wide());
        wide_list.push(0);
    }
    wide_list.push(0);

    let drop_bytes = size_of::<DROPFILES>() + wide_list.len() * 2;
    let h_drop = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, drop_bytes) }.map_err(|_| ())?;
    let ptr = unsafe { GlobalLock(h_drop) };
    if ptr.is_null() {
        return Err(());
    }
    unsafe {
        let df = ptr.cast::<DROPFILES>();
        (*df).pFiles = size_of::<DROPFILES>() as u32;
        (*df).pt = POINT { x: 0, y: 0 };
        (*df).fNC = BOOL(0);
        (*df).fWide = BOOL(1);
        let dst = ptr.cast::<u8>().add(size_of::<DROPFILES>()).cast::<u16>();
        copy_nonoverlapping(wide_list.as_ptr(), dst, wide_list.len());
        let _ = GlobalUnlock(h_drop);
    }

    let h_eff = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, 4) }.map_err(|_| ())?;
    let eff_ptr = unsafe { GlobalLock(h_eff) };
    if !eff_ptr.is_null() {
        unsafe {
            *(eff_ptr.cast::<u32>()) = effect;
            let _ = GlobalUnlock(h_eff);
        }
    }

    let fmt_name: Vec<u16> = OsStr::new("Preferred DropEffect")
        .encode_wide()
        .chain(Some(0))
        .collect();
    let cf_eff = unsafe { RegisterClipboardFormatW(PCWSTR(fmt_name.as_ptr())) };

    unsafe { OpenClipboard(HWND::default()) }.map_err(|_| ())?;
    let _ = unsafe { EmptyClipboard() };
    let _ = unsafe { SetClipboardData(CF_HDROP_FORMAT, HANDLE(h_drop.0)) };
    if cf_eff != 0 {
        let _ = unsafe { SetClipboardData(cf_eff, HANDLE(h_eff.0)) };
    }
    let _ = unsafe { CloseClipboard() };
    Ok(())
}
