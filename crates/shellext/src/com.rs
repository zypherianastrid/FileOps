//! COM ClassFactory, CLSID definitions, and HKLM/HKCU registry registration.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicUsize, Ordering};

use windows::core::{implement, IUnknown, Interface, GUID, HRESULT, PCWSTR};
use windows::Win32::Foundation::{BOOL, CLASS_E_NOAGGREGATION, E_NOINTERFACE, HMODULE, S_OK};
use windows::Win32::System::Com::{IClassFactory, IClassFactory_Impl};
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW, HKEY, HKEY_CLASSES_ROOT,
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_SET_VALUE, KEY_WRITE, REG_OPTION_NON_VOLATILE,
    REG_SZ,
};

use crate::context_menu::FileOpsContextMenu;
use crate::explorer_cmd::FileOpsExplorerCommand;

/// CLSID for Windows 11 `IExplorerCommand` (`{B4E8A710-4D2B-4E91-9A6A-7F8D0C310001}`).
pub const CLSID_FILEOPS_EXPLORER_COMMAND: GUID =
    GUID::from_u128(0xB4E8_A710_4D2B_4E91_9A6A_7F8D_0C31_0001);

/// CLSID for Windows 10 / classic `IContextMenu` (`{B4E8A710-4D2B-4E91-9A6A-7F8D_0C310002}`).
pub const CLSID_FILEOPS_CONTEXT_MENU: GUID =
    GUID::from_u128(0xB4E8_A710_4D2B_4E91_9A6A_7F8D_0C31_0002);

/// String form of `CLSID_FILEOPS_EXPLORER_COMMAND`.
pub const CLSID_EXPLORER_CMD_STR: &str = "{B4E8A710-4D2B-4E91-9A6A-7F8D0C310001}";
/// String form of `CLSID_FILEOPS_CONTEXT_MENU`.
pub const CLSID_CONTEXT_MENU_STR: &str = "{B4E8A710-4D2B-4E91-9A6A-7F8D0C310002}";

/// Global active COM object counter for `DllCanUnloadNow`.
pub static DLL_REF_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Global module handle captured in `DllMain`.
pub static mut DLL_HMODULE: HMODULE = HMODULE(std::ptr::null_mut());

/// Target COM class produced by `FileOpsClassFactory`.
#[derive(Clone, Copy)]
pub enum FactoryTarget {
    /// Windows 11 `IExplorerCommand`.
    ExplorerCommand,
    /// Windows 10 / classic `IContextMenu`.
    ContextMenu,
}

/// COM `IClassFactory` creating FileOps shell extension instances.
#[allow(missing_docs)]
#[implement(IClassFactory)]
pub struct FileOpsClassFactory {
    target: FactoryTarget,
}

impl FileOpsClassFactory {
    /// Creates a new factory for the given shell extension class.
    pub fn new(target: FactoryTarget) -> Self {
        DLL_REF_COUNT.fetch_add(1, Ordering::Relaxed);
        Self { target }
    }
}

impl Drop for FileOpsClassFactory {
    fn drop(&mut self) {
        DLL_REF_COUNT.fetch_sub(1, Ordering::Relaxed);
    }
}

impl IClassFactory_Impl for FileOpsClassFactory_Impl {
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    fn CreateInstance(
        &self,
        punkouter: Option<&IUnknown>,
        riid: *const GUID,
        ppvobject: *mut *mut core::ffi::c_void,
    ) -> windows::core::Result<()> {
        if ppvobject.is_null() {
            return Err(windows::core::Error::from(windows::Win32::Foundation::E_POINTER));
        }
        // SAFETY: `ppvobject` was verified non-null.
        unsafe { *ppvobject = std::ptr::null_mut() };

        if punkouter.is_some() {
            return Err(windows::core::Error::from(CLASS_E_NOAGGREGATION));
        }

        let unk: IUnknown = match self.target {
            FactoryTarget::ExplorerCommand => FileOpsExplorerCommand::root().into(),
            FactoryTarget::ContextMenu => FileOpsContextMenu::new().into(),
        };

        // SAFETY: `riid` and `ppvobject` are valid COM out-params.
        let hr: HRESULT = unsafe { unk.query(riid, ppvobject) };
        if hr.is_ok() {
            Ok(())
        } else {
            Err(windows::core::Error::from(E_NOINTERFACE))
        }
    }

    fn LockServer(&self, flock: BOOL) -> windows::core::Result<()> {
        if flock.as_bool() {
            DLL_REF_COUNT.fetch_add(1, Ordering::Relaxed);
        } else {
            DLL_REF_COUNT.fetch_sub(1, Ordering::Relaxed);
        }
        Ok(())
    }
}

/// Registers both COM CLSIDs and `ContextMenuHandlers` in HKLM (falling back to HKCU if not elevated).
pub fn register_com_server(dll_path_override: Option<&str>) -> Result<(), String> {
    let dll_path = match dll_path_override {
        Some(p) => p.to_owned(),
        None => current_dll_path()?,
    };

    // Try HKLM first (per-machine install); fall back to HKCU if running non-elevated.
    let (root_key, prefix) = if can_write_hklm() {
        (HKEY_LOCAL_MACHINE, r"Software\Classes")
    } else {
        (HKEY_CURRENT_USER, r"Software\Classes")
    };

    for (clsid, desc) in [
        (CLSID_EXPLORER_CMD_STR, "FileOps ExplorerCommand"),
        (CLSID_CONTEXT_MENU_STR, "FileOps ContextMenu"),
    ] {
        let base = format!(r"{prefix}\CLSID\{clsid}");
        set_reg_sz(root_key, &base, None, desc)?;
        let inproc = format!(r"{base}\InprocServer32");
        set_reg_sz(root_key, &inproc, None, &dll_path)?;
        set_reg_sz(root_key, &inproc, Some("ThreadingModel"), "Apartment")?;
    }

    // Classic ContextMenuHandlers for Win10 and Win11 "Show more options".
    for target in [
        r"*\shellex\ContextMenuHandlers\FileOps",
        r"Directory\shellex\ContextMenuHandlers\FileOps",
        r"Directory\Background\shellex\ContextMenuHandlers\FileOps",
        r"Folder\shellex\ContextMenuHandlers\FileOps",
        r"Drive\shellex\ContextMenuHandlers\FileOps",
    ] {
        let key_path = format!(r"{prefix}\{target}");
        set_reg_sz(root_key, &key_path, None, CLSID_CONTEXT_MENU_STR)?;
    }

    if root_key == HKEY_LOCAL_MACHINE {
        let _ = set_reg_sz(
            HKEY_LOCAL_MACHINE,
            r"Software\Microsoft\Windows\CurrentVersion\Shell Extensions\Approved",
            Some(CLSID_CONTEXT_MENU_STR),
            "FileOps ContextMenu",
        );
        let _ = set_reg_sz(
            HKEY_LOCAL_MACHINE,
            r"Software\Microsoft\Windows\CurrentVersion\Shell Extensions\Approved",
            Some(CLSID_EXPLORER_CMD_STR),
            "FileOps ExplorerCommand",
        );
    }

    Ok(())
}

/// Unregisters all FileOps COM CLSIDs and `ContextMenuHandlers` from HKLM and HKCU.
pub fn unregister_com_server() -> Result<(), String> {
    for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        for clsid in [CLSID_EXPLORER_CMD_STR, CLSID_CONTEXT_MENU_STR] {
            delete_reg_tree(root, &format!(r"Software\Classes\CLSID\{clsid}"));
        }
        for target in [
            r"*\shellex\ContextMenuHandlers\FileOps",
            r"Directory\shellex\ContextMenuHandlers\FileOps",
            r"Directory\Background\shellex\ContextMenuHandlers\FileOps",
            r"Folder\shellex\ContextMenuHandlers\FileOps",
            r"Drive\shellex\ContextMenuHandlers\FileOps",
        ] {
            delete_reg_tree(root, &format!(r"Software\Classes\{target}"));
        }
    }
    let _ = HKEY_CLASSES_ROOT;
    Ok(())
}

pub(crate) fn current_dll_path() -> Result<String, String> {
    let mut buf = vec![0u16; 32_768];
    // SAFETY: `DLL_HMODULE` is set in `DllMain`.
    let len = unsafe { GetModuleFileNameW(DLL_HMODULE, &mut buf) };
    if len == 0 {
        return Err("GetModuleFileNameW failed".to_owned());
    }
    Ok(String::from_utf16_lossy(&buf[..len as usize]))
}

pub(crate) fn resolve_icon_file_path() -> Option<std::path::PathBuf> {
    let dll = current_dll_path().ok()?;
    let dir = std::path::Path::new(&dll).parent()?;
    let ico = dir.join("icon.ico");
    if ico.is_file() {
        Some(ico)
    } else {
        None
    }
}

pub(crate) fn resolve_icon_resource_spec() -> Option<String> {
    if let Some(ico) = resolve_icon_file_path() {
        return Some(format!("{},0", ico.display()));
    }
    let dll = current_dll_path().ok()?;
    let dir = std::path::Path::new(&dll).parent()?;
    let ui_exe = dir.join("fileops-ui.exe");
    if ui_exe.is_file() {
        Some(format!("{},0", ui_exe.display()))
    } else {
        None
    }
}

fn can_write_hklm() -> bool {
    let subkey = to_wide_nul(r"Software\Classes\CLSID");
    let mut hkey = HKEY::default();
    // SAFETY: Probing write access to HKLM\Software\Classes\CLSID.
    let res = unsafe {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(subkey.as_ptr()),
            0,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
    };
    if res.is_ok() {
        let _ = unsafe { RegCloseKey(hkey) };
        true
    } else {
        false
    }
}

fn set_reg_sz(root: HKEY, subkey: &str, name: Option<&str>, value: &str) -> Result<(), String> {
    let sub_w = to_wide_nul(subkey);
    let mut hkey = HKEY::default();
    // SAFETY: `sub_w` is NUL-terminated UTF-16.
    let status = unsafe {
        RegCreateKeyExW(
            root,
            PCWSTR(sub_w.as_ptr()),
            0,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        )
    };
    if status.is_err() {
        return Err(format!("RegCreateKeyExW({subkey}) failed: {status:?}"));
    }

    let val_w = to_wide_nul(value);
    let bytes =
        unsafe { std::slice::from_raw_parts(val_w.as_ptr().cast::<u8>(), val_w.len() * 2) };
    let name_w = name.map(to_wide_nul);
    let name_ptr = name_w
        .as_ref()
        .map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr()));

    // SAFETY: `hkey` is open with `KEY_SET_VALUE` and `bytes` is UTF-16LE NUL-terminated.
    let set_res = unsafe { RegSetValueExW(hkey, name_ptr, 0, REG_SZ, Some(bytes)) };
    let _ = unsafe { RegCloseKey(hkey) };

    if set_res.is_err() {
        return Err(format!("RegSetValueExW({subkey}) failed: {set_res:?}"));
    }
    Ok(())
}

fn delete_reg_tree(root: HKEY, subkey: &str) {
    let sub_w = to_wide_nul(subkey);
    // SAFETY: `sub_w` is NUL-terminated UTF-16.
    let _ = unsafe { RegDeleteTreeW(root, PCWSTR(sub_w.as_ptr())) };
}

fn to_wide_nul(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

/// Helper returning `S_OK` when `DLL_REF_COUNT == 0`.
pub fn can_unload_now() -> HRESULT {
    if DLL_REF_COUNT.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        windows::Win32::Foundation::S_FALSE
    }
}
