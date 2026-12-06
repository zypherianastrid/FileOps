//! Win32 system tray icon and pre-warmed UI process launcher.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::process::Command;
use std::sync::Arc;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetMessageW, LoadImageW, PostQuitMessage, RegisterClassW,
    SetForegroundWindow, TrackPopupMenu, TranslateMessage, CW_USEDEFAULT, HICON, IMAGE_ICON,
    LR_DEFAULTSIZE, LR_LOADFROMFILE, MF_SEPARATOR, MF_STRING, MSG, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
    WINDOW_EX_STYLE, WM_COMMAND, WM_DESTROY, WM_RBUTTONUP, WM_USER, WNDCLASSW,
    WS_OVERLAPPEDWINDOW,
};

use crate::queue::ServiceState;

const WM_TRAY_ICON: u32 = WM_USER + 100;
const CMD_OPEN_UI: usize = 1001;
const CMD_TOGGLE_PAUSE: usize = 1002;
const CMD_EXIT: usize = 1003;

/// Launches `fileops-ui.exe` (located next to `fileops-service.exe`) if present.
pub fn launch_ui_process(args: &[&str]) {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let ui_exe = dir.join("fileops-ui.exe");
            if ui_exe.exists() {
                let _ = Command::new(ui_exe).args(args).spawn();
            }
        }
    }
}

/// Runs the Win32 tray message loop until the user selects Exit or `shutdown_tx` fires.
pub fn run_tray_loop(
    state: Arc<ServiceState>,
    shutdown_tx: tokio::sync::watch::Sender<bool>,
) {
    let class_name = to_wide_nul("FileOpsServiceTrayClass");
    // SAFETY: `GetModuleHandleW(None)` returns current executable HINSTANCE.
    let hinstance = unsafe { GetModuleHandleW(None) }.unwrap_or_default();

    let wc = WNDCLASSW {
        lpfnWndProc: Some(tray_wnd_proc),
        hInstance: hinstance.into(),
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };
    // SAFETY: `wc` is valid for registration.
    unsafe { RegisterClassW(&wc) };

    let state_ptr = Arc::into_raw(state);
    // SAFETY: Hidden message-only host window for tray icon callbacks.
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(class_name.as_ptr()),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            HWND::default(),
            None,
            hinstance,
            Some(state_ptr.cast()),
        )
    };

    let Ok(hwnd) = hwnd else {
        // Reclaim Arc if window creation failed.
        let _ = unsafe { Arc::from_raw(state_ptr) };
        return;
    };

    let mut hicon = HICON::default();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let ico_path = dir.join("icon.ico");
            if ico_path.exists() {
                let ico_w: Vec<u16> = ico_path.as_os_str().encode_wide().chain(Some(0)).collect();
                if let Ok(handle) = unsafe {
                    LoadImageW(
                        None,
                        PCWSTR(ico_w.as_ptr()),
                        IMAGE_ICON,
                        0,
                        0,
                        LR_LOADFROMFILE | LR_DEFAULTSIZE,
                    )
                } {
                    hicon = HICON(handle.0);
                }
            }
        }
    }

    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: if !hicon.is_invalid() {
            NIF_ICON | NIF_MESSAGE | NIF_TIP
        } else {
            NIF_MESSAGE | NIF_TIP
        },
        uCallbackMessage: WM_TRAY_ICON,
        hIcon: hicon,
        ..Default::default()
    };
    let tip = to_wide_nul("FileOps Service");
    let copy_len = tip.len().min(nid.szTip.len());
    nid.szTip[..copy_len].copy_from_slice(&tip[..copy_len]);

    // SAFETY: `nid` is initialized and `hwnd` is valid.
    let _ = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) };

    let mut msg = MSG::default();
    // SAFETY: Standard Win32 message loop.
    while unsafe { GetMessageW(&mut msg, HWND::default(), 0, 0) }.as_bool() {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
    let _ = unsafe { DestroyWindow(hwnd) };
    let _ = unsafe { Arc::from_raw(state_ptr) };
    let _ = shutdown_tx.send(true);
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TRAY_ICON => {
            if lparam.0 as u32 == WM_RBUTTONUP {
                show_tray_menu(hwnd);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd = wparam.0 & 0xFFFF;
            match cmd {
                CMD_OPEN_UI => launch_ui_process(&[]),
                CMD_TOGGLE_PAUSE => {
                    // Toggled via pipe/UI; tray triggers UI open.
                    launch_ui_process(&["--settings"]);
                }
                CMD_EXIT => {
                    // SAFETY: Terminates tray message loop cleanly.
                    unsafe { PostQuitMessage(0) };
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            // SAFETY: Terminates tray message loop.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn show_tray_menu(hwnd: HWND) {
    // SAFETY: Standard Win32 popup menu creation and tracking.
    unsafe {
        let Ok(hmenu) = CreatePopupMenu() else {
            return;
        };
        let open_txt = to_wide_nul("Buka FileOps");
        let pause_txt = to_wide_nul("Pengaturan & Integrasi");
        let exit_txt = to_wide_nul("Keluar FileOps Service");

        let _ = AppendMenuW(hmenu, MF_STRING, CMD_OPEN_UI, PCWSTR(open_txt.as_ptr()));
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_TOGGLE_PAUSE, PCWSTR(pause_txt.as_ptr()));
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_EXIT, PCWSTR(exit_txt.as_ptr()));

        let mut pt = windows::Win32::Foundation::POINT::default();
        if GetCursorPos(&mut pt).is_ok() {
            let _ = SetForegroundWindow(hwnd);
            let _ = TrackPopupMenu(
                hmenu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN,
                pt.x,
                pt.y,
                0,
                hwnd,
                None,
            );
        }
        let _ = DestroyMenu(hmenu);
    }
}

fn to_wide_nul(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}
