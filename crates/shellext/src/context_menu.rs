//! Windows 10 & classic "Show more options" `IContextMenu` + `IShellExtInit`.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::ptr::copy_nonoverlapping;
use std::sync::{atomic::Ordering, Mutex};

use fileops_ipc::{DeleteMode, OperationKind};
use windows::core::{implement, Error, HRESULT, PCSTR, PCWSTR, PSTR, PWSTR};
use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG, MAX_PATH, S_OK};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HGDIOBJ,
};
use windows::Win32::System::Com::{
    IDataObject, DVASPECT_CONTENT, FORMATETC, STGMEDIUM, TYMED_HGLOBAL,
};
use windows::Win32::System::Ole::ReleaseStgMedium;
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE,
    KEY_READ,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    DragQueryFileW, IContextMenu, IContextMenu_Impl, IShellExtInit, IShellExtInit_Impl,
    SHGetPathFromIDListW, CMINVOKECOMMANDINFO, GCS_HELPTEXTW, GCS_VERBW, HDROP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DestroyIcon, DestroyMenu, DrawIconEx, GetSystemMetrics, InsertMenuItemW,
    LoadImageW, DI_NORMAL, HICON, HMENU, IMAGE_ICON, LR_LOADFROMFILE, MENUITEMINFOW,
    MENU_ITEM_MASK, MFS_DISABLED, MFS_ENABLED, MIIM_BITMAP, MIIM_ID, MIIM_STATE, MIIM_STRING,
    MIIM_SUBMENU, SM_CXSMICON, SM_CYSMICON,
};

use crate::clipboard::{has_clipboard_files, read_clipboard_files, set_clipboard_files, DropEffect};
use crate::com::DLL_REF_COUNT;
use crate::pipe_client::{dispatch_operation, is_service_active};

const CF_HDROP_ID: u16 = 15;
const ID_COPY: u32 = 0;
const ID_CUT: u32 = 1;
const ID_PASTE: u32 = 2;
const ID_DELETE: u32 = 3;

/// Classic shell context menu handler (`IContextMenu` + `IShellExtInit`).
#[allow(missing_docs)]
#[implement(IContextMenu, IShellExtInit)]
pub struct FileOpsContextMenu {
    selected_paths: Mutex<Vec<String>>,
    background_dir: Mutex<Option<String>>,
    menu_bitmap: Mutex<Option<isize>>,
}

impl FileOpsContextMenu {
    /// Creates a new uninitialized context menu handler.
    pub fn new() -> Self {
        DLL_REF_COUNT.fetch_add(1, Ordering::Relaxed);
        Self {
            selected_paths: Mutex::new(Vec::new()),
            background_dir: Mutex::new(None),
            menu_bitmap: Mutex::new(None),
        }
    }
    /// Populates the `FileOps` submenu into `hmenu`.
    pub(crate) fn build_context_menu(
        &self,
        hmenu: HMENU,
        indexmenu: u32,
        idcmdfirst: u32,
        hbmp_raw: isize,
        include_disabled_paste_on_bg: bool,
        has_clip: bool,
    ) -> windows::core::Result<()> {
        let Ok(submenu) = (unsafe { CreatePopupMenu() }) else {
            return Err(Error::from(E_FAIL));
        };

        let has_selection = self
            .selected_paths
            .lock()
            .map(|g| !g.is_empty())
            .unwrap_or(false);
        let is_background = self
            .background_dir
            .lock()
            .map(|g| g.is_some())
            .unwrap_or(false);

        let mut added = 0u32;
        if has_selection {
            insert_menu_item(
                submenu,
                added,
                idcmdfirst + ID_COPY,
                "Salin dengan FileOps",
                hbmp_raw,
                true,
            );
            added += 1;
            insert_menu_item(
                submenu,
                added,
                idcmdfirst + ID_CUT,
                "Potong dengan FileOps",
                hbmp_raw,
                true,
            );
            added += 1;
            insert_menu_item(
                submenu,
                added,
                idcmdfirst + ID_DELETE,
                "Hapus dengan FileOps",
                hbmp_raw,
                true,
            );
            added += 1;
        }
        if has_clip {
            insert_menu_item(
                submenu,
                added,
                idcmdfirst + ID_PASTE,
                "Tempel dengan FileOps",
                hbmp_raw,
                true,
            );
            added += 1;
        } else if include_disabled_paste_on_bg && is_background && !has_selection {
            insert_menu_item(
                submenu,
                added,
                idcmdfirst + ID_PASTE,
                "Tempel dengan FileOps",
                hbmp_raw,
                false,
            );
            added += 1;
        }

        if added == 0 {
            // SAFETY: Destroying unused popup menu before returning early.
            unsafe {
                let _ = DestroyMenu(submenu);
            }
            return Ok(());
        }

        let mut root_txt = to_wide_nul("FileOps");
        let mask = if hbmp_raw != 0 {
            MIIM_STRING | MIIM_SUBMENU | MIIM_BITMAP
        } else {
            MIIM_STRING | MIIM_SUBMENU
        };
        let mii = MENUITEMINFOW {
            cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
            fMask: mask,
            hSubMenu: submenu,
            dwTypeData: PWSTR(root_txt.as_mut_ptr()),
            hbmpItem: HBITMAP(hbmp_raw as *mut _),
            ..Default::default()
        };
        let _ = MENU_ITEM_MASK(0);
        // SAFETY: Inserting popup submenu with optional ARGB icon bitmap into Explorer context menu.
        if let Err(err) = unsafe { InsertMenuItemW(hmenu, indexmenu, true, &mii) } {
            unsafe {
                let _ = DestroyMenu(submenu);
            }
            return Err(err);
        }

        // Return number of menu command IDs allocated (`MAKE_HRESULT(SEVERITY_SUCCESS, 0, 4)`).
        Err(Error::from(HRESULT(4)))
    }
}

impl Default for FileOpsContextMenu {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for FileOpsContextMenu {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.menu_bitmap.lock() {
            if let Some(raw) = guard.take() {
                if raw != 0 {
                    // SAFETY: `raw` is a valid `HBITMAP` created by `create_menu_icon_bitmap`.
                    unsafe {
                        let _ = DeleteObject(HGDIOBJ(raw as *mut _));
                    }
                }
            }
        }
        DLL_REF_COUNT.fetch_sub(1, Ordering::Relaxed);
    }
}

impl IShellExtInit_Impl for FileOpsContextMenu_Impl {
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    fn Initialize(
        &self,
        pidlfolder: *const ITEMIDLIST,
        pdtobj: Option<&IDataObject>,
        _hkeyprogid: HKEY,
    ) -> windows::core::Result<()> {
        if let Ok(mut bg) = self.background_dir.lock() {
            *bg = None;
            if !pidlfolder.is_null() {
                let mut buf = [0u16; MAX_PATH as usize];
                // SAFETY: `pidlfolder` is non-null and `buf` has `MAX_PATH` elements.
                if unsafe { SHGetPathFromIDListW(pidlfolder, &mut buf) }.as_bool() {
                    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                    *bg = Some(String::from_utf16_lossy(&buf[..len]));
                }
            }
        }

        if let Ok(mut guard) = self.selected_paths.lock() {
            guard.clear();
        }
        if let Some(data_obj) = pdtobj {
            let fmt = FORMATETC {
                cfFormat: CF_HDROP_ID,
                ptd: std::ptr::null_mut(),
                dwAspect: DVASPECT_CONTENT.0,
                lindex: -1,
                tymed: TYMED_HGLOBAL.0 as u32,
            };
            // SAFETY: Querying `CF_HDROP` medium from `IDataObject`.
            if let Ok(mut medium) = unsafe { data_obj.GetData(&fmt) } {
                let hdrop = HDROP(unsafe { medium.u.hGlobal.0 });
                let count = unsafe { DragQueryFileW(hdrop, 0xFFFF_FFFF, None) };
                let mut paths = Vec::with_capacity(count as usize);
                let mut buf = vec![0u16; 32_768];
                for i in 0..count {
                    let len = unsafe { DragQueryFileW(hdrop, i, Some(&mut buf)) };
                    if len > 0 {
                        paths.push(String::from_utf16_lossy(&buf[..len as usize]));
                    }
                }
                if let Ok(mut guard) = self.selected_paths.lock() {
                    *guard = paths;
                }
                // SAFETY: `medium` was returned by `GetData`.
                unsafe { ReleaseStgMedium(&mut medium as *mut STGMEDIUM) };
            }
        }

        Ok(())
    }
}

impl IContextMenu_Impl for FileOpsContextMenu_Impl {
    fn QueryContextMenu(
        &self,
        hmenu: HMENU,
        indexmenu: u32,
        idcmdfirst: u32,
        _idcmdlast: u32,
        uflags: u32,
    ) -> windows::core::Result<()> {
        // Skip on CMF_DEFAULTONLY (0x0001), when Sparse Package IExplorerCommand is verified
        // active (avoids duplicate "FileOps" entry in Win11 menus), or when offline/paused.
        if (uflags & 0x0001) != 0 || is_sparse_package_active() || !is_service_active() {
            return Ok(());
        }

        let hbmp_raw = self.ensure_menu_bitmap();
        let has_clip = has_clipboard_files();
        self.build_context_menu(hmenu, indexmenu, idcmdfirst, hbmp_raw, true, has_clip)
    }

    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    fn InvokeCommand(&self, pici: *const CMINVOKECOMMANDINFO) -> windows::core::Result<()> {
        if pici.is_null() {
            return Err(Error::from(E_INVALIDARG));
        }
        // SAFETY: `pici` was checked non-null.
        let info = unsafe { &*pici };
        let raw_verb = info.lpVerb.0 as usize;
        let cmd_id = if raw_verb <= 0xFFFF {
            raw_verb as u32
        } else {
            // Canonical verb string supplied by Explorer (HIWORD != 0).
            let verb = unsafe { std::ffi::CStr::from_ptr(info.lpVerb.0.cast()) }
                .to_string_lossy()
                .to_ascii_lowercase();
            match verb.as_str() {
                "fileops_copy" => ID_COPY,
                "fileops_cut" => ID_CUT,
                "fileops_paste" => ID_PASTE,
                "fileops_delete" => ID_DELETE,
                _ => return Err(Error::from(E_INVALIDARG)),
            }
        };

        let paths = self
            .selected_paths
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let bg_dir = self
            .background_dir
            .lock()
            .ok()
            .and_then(|g| g.clone());

        match cmd_id {
            ID_COPY => {
                let _ = set_clipboard_files(&paths, DropEffect::Copy);
            }
            ID_CUT => {
                let _ = set_clipboard_files(&paths, DropEffect::Move);
            }
            ID_PASTE => {
                let target_dir = bg_dir.or_else(|| {
                    paths.first().and_then(|p| {
                        let path = std::path::Path::new(p);
                        if path.is_dir() {
                            Some(p.clone())
                        } else {
                            path.parent().map(|par| par.to_string_lossy().into_owned())
                        }
                    })
                });
                if let (Some(dest), Ok((clip_paths, effect))) = (target_dir, read_clipboard_files()) {
                    if !clip_paths.is_empty() {
                        let kind = match effect {
                            DropEffect::Copy => OperationKind::Copy,
                            DropEffect::Move => OperationKind::Move,
                        };
                        let _ = dispatch_operation(kind, clip_paths, Some(dest), None);
                    }
                }
            }
            ID_DELETE => {
                if !paths.is_empty() {
                    let _ = dispatch_operation(
                        OperationKind::Delete,
                        paths,
                        None,
                        Some(DeleteMode::RecycleBin),
                    );
                }
            }
            _ => return Err(Error::from(E_INVALIDARG)),
        }
        Ok(())
    }

    fn GetCommandString(
        &self,
        idcmd: usize,
        utype: u32,
        _preserved: *const u32,
        pszname: PSTR,
        cchmax: u32,
    ) -> windows::core::Result<()> {
        if pszname.is_null() || cchmax == 0 {
            return Err(Error::from(E_INVALIDARG));
        }
        let text = match idcmd as u32 {
            ID_COPY => "fileops_copy",
            ID_CUT => "fileops_cut",
            ID_PASTE => "fileops_paste",
            ID_DELETE => "fileops_delete",
            _ => return Err(Error::from(E_INVALIDARG)),
        };

        if utype == GCS_VERBW || utype == GCS_HELPTEXTW {
            let wide: Vec<u16> = OsStr::new(text).encode_wide().chain(Some(0)).collect();
            let copy_units = wide.len().min(cchmax as usize);
            // SAFETY: `pszname` has space for `cchmax` UTF-16 units when `GCS_*W` is requested.
            unsafe {
                copy_nonoverlapping(wide.as_ptr(), pszname.0.cast::<u16>(), copy_units);
            }
        } else {
            let bytes = text.as_bytes();
            let copy_len = bytes.len().min((cchmax as usize).saturating_sub(1));
            // SAFETY: `pszname` has space for `cchmax` bytes.
            unsafe {
                copy_nonoverlapping(bytes.as_ptr(), pszname.0, copy_len);
                *pszname.0.add(copy_len) = 0;
            }
        }
        let _ = PCSTR::null();
        let _ = S_OK;
        Ok(())
    }
}

fn insert_menu_item(
    hmenu: HMENU,
    pos: u32,
    id: u32,
    label: &str,
    hbmp_raw: isize,
    enabled: bool,
) {
    let mut wide = to_wide_nul(label);
    let mask = if hbmp_raw != 0 {
        MIIM_STRING | MIIM_ID | MIIM_STATE | MIIM_BITMAP
    } else {
        MIIM_STRING | MIIM_ID | MIIM_STATE
    };
    let mii = MENUITEMINFOW {
        cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
        fMask: mask,
        fState: if enabled { MFS_ENABLED } else { MFS_DISABLED },
        wID: id,
        dwTypeData: PWSTR(wide.as_mut_ptr()),
        hbmpItem: HBITMAP(hbmp_raw as *mut _),
        ..Default::default()
    };
    // SAFETY: `hmenu` is valid and `wide` is NUL-terminated UTF-16.
    let _ = unsafe { InsertMenuItemW(hmenu, pos, true, &mii) };
}

pub(crate) fn should_suppress_classic_menu(sparse_package_ready: bool) -> bool {
    sparse_package_ready
}

fn has_packaged_com_registration() -> bool {
    let class_index = to_wide_nul(
        r"Software\Classes\PackagedCom\ClassIndex\{B4E8A710-4D2B-4E91-9A6A-7F8D0C310001}",
    );
    let mut has_class_index = false;
    for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        let mut hkey = HKEY::default();
        if unsafe { RegOpenKeyExW(root, PCWSTR(class_index.as_ptr()), 0, KEY_READ, &mut hkey) }
            .is_ok()
        {
            let _ = unsafe { RegCloseKey(hkey) };
            has_class_index = true;
            break;
        }
    }
    if !has_class_index {
        return false;
    }

    let pkg_subkey = to_wide_nul(r"Software\Classes\PackagedCom\Package");
    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let mut hkey = HKEY::default();
        if unsafe { RegOpenKeyExW(root, PCWSTR(pkg_subkey.as_ptr()), 0, KEY_READ, &mut hkey) }
            .is_err()
        {
            continue;
        }
        let mut idx = 0u32;
        let mut buf = [0u16; 256];
        let mut found = false;
        loop {
            let mut len = buf.len() as u32;
            let res = unsafe {
                RegEnumKeyExW(
                    hkey,
                    idx,
                    PWSTR(buf.as_mut_ptr()),
                    &mut len,
                    None,
                    PWSTR::null(),
                    None,
                    None,
                )
            };
            if res.is_err() {
                break;
            }
            let name = String::from_utf16_lossy(&buf[..len as usize]);
            if name.starts_with("FileOps.ShellExtension_") {
                found = true;
                break;
            }
            idx += 1;
        }
        let _ = unsafe { RegCloseKey(hkey) };
        if found {
            return true;
        }
    }
    false
}

fn is_sparse_package_active() -> bool {
    let pkg_ready = has_packaged_com_registration()
        && crate::com::current_dll_path()
            .map(|p| std::path::Path::new(&p).is_file())
            .unwrap_or(false);
    should_suppress_classic_menu(pkg_ready)
}

fn to_wide_nul(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

impl FileOpsContextMenu_Impl {
    fn ensure_menu_bitmap(&self) -> isize {
        if let Ok(mut guard) = self.menu_bitmap.lock() {
            if let Some(existing) = *guard {
                return existing;
            }
            let created = create_menu_icon_bitmap().unwrap_or(0);
            if created != 0 {
                *guard = Some(created);
            }
            created
        } else {
            0
        }
    }
}

fn create_menu_icon_bitmap() -> Option<isize> {
    let ico_path = crate::com::resolve_icon_file_path()?;
    let ico_wide = to_wide_nul(&ico_path.to_string_lossy());
    // SAFETY: `GetSystemMetrics` is safe for standard small icon metrics.
    let cx = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16);
    let cy = unsafe { GetSystemMetrics(SM_CYSMICON) }.max(16);

    // SAFETY: `ico_wide` is NUL-terminated UTF-16 path to `icon.ico`.
    let handle = unsafe {
        LoadImageW(
            None,
            PCWSTR(ico_wide.as_ptr()),
            IMAGE_ICON,
            cx,
            cy,
            LR_LOADFROMFILE,
        )
    }
    .ok()?;
    let hicon = HICON(handle.0);

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: cx,
            biHeight: -cy,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    // SAFETY: Creating a 32-bit top-down ARGB DIBSection for Explorer menu bitmap.
    let hbmp = unsafe { CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) }.ok()?;
    if hbmp.is_invalid() {
        unsafe {
            let _ = DestroyIcon(hicon);
        }
        return None;
    }

    // SAFETY: Drawing `hicon` into compatible memory DC backed by `hbmp`.
    unsafe {
        let hdc = CreateCompatibleDC(None);
        if !hdc.is_invalid() {
            let old = SelectObject(hdc, HGDIOBJ(hbmp.0));
            let _ = DrawIconEx(hdc, 0, 0, hicon, cx, cy, 0, None, DI_NORMAL);
            SelectObject(hdc, old);
            let _ = DeleteDC(hdc);
        }
        let _ = DestroyIcon(hicon);
    }

    Some(hbmp.0 as isize)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{
        DestroyMenu, GetMenuItemCount, GetMenuItemInfoW, GetMenuState, MFS_DISABLED, MF_BYPOSITION,
    };

    #[test]
    fn classic_menu_suppressed_only_when_sparse_package_verified_ready() {
        assert!(should_suppress_classic_menu(true));
        assert!(!should_suppress_classic_menu(false));
    }

    #[test]
    fn builds_fileops_submenu_for_selection_and_background() {
        let menu = FileOpsContextMenu::new();
        if let Ok(mut g) = menu.selected_paths.lock() {
            g.push(r"C:\test\file.txt".to_owned());
        }
        let hmenu = unsafe { CreatePopupMenu() }.expect("CreatePopupMenu");
        let hr = menu.build_context_menu(hmenu, 0, 1, 0, true, false);
        assert!(hr.is_err());
        assert_eq!(hr.unwrap_err().code(), HRESULT(4));
        assert_eq!(unsafe { GetMenuItemCount(hmenu) }, 1);

        let mut mii = MENUITEMINFOW {
            cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_SUBMENU,
            ..Default::default()
        };
        assert!(unsafe { GetMenuItemInfoW(hmenu, 0, true, &mut mii) }.is_ok());
        assert!(!mii.hSubMenu.is_invalid());
        assert_eq!(unsafe { GetMenuItemCount(mii.hSubMenu) }, 3);
        unsafe {
            let _ = DestroyMenu(hmenu);
        }

        // Background right-click with empty clipboard should show disabled Paste item instead of disappearing.
        let bg_menu = FileOpsContextMenu::new();
        if let Ok(mut bg) = bg_menu.background_dir.lock() {
            *bg = Some(r"C:\test".to_owned());
        }
        let hmenu_bg = unsafe { CreatePopupMenu() }.expect("CreatePopupMenu");
        let hr_bg = bg_menu.build_context_menu(hmenu_bg, 0, 1, 0, true, false);
        assert!(hr_bg.is_err());
        assert_eq!(hr_bg.unwrap_err().code(), HRESULT(4));
        assert_eq!(unsafe { GetMenuItemCount(hmenu_bg) }, 1);

        let mut mii_bg = MENUITEMINFOW {
            cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_SUBMENU,
            ..Default::default()
        };
        assert!(unsafe { GetMenuItemInfoW(hmenu_bg, 0, true, &mut mii_bg) }.is_ok());
        assert_eq!(unsafe { GetMenuItemCount(mii_bg.hSubMenu) }, 1);
        let state = unsafe { GetMenuState(mii_bg.hSubMenu, 0, MF_BYPOSITION) };
        assert_ne!(state & MFS_DISABLED.0, 0);
        unsafe {
            let _ = DestroyMenu(hmenu_bg);
        }
    }
}
