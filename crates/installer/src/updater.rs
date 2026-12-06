//! Verified auto-update package validation (BLAKE3 digest + WinVerifyTrust Authenticode).

use std::ffi::OsStr;
use std::fs::File;
use std::io::Read;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::core::{GUID, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

// WINTRUST_ACTION_GENERIC_VERIFY_V2 = {00AAC56B-CD44-11d0-8CC2-00C04FC295EE}
const WINTRUST_ACTION_GENERIC_VERIFY_V2: GUID =
    GUID::from_u128(0x00AA_C56B_CD44_11D0_8CC2_00C0_4FC2_95EE);

#[repr(C)]
struct WinTrustFileInfo {
    cb_struct: u32,
    pcwsz_file_path: PCWSTR,
    h_file: *mut core::ffi::c_void,
    pg_known_subject: *mut GUID,
}

#[repr(C)]
struct WinTrustData {
    cb_struct: u32,
    p_policy_callback_data: *mut core::ffi::c_void,
    p_sip_client_data: *mut core::ffi::c_void,
    dw_ui_choice: u32,
    fdw_revocation_checks: u32,
    dw_union_choice: u32,
    p_file: *mut WinTrustFileInfo,
    dw_state_action: u32,
    h_wvt_state_data: *mut core::ffi::c_void,
    pwsz_url_reference: PCWSTR,
    dw_prov_flags: u32,
    dw_ui_context: u32,
    p_signature_settings: *mut core::ffi::c_void,
}

/// Computes the lowercase hex BLAKE3 digest of `path`.
pub fn file_blake3_hex(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| format!("Failed to open {}: {e}", path.display()))?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

/// Verifies that `package_path` matches `expected_blake3` (if provided) and carries
/// a valid Authenticode signature via `wintrust.dll!WinVerifyTrust`.
pub fn verify_update_package(
    package_path: &Path,
    expected_blake3: Option<&str>,
) -> Result<(), String> {
    if !package_path.exists() {
        return Err(format!("Update package not found: {}", package_path.display()));
    }

    if let Some(expected) = expected_blake3 {
        let actual = file_blake3_hex(package_path)?;
        if !actual.eq_ignore_ascii_case(expected.trim()) {
            return Err(format!(
                "BLAKE3 digest mismatch: expected {expected}, got {actual}"
            ));
        }
    }

    verify_authenticode_signature(package_path)
}

/// Invokes `wintrust.dll!WinVerifyTrust` with `WINTRUST_ACTION_GENERIC_VERIFY_V2`.
pub fn verify_authenticode_signature(path: &Path) -> Result<(), String> {
    let dll_w: Vec<u16> = OsStr::new("wintrust.dll").encode_wide().chain(Some(0)).collect();
    // SAFETY: `dll_w` is NUL-terminated UTF-16.
    let hmod = unsafe { LoadLibraryW(PCWSTR(dll_w.as_ptr())) }
        .map_err(|e| format!("LoadLibraryW(wintrust.dll) failed: {e}"))?;
    // SAFETY: `"WinVerifyTrust"` is a standard export in `wintrust.dll`.
    let proc_addr = unsafe { GetProcAddress(hmod, windows::core::s!("WinVerifyTrust")) }
        .ok_or_else(|| "WinVerifyTrust export not found".to_owned())?;

    type WinVerifyTrustFn =
        unsafe extern "system" fn(HWND, *const GUID, *mut core::ffi::c_void) -> i32;
    // SAFETY: `WinVerifyTrustFn` matches Win32 `WinVerifyTrust` ABI.
    let win_verify_trust: WinVerifyTrustFn = unsafe { std::mem::transmute(proc_addr) };

    let path_w: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut file_info = WinTrustFileInfo {
        cb_struct: size_of::<WinTrustFileInfo>() as u32,
        pcwsz_file_path: PCWSTR(path_w.as_ptr()),
        h_file: std::ptr::null_mut(),
        pg_known_subject: std::ptr::null_mut(),
    };

    let action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let mut trust_data = WinTrustData {
        cb_struct: size_of::<WinTrustData>() as u32,
        p_policy_callback_data: std::ptr::null_mut(),
        p_sip_client_data: std::ptr::null_mut(),
        dw_ui_choice: 2,          // WTD_UI_NONE
        fdw_revocation_checks: 0, // WTD_REVOKE_NONE (offline-safe; chain checked)
        dw_union_choice: 1,       // WTD_CHOICE_FILE
        p_file: &mut file_info,
        dw_state_action: 1, // WTD_STATEACTION_VERIFY
        h_wvt_state_data: std::ptr::null_mut(),
        pwsz_url_reference: PCWSTR::null(),
        dw_prov_flags: 0,
        dw_ui_context: 0,
        p_signature_settings: std::ptr::null_mut(),
    };

    // SAFETY: `trust_data` and `file_info` are valid for the duration of the call.
    let status = unsafe {
        win_verify_trust(
            HWND::default(),
            &action,
            (&mut trust_data as *mut WinTrustData).cast(),
        )
    };

    // Close state data handle cleanly.
    trust_data.dw_state_action = 2; // WTD_STATEACTION_CLOSE
    let _ = unsafe {
        win_verify_trust(
            HWND::default(),
            &action,
            (&mut trust_data as *mut WinTrustData).cast(),
        )
    };

    if status == 0 {
        Ok(())
    } else {
        Err(format!(
            "Authenticode signature verification failed (WinVerifyTrust status 0x{status:08X})"
        ))
    }
}
