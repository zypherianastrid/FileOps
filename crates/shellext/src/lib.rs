//! FileOps Windows Explorer COM Shell Extension DLL.
//!
//! Exports `DllGetClassObject`, `DllCanUnloadNow`, `DllRegisterServer`, and
//! `DllUnregisterServer` for both Windows 11 `IExplorerCommand` and Windows 10 /
//! classic `IContextMenu` + `IShellExtInit`.

pub mod clipboard;
#[allow(missing_docs)]
pub mod com;
#[allow(missing_docs)]
pub mod context_menu;
#[allow(missing_docs)]
pub mod explorer_cmd;
pub mod pipe_client;

use core::ffi::c_void;

use windows::core::{Interface, GUID, HRESULT};
use windows::Win32::Foundation::{
    BOOL, CLASS_E_CLASSNOTAVAILABLE, E_POINTER, HMODULE, S_OK,
};
use windows::Win32::System::Com::IClassFactory;
use windows::Win32::System::SystemServices::DLL_PROCESS_ATTACH;

use crate::com::{
    can_unload_now, register_com_server, unregister_com_server, FactoryTarget,
    FileOpsClassFactory, CLSID_FILEOPS_CONTEXT_MENU, CLSID_FILEOPS_EXPLORER_COMMAND, DLL_HMODULE,
};

/// Returns the shell extension crate version.
pub fn shellext_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Standard Win32 DLL entrypoint capturing `HMODULE` for `DllRegisterServer`.
///
/// # Safety
/// Called by the Windows loader with valid `HMODULE` and reason flags.
#[no_mangle]
pub unsafe extern "system" fn DllMain(
    hinst_dll: HMODULE,
    fdw_reason: u32,
    _lpv_reserved: *mut c_void,
) -> BOOL {
    if fdw_reason == DLL_PROCESS_ATTACH {
        // SAFETY: Written once on process attach before COM factory calls.
        unsafe { DLL_HMODULE = hinst_dll };
    }
    BOOL(1)
}

/// Standard COM in-proc class object factory export.
///
/// # Safety
/// `rclsid`, `riid`, and `ppv` must be valid COM pointers supplied by the COM runtime.
#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(
    rclsid: *const GUID,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    // SAFETY: `ppv` was verified non-null.
    unsafe { *ppv = std::ptr::null_mut() };
    if rclsid.is_null() || riid.is_null() {
        return E_POINTER;
    }

    // SAFETY: `rclsid` was verified non-null.
    let clsid = unsafe { *rclsid };
    let target = if clsid == CLSID_FILEOPS_EXPLORER_COMMAND {
        FactoryTarget::ExplorerCommand
    } else if clsid == CLSID_FILEOPS_CONTEXT_MENU {
        FactoryTarget::ContextMenu
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };

    let factory: IClassFactory = FileOpsClassFactory::new(target).into();
    // SAFETY: `riid` and `ppv` are valid COM out-parameters.
    unsafe { factory.query(riid, ppv) }
}

/// Standard COM unload query export.
#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    can_unload_now()
}

/// Standard `regsvr32` / installer COM registration export.
#[no_mangle]
pub extern "system" fn DllRegisterServer() -> HRESULT {
    match register_com_server(None) {
        Ok(()) => S_OK,
        Err(_) => windows::Win32::Foundation::E_FAIL,
    }
}

/// Standard `regsvr32 /u` / uninstaller COM unregistration export.
#[no_mangle]
pub extern "system" fn DllUnregisterServer() -> HRESULT {
    match unregister_com_server() {
        Ok(()) => S_OK,
        Err(_) => windows::Win32::Foundation::E_FAIL,
    }
}

#[cfg(test)]
mod tests {
    use core::ffi::c_void;

    use windows::core::{IUnknown, Interface, GUID};
    use windows::Win32::Foundation::{CLASS_E_CLASSNOTAVAILABLE, S_OK};
    use windows::Win32::System::Com::IClassFactory;

    use super::*;

    #[test]
    fn class_factory_creates_explorer_command_and_context_menu() {
        let mut raw_ec: *mut c_void = std::ptr::null_mut();
        // SAFETY: Passing valid stack pointers for CLSID, IID, and out-ptr.
        let hr_ec = unsafe {
            DllGetClassObject(
                &CLSID_FILEOPS_EXPLORER_COMMAND,
                &IClassFactory::IID,
                &mut raw_ec,
            )
        };
        assert_eq!(hr_ec, S_OK);
        assert!(!raw_ec.is_null());
        let factory_ec = unsafe { IClassFactory::from_raw(raw_ec) };
        let inst_ec: windows::core::Result<IUnknown> = unsafe { factory_ec.CreateInstance(None) };
        assert!(inst_ec.is_ok());

        let mut raw_cm: *mut c_void = std::ptr::null_mut();
        let hr_cm = unsafe {
            DllGetClassObject(
                &CLSID_FILEOPS_CONTEXT_MENU,
                &IClassFactory::IID,
                &mut raw_cm,
            )
        };
        assert_eq!(hr_cm, S_OK);
        assert!(!raw_cm.is_null());
        let factory_cm = unsafe { IClassFactory::from_raw(raw_cm) };
        let inst_cm: windows::core::Result<IUnknown> = unsafe { factory_cm.CreateInstance(None) };
        assert!(inst_cm.is_ok());

        // Unknown CLSID must return CLASS_E_CLASSNOTAVAILABLE.
        let unknown = GUID::from_u128(0x1111_2222_3333_4444_5555_6666_7777_8888);
        let mut raw_unk: *mut c_void = std::ptr::null_mut();
        let hr_unk = unsafe { DllGetClassObject(&unknown, &IClassFactory::IID, &mut raw_unk) };
        assert_eq!(hr_unk, CLASS_E_CLASSNOTAVAILABLE);
    }

    #[test]
    fn sparse_manifest_declares_explorer_command_clsid() {
        let manifest = include_str!("../../../packaging/sparse/AppxManifest.xml");
        assert!(manifest.contains("B4E8A710-4D2B-4E91-9A6A-7F8D0C310001"));
        assert!(manifest.contains("windows.fileExplorerContextMenus"));
    }
}
