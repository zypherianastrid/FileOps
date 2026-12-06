//! Explorer-compatible clipboard (`CF_HDROP` + `Preferred DropEffect`) read/write.

use std::ffi::OsStr;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::ptr::copy_nonoverlapping;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{BOOL, HANDLE, HGLOBAL, HWND, POINT};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT,
};
use windows::Win32::UI::Shell::{DragQueryFileW, DROPFILES, HDROP};

const CF_HDROP_FORMAT: u32 = 15;

/// Clipboard drop effect mode matching Windows Explorer `Preferred DropEffect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropEffect {
    /// Copy (`DROPEFFECT_COPY = 1`).
    Copy,
    /// Cut / Move (`DROPEFFECT_MOVE = 2`).
    Move,
}

impl DropEffect {
    fn to_u32(self) -> u32 {
        match self {
            Self::Copy => 1,
            Self::Move => 2,
        }
    }
}

struct ClipboardGuard;

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        // SAFETY: Matches a successful `OpenClipboard` call.
        let _ = unsafe { CloseClipboard() };
    }
}

/// Writes `paths` to the Windows clipboard as `CF_HDROP` + `Preferred DropEffect`.
pub fn set_clipboard_files(paths: &[String], effect: DropEffect) -> Result<(), String> {
    if paths.is_empty() {
        return Err("No paths to place on clipboard".to_owned());
    }

    let mut wide_list: Vec<u16> = Vec::new();
    for p in paths {
        wide_list.extend(OsStr::new(p).encode_wide());
        wide_list.push(0);
    }
    wide_list.push(0); // Double NUL terminator.

    let drop_bytes = size_of::<DROPFILES>() + wide_list.len() * 2;
    // SAFETY: Allocating movable global memory for `CF_HDROP`.
    let h_drop = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, drop_bytes) }
        .map_err(|e| format!("GlobalAlloc(CF_HDROP) failed: {e}"))?;

    // SAFETY: Locking newly allocated memory to write `DROPFILES` header and UTF-16 path list.
    let ptr = unsafe { GlobalLock(h_drop) };
    if ptr.is_null() {
        return Err("GlobalLock(CF_HDROP) returned null".to_owned());
    }
    unsafe {
        let df = ptr.cast::<DROPFILES>();
        (*df).pFiles = size_of::<DROPFILES>() as u32;
        (*df).pt = POINT { x: 0, y: 0 };
        (*df).fNC = BOOL(0);
        (*df).fWide = BOOL(1);
        let dst_chars = ptr.cast::<u8>().add(size_of::<DROPFILES>()).cast::<u16>();
        copy_nonoverlapping(wide_list.as_ptr(), dst_chars, wide_list.len());
        let _ = GlobalUnlock(h_drop);
    }

    // Allocate 4-byte `Preferred DropEffect`.
    let h_eff = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, 4) }
        .map_err(|e| format!("GlobalAlloc(DropEffect) failed: {e}"))?;
    let eff_ptr = unsafe { GlobalLock(h_eff) };
    if eff_ptr.is_null() {
        return Err("GlobalLock(DropEffect) returned null".to_owned());
    }
    unsafe {
        *(eff_ptr.cast::<u32>()) = effect.to_u32();
        let _ = GlobalUnlock(h_eff);
    }

    let fmt_name = to_wide_nul("Preferred DropEffect");
    // SAFETY: `fmt_name` is NUL-terminated UTF-16.
    let cf_drop_effect = unsafe { RegisterClipboardFormatW(PCWSTR(fmt_name.as_ptr())) };

    // SAFETY: Opening clipboard, emptying, and transferring ownership of HGLOBAL handles.
    unsafe { OpenClipboard(HWND::default()) }.map_err(|e| format!("OpenClipboard failed: {e}"))?;
    let _guard = ClipboardGuard;
    unsafe { EmptyClipboard() }.map_err(|e| format!("EmptyClipboard failed: {e}"))?;
    unsafe { SetClipboardData(CF_HDROP_FORMAT, HANDLE(h_drop.0)) }
        .map_err(|e| format!("SetClipboardData(CF_HDROP) failed: {e}"))?;
    if cf_drop_effect != 0 {
        let _ = unsafe { SetClipboardData(cf_drop_effect, HANDLE(h_eff.0)) };
    }

    Ok(())
}

/// Returns `true` if the Windows clipboard currently contains `CF_HDROP` file paths.
pub fn has_clipboard_files() -> bool {
    // SAFETY: Querying standard `CF_HDROP` availability.
    unsafe { IsClipboardFormatAvailable(CF_HDROP_FORMAT) }.is_ok()
}

/// Reads `CF_HDROP` file paths and `Preferred DropEffect` from the Windows clipboard.
pub fn read_clipboard_files() -> Result<(Vec<String>, DropEffect), String> {
    if !has_clipboard_files() {
        return Ok((Vec::new(), DropEffect::Copy));
    }

    // SAFETY: Opening clipboard for reading.
    unsafe { OpenClipboard(HWND::default()) }.map_err(|e| format!("OpenClipboard failed: {e}"))?;
    let _guard = ClipboardGuard;

    let h_data = unsafe { GetClipboardData(CF_HDROP_FORMAT) }
        .map_err(|e| format!("GetClipboardData(CF_HDROP) failed: {e}"))?;
    let hdrop = HDROP(h_data.0);

    // SAFETY: `0xFFFF_FFFF` queries file count in `HDROP`.
    let count = unsafe { DragQueryFileW(hdrop, 0xFFFF_FFFF, None) };
    let mut paths = Vec::with_capacity(count as usize);
    let mut buf = vec![0u16; 32_768];

    for i in 0..count {
        // SAFETY: `buf` is large enough for extended Windows paths.
        let len = unsafe { DragQueryFileW(hdrop, i, Some(&mut buf)) };
        if len > 0 {
            paths.push(String::from_utf16_lossy(&buf[..len as usize]));
        }
    }

    let mut effect = DropEffect::Copy;
    let fmt_name = to_wide_nul("Preferred DropEffect");
    let cf_drop_effect = unsafe { RegisterClipboardFormatW(PCWSTR(fmt_name.as_ptr())) };
    if cf_drop_effect != 0 {
        if let Ok(h_eff) = unsafe { GetClipboardData(cf_drop_effect) } {
            let g = HGLOBAL(h_eff.0);
            let p = unsafe { GlobalLock(g) };
            if !p.is_null() {
                let val = unsafe { *(p.cast::<u32>()) };
                if (val & 2) != 0 {
                    effect = DropEffect::Move;
                }
                let _ = unsafe { GlobalUnlock(g) };
            }
        }
    }

    Ok((paths, effect))
}

fn to_wide_nul(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}
