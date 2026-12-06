//! Windows build verification and Explorer process guard.
//!
//! Queries `RtlGetVersion` directly from `ntdll.dll` so manifest shims
//! cannot spoof the true OS build number.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::core::PCWSTR;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW, GetProcAddress};

#[repr(C)]
struct OsVersionInfoW {
    dw_os_version_info_size: u32,
    dw_major_version: u32,
    dw_minor_version: u32,
    dw_build_number: u32,
    dw_platform_id: u32,
    sz_csd_version: [u16; 128],
}

/// Detected Windows compatibility status for Explorer hooking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookCompatStatus {
    /// Windows 10 (build 19041–21999, e.g., 22H2 = 19045).
    Windows10(u32),
    /// Windows 11 (build >= 22000).
    Windows11(u32),
    /// Unrecognized or unsupported Windows build — hooks stay disabled (fail-open).
    Unsupported(u32),
}

impl HookCompatStatus {
    /// Returns `true` if the build is supported for defensive Explorer interception.
    pub fn is_supported(self) -> bool {
        !matches!(self, Self::Unsupported(_))
    }
}

/// Queries the true Windows build number via `ntdll!RtlGetVersion`.
pub fn detect_windows_compat() -> HookCompatStatus {
    let build = query_rtl_build_number().unwrap_or(0);
    if build >= 22_000 {
        HookCompatStatus::Windows11(build)
    } else if build >= 19_041 {
        HookCompatStatus::Windows10(build)
    } else {
        HookCompatStatus::Unsupported(build)
    }
}

fn query_rtl_build_number() -> Option<u32> {
    let ntdll: Vec<u16> = OsStr::new("ntdll.dll").encode_wide().chain(Some(0)).collect();
    // SAFETY: `ntdll.dll` is loaded in every Win32 process.
    let hmod = unsafe { GetModuleHandleW(PCWSTR(ntdll.as_ptr())) }.ok()?;
    // SAFETY: `"RtlGetVersion"` is a standard NUL-terminated export name.
    let proc_addr = unsafe { GetProcAddress(hmod, windows::core::s!("RtlGetVersion")) }?;
    // SAFETY: `RtlGetVersion` has signature `extern "system" fn(*mut OsVersionInfoW) -> i32`.
    let rtl_get_version: unsafe extern "system" fn(*mut OsVersionInfoW) -> i32 =
        unsafe { std::mem::transmute(proc_addr) };

    let mut info = OsVersionInfoW {
        dw_os_version_info_size: std::mem::size_of::<OsVersionInfoW>() as u32,
        dw_major_version: 0,
        dw_minor_version: 0,
        dw_build_number: 0,
        dw_platform_id: 0,
        sz_csd_version: [0u16; 128],
    };
    // SAFETY: `info` is properly sized and initialized.
    let status = unsafe { rtl_get_version(&mut info) };
    if status == 0 {
        Some(info.dw_build_number)
    } else {
        None
    }
}

/// Returns `true` if the current host process executable is `explorer.exe`.
pub fn is_explorer_process() -> bool {
    let mut buf = [0u16; 1024];
    // SAFETY: Querying current process executable path.
    let len = unsafe { GetModuleFileNameW(HMODULE::default(), &mut buf) };
    if len == 0 {
        return false;
    }
    let path_str = String::from_utf16_lossy(&buf[..len as usize]);
    Path::new(&path_str)
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("explorer.exe"))
}
