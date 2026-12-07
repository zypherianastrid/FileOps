//! Windows Named Pipe security helpers (per-user SID naming & strict DACL).
//!
//! Ensures the FileOps Named Pipe is only accessible to the owning user
//! and `LocalSystem`, blocking access from other interactive or anonymous users.

use std::ffi::c_void;
use std::mem::size_of;

use windows::core::{HSTRING, PWSTR};
use windows::Win32::Foundation::{CloseHandle, LocalFree, FALSE, HANDLE, HLOCAL};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
    TOKEN_USER,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use crate::framing::IpcError;
use crate::protocol::PIPE_BASE_NAME;

/// RAII guard for a Win32 `HANDLE`.
struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Handle was opened by Win32 and is owned exclusively by this guard.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

/// RAII guard for memory allocated by Win32 (`LocalAlloc` / `Convert*`).
struct LocalAllocGuard(*mut c_void);

impl Drop for LocalAllocGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Pointer was returned by a Win32 API documented to use LocalAlloc.
            let _ = unsafe { LocalFree(HLOCAL(self.0)) };
        }
    }
}

/// Owned Windows `SECURITY_DESCRIPTOR` with an automatic `LocalFree` on drop.
pub struct PipeSecurityDescriptor {
    raw: PSECURITY_DESCRIPTOR,
}

impl PipeSecurityDescriptor {
    /// Builds a `SECURITY_ATTRIBUTES` struct referencing this descriptor.
    ///
    /// The returned `SECURITY_ATTRIBUTES` must not outlive `&self`.
    pub fn as_security_attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.raw.0,
            bInheritHandle: FALSE,
        }
    }
}

impl Drop for PipeSecurityDescriptor {
    fn drop(&mut self) {
        if !self.raw.0.is_null() {
            // SAFETY: `self.raw` was allocated by `ConvertStringSecurityDescriptorToSecurityDescriptorW`.
            let _ = unsafe { LocalFree(HLOCAL(self.raw.0)) };
        }
    }
}

/// Returns the current process user's Windows SID string (e.g., `S-1-5-21-...`).
pub fn current_user_sid_string() -> Result<String, IpcError> {
    let mut token = HANDLE::default();
    // SAFETY: `GetCurrentProcess` returns a pseudo-handle; `token` receives the opened token.
    unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)
            .map_err(|e| IpcError::Security(format!("OpenProcessToken failed: {e}")))?;
    }
    let _token_guard = OwnedHandle(token);

    let mut required_len = 0u32;
    // SAFETY: Querying required buffer length with null buffer is expected to fail with ERROR_INSUFFICIENT_BUFFER.
    let _ = unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut required_len) };
    if required_len == 0 {
        return Err(IpcError::Security(
            "GetTokenInformation returned zero length".to_owned(),
        ));
    }

    let mut buffer = vec![0u8; required_len as usize];
    // SAFETY: `buffer` has `required_len` bytes allocated and is valid for writing `TOKEN_USER`.
    unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr().cast::<c_void>()),
            required_len,
            &mut required_len,
        )
        .map_err(|e| IpcError::Security(format!("GetTokenInformation failed: {e}")))?;
    }

    if buffer.len() < size_of::<TOKEN_USER>() {
        return Err(IpcError::Security(
            "TOKEN_USER buffer smaller than struct".to_owned(),
        ));
    }

    // SAFETY: `GetTokenInformation` succeeded and initialized `TOKEN_USER` at buffer start.
    let token_user = unsafe { &*(buffer.as_ptr().cast::<TOKEN_USER>()) };
    let mut sid_pwstr = PWSTR::null();
    // SAFETY: `token_user.User.Sid` is valid for the lifetime of `buffer`.
    unsafe {
        ConvertSidToStringSidW(token_user.User.Sid, &mut sid_pwstr)
            .map_err(|e| IpcError::Security(format!("ConvertSidToStringSidW failed: {e}")))?;
    }
    let _sid_guard = LocalAllocGuard(sid_pwstr.0.cast::<c_void>());

    // SAFETY: `ConvertSidToStringSidW` guarantees a NUL-terminated UTF-16 string.
    let sid_str = unsafe { sid_pwstr.to_string() }
        .map_err(|e| IpcError::Security(format!("Invalid UTF-16 SID string: {e}")))?;
    Ok(sid_str)
}

/// Computes the per-user Windows Named Pipe path: `\\.\pipe\FileOpsService_<SID>`.
pub fn user_pipe_name() -> Result<String, IpcError> {
    let sid = current_user_sid_string()?;
    Ok(format!(r"\\.\pipe\{PIPE_BASE_NAME}_{sid}"))
}

/// Creates a strict DACL allowing `Generic All` ONLY to `LocalSystem` (`SY`)
/// and the current owning user's SID, with protected inheritance (`D:P`) and
/// Medium Mandatory Level (`S:(ML;;NW;;;ME)`) so Medium-IL `explorer.exe` /
/// `dllhost.exe` shell extensions can connect when `FileOpsService` runs elevated.
pub fn create_user_only_security_descriptor() -> Result<PipeSecurityDescriptor, IpcError> {
    let user_sid = current_user_sid_string()?;
    let sddl = format!("D:P(A;;GA;;;SY)(A;;GA;;;{user_sid})S:(ML;;NW;;;ME)");
    let sddl_hstring = HSTRING::from(sddl);
    let mut psd = PSECURITY_DESCRIPTOR::default();

    // SAFETY: `sddl_hstring` is a valid NUL-terminated UTF-16 SDDL string.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            &sddl_hstring,
            SDDL_REVISION_1,
            &mut psd,
            None,
        )
        .map_err(|e| {
            IpcError::Security(format!(
                "ConvertStringSecurityDescriptorToSecurityDescriptorW failed: {e}"
            ))
        })?;
    }

    Ok(PipeSecurityDescriptor { raw: psd })
}
