//! Windows installation, uninstallation, Explorer restart, and pending-delete operations.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_DELAY_UNTIL_REBOOT};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_READ, KEY_SET_VALUE,
    REG_MULTI_SZ, REG_VALUE_TYPE,
};
use windows::Win32::UI::Shell::{SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[repr(C)]
struct OsVersionInfoW {
    dw_os_version_info_size: u32,
    dw_major_version: u32,
    dw_minor_version: u32,
    dw_build_number: u32,
    dw_platform_id: u32,
    sz_csd_version: [u16; 128],
}

/// Queries the true Windows build number via `ntdll!RtlGetVersion`.
pub fn windows_build_number() -> u32 {
    let ntdll: Vec<u16> = OsStr::new("ntdll.dll").encode_wide().chain(Some(0)).collect();
    // SAFETY: `ntdll.dll` is always loaded.
    let Ok(hmod) = (unsafe { GetModuleHandleW(PCWSTR(ntdll.as_ptr())) }) else {
        return 0;
    };
    let Some(proc_addr) = (unsafe { GetProcAddress(hmod, windows::core::s!("RtlGetVersion")) }) else {
        return 0;
    };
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
    if unsafe { rtl_get_version(&mut info) } == 0 {
        info.dw_build_number
    } else {
        0
    }
}

/// Validates that the OS is Windows 10 22H2+ (>= 19041) or Windows 11.
pub fn ensure_supported_windows() -> Result<u32, String> {
    let build = windows_build_number();
    if build < 19_041 {
        return Err(format!(
            "Unsupported Windows build {build}. Requires Windows 10 22H2 (19045) or Windows 11."
        ));
    }
    Ok(build)
}

/// Registers or unregisters `fileops_shellext.dll` via `regsvr32 /s`.
pub fn regsvr_shellext(dll_path: &Path, unregister: bool) -> Result<(), String> {
    if !dll_path.exists() {
        return Err(format!("Shell extension DLL not found: {}", dll_path.display()));
    }
    let mut cmd = Command::new("regsvr32.exe");
    cmd.creation_flags(CREATE_NO_WINDOW).arg("/s");
    if unregister {
        cmd.arg("/u");
    }
    cmd.arg(dll_path);
    let status = cmd.status().map_err(|e| format!("regsvr32 failed: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("regsvr32 exited with status {status}"))
    }
}

/// Checks if `FileOps.ShellExtension` matching `AppxManifest.xml` version is already registered
/// in `PackagedCom` for `install_dir`.
pub fn is_sparse_package_registered_for_dir(install_dir: &Path) -> bool {
    let manifest_version = read_manifest_identity_version(&install_dir.join("AppxManifest.xml"));
    let class_index = to_wide_nul(
        r"Software\Classes\PackagedCom\ClassIndex\{B4E8A710-4D2B-4E91-9A6A-7F8D0C310001}",
    );
    let mut hkey = HKEY::default();
    let has_class = [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER].into_iter().any(|root| {
        if unsafe { RegOpenKeyExW(root, PCWSTR(class_index.as_ptr()), 0, KEY_QUERY_VALUE, &mut hkey) }
            .is_ok()
        {
            let _ = unsafe { RegCloseKey(hkey) };
            true
        } else {
            false
        }
    });
    if !has_class {
        return false;
    }

    let repo_subkey = to_wide_nul(
        r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages",
    );
    let mut repo_key = HKEY::default();
    if unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(repo_subkey.as_ptr()),
            0,
            KEY_READ,
            &mut repo_key,
        )
    }
    .is_err()
    {
        return false;
    }

    let expected = install_dir
        .to_string_lossy()
        .trim_end_matches(['\\', '/'])
        .to_ascii_lowercase();
    let mut idx = 0u32;
    let mut name_buf = [0u16; 256];
    let mut matched = false;
    loop {
        let mut name_len = name_buf.len() as u32;
        let res = unsafe {
            windows::Win32::System::Registry::RegEnumKeyExW(
                repo_key,
                idx,
                windows::core::PWSTR(name_buf.as_mut_ptr()),
                &mut name_len,
                None,
                windows::core::PWSTR::null(),
                None,
                None,
            )
        };
        if res.is_err() {
            break;
        }
        let subname = String::from_utf16_lossy(&name_buf[..name_len as usize]);
        let prefix = match manifest_version.as_deref() {
            Some(v) => format!("FileOps.ShellExtension_{v}_"),
            None => "FileOps.ShellExtension_".to_owned(),
        };
        if subname.starts_with(&prefix) {
            let full_sub = to_wide_nul(&format!(
                r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages\{subname}"
            ));
            let mut pkg_key = HKEY::default();
            if unsafe {
                RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    PCWSTR(full_sub.as_ptr()),
                    0,
                    KEY_QUERY_VALUE,
                    &mut pkg_key,
                )
            }
            .is_ok()
            {
                let val_name = to_wide_nul("PackageRootFolder");
                let mut reg_type = REG_VALUE_TYPE::default();
                let mut byte_len = 0u32;
                if unsafe {
                    RegQueryValueExW(
                        pkg_key,
                        PCWSTR(val_name.as_ptr()),
                        None,
                        Some(&mut reg_type),
                        None,
                        Some(&mut byte_len),
                    )
                }
                .is_ok()
                    && byte_len >= 2
                {
                    let mut raw = vec![0u8; byte_len as usize];
                    if unsafe {
                        RegQueryValueExW(
                            pkg_key,
                            PCWSTR(val_name.as_ptr()),
                            None,
                            Some(&mut reg_type),
                            Some(raw.as_mut_ptr()),
                            Some(&mut byte_len),
                        )
                    }
                    .is_ok()
                    {
                        let words: Vec<u16> = raw[..byte_len as usize]
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|&c| u16::from_le_bytes(c))
                            .collect();
                        let root_folder = String::from_utf16_lossy(&words)
                            .trim_end_matches('\0')
                            .trim_end_matches(['\\', '/'])
                            .to_ascii_lowercase();
                        if root_folder == expected {
                            matched = true;
                        }
                    }
                }
                let _ = unsafe { RegCloseKey(pkg_key) };
                if matched {
                    break;
                }
            }
        }
        idx += 1;
    }
    let _ = unsafe { RegCloseKey(repo_key) };
    matched
}

fn read_manifest_identity_version(manifest_path: &Path) -> Option<String> {
    let content = std::fs::read_to_string(manifest_path).ok()?;
    let id_pos = content.find("<Identity")?;
    let rest = &content[id_pos..];
    let end_pos = rest.find('>')?;
    let tag = &rest[..end_pos];
    let ver_key = "Version=\"";
    let v_start = tag.find(ver_key)? + ver_key.len();
    let v_end = tag[v_start..].find('"')?;
    Some(tag[v_start..v_start + v_end].to_owned())
}

/// Registers the Windows 11 Sparse Package (`AppxManifest.xml`) when on build >= 22000.
pub fn register_sparse_package(install_dir: &Path) -> Result<(), String> {
    let build = windows_build_number();
    if build < 22_000 {
        return Ok(());
    }
    let manifest = install_dir.join("AppxManifest.xml");
    if !manifest.exists() {
        return Ok(());
    }
    if is_sparse_package_registered_for_dir(install_dir) {
        return Ok(());
    }
    let escaped_dir = install_dir.display().to_string().replace('\'', "''");
    let escaped_manifest = manifest.display().to_string().replace('\'', "''");
    let ps = format!(
        "$ProgressPreference = 'SilentlyContinue'; Add-AppxPackage -ExternalLocation '{escaped_dir}' -Register '{escaped_manifest}'"
    );
    let mut child = Command::new("powershell.exe")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
        .spawn()
        .map_err(|e| format!("Add-AppxPackage failed: {e}"))?;

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return if status.success() {
                    Ok(())
                } else {
                    Err(format!("Add-AppxPackage exited with status {status}"))
                };
            }
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("Add-AppxPackage timed out after 20s".to_owned());
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(e) => return Err(format!("Add-AppxPackage wait failed: {e}")),
        }
    }
}

/// Removes the Windows 11 Sparse Package if installed (must run while Explorer is stopped
/// so `Remove-AppxPackage` does not block on in-proc shell extensions).
pub fn unregister_sparse_package() {
    let ps = "$ProgressPreference = 'SilentlyContinue'; Get-AppxPackage -Name 'FileOps.ShellExtension' -ErrorAction SilentlyContinue | Remove-AppxPackage -ErrorAction SilentlyContinue";
    let _ = Command::new("powershell.exe")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["-NoProfile", "-NonInteractive", "-Command", ps])
        .status();
}

/// Removes the per-user auto-start registry value and elevated logon Scheduled Task.
pub fn remove_auto_start() {
    let subkey = to_wide_nul(r"Software\Microsoft\Windows\CurrentVersion\Run");
    let val = to_wide_nul("FileOpsService");
    let mut hkey = HKEY::default();
    if unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        )
    }
    .is_ok()
    {
        let _ = unsafe { RegDeleteValueW(hkey, PCWSTR(val.as_ptr())) };
        let _ = unsafe { RegCloseKey(hkey) };
    }
    let _ = Command::new("schtasks.exe")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["/Delete", "/TN", "FileOpsServiceAutoStart", "/F"])
        .output();
}

/// Stops running `fileops-service.exe` and `fileops-ui.exe` processes cleanly without console popups.
pub fn stop_running_processes() {
    for proc_name in ["fileops-service.exe", "fileops_service.exe", "fileops-ui.exe"] {
        let _ = Command::new("taskkill.exe")
            .creation_flags(CREATE_NO_WINDOW)
            .args(["/F", "/IM", proc_name])
            .output();
    }
}

/// Captures currently open Explorer folder URLs, then terminates `explorer.exe`
/// so locked shell DLLs and Appx sparse packages can be removed cleanly.
pub fn stop_explorer_saving_windows() -> Vec<String> {
    let ps = r#"
        $ProgressPreference = 'SilentlyContinue'
        $shell = New-Object -ComObject Shell.Application
        try {
            foreach ($w in $shell.Windows()) {
                if ($w.LocationURL -like 'file:///*') { Write-Output $w.LocationURL }
            }
        } catch {}
    "#;
    let urls = Command::new("powershell.exe")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["-NoProfile", "-NonInteractive", "-Command", ps])
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let _ = Command::new("taskkill.exe")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["/F", "/IM", "explorer.exe"])
        .output();
    std::thread::sleep(std::time::Duration::from_millis(600));
    urls
}

/// Restarts `explorer.exe` and reopens any previously captured folder windows.
pub fn start_explorer_with_windows(urls: &[String]) {
    let _ = Command::new("explorer.exe").spawn();
    if !urls.is_empty() {
        std::thread::sleep(std::time::Duration::from_millis(1200));
        for u in urls {
            let _ = Command::new("explorer.exe").arg(u).spawn();
        }
    }
}

/// Renames a locked file aside inside its parent directory so reinstalling before reboot
/// does not get deleted by `PendingFileRenameOperations`.
pub fn stage_locked_file_for_delete(path: &Path) -> Option<PathBuf> {
    let parent = path.parent()?;
    let file_name = path.file_name()?.to_string_lossy();
    let pid = std::process::id();
    for idx in 0..32u32 {
        let candidate = parent.join(format!("{file_name}.pending_del.{pid}.{idx}"));
        if !candidate.exists() && std::fs::rename(path, &candidate).is_ok() {
            return Some(candidate);
        }
    }
    None
}

/// Schedules a locked file (such as `fileops_shellext.dll` or `fileops_hook.dll` inside `explorer.exe`)
/// for deletion on next Windows reboot if immediate deletion fails.
pub fn delete_or_schedule_reboot(path: &Path) -> Result<bool, String> {
    if !path.exists() {
        return Ok(false);
    }
    if std::fs::remove_file(path).is_ok() {
        return Ok(false);
    }
    let target = stage_locked_file_for_delete(path).unwrap_or_else(|| path.to_path_buf());
    let wide: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: `wide` is NUL-terminated UTF-16; `None` target schedules deletion on reboot.
    unsafe { MoveFileExW(PCWSTR(wide.as_ptr()), PCWSTR::null(), MOVEFILE_DELAY_UNTIL_REBOOT) }
        .map_err(|e| format!("MoveFileExW(DELAY_UNTIL_REBOOT) failed: {e}"))?;
    Ok(true)
}

/// Filters out `PendingFileRenameOperations` delete pairs targeting files directly inside `install_dir`
/// (except `.pending_del.` temp leftovers).
pub fn filter_pending_deletes_for_dir(
    entries: &[String],
    install_dir: &Path,
) -> (Vec<String>, usize) {
    let norm_dir = format!(
        r"\??\{}\",
        install_dir
            .to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_ascii_lowercase()
    );
    let mut out = Vec::with_capacity(entries.len());
    let mut removed = 0usize;
    let mut i = 0usize;
    while i < entries.len() {
        let src = &entries[i];
        let dst = entries.get(i + 1).map(String::as_str).unwrap_or("");
        let src_lower = src.to_ascii_lowercase();
        let is_delete_in_dir = dst.is_empty()
            && src_lower.starts_with(&norm_dir)
            && !src_lower.contains(".pending_del.");
        if is_delete_in_dir {
            removed += 1;
        } else {
            out.push(src.clone());
            if i + 1 < entries.len() {
                out.push(dst.to_owned());
            }
        }
        i += 2;
    }
    (out, removed)
}

/// Scrubs stale `PendingFileRenameOperations` delete entries pointing into `install_dir`
/// so a fresh install after an uninstall-without-reboot is never deleted on next boot.
pub fn clear_pending_deletes_in_dir(install_dir: &Path) -> Result<usize, String> {
    let subkey = to_wide_nul(r"SYSTEM\CurrentControlSet\Control\Session Manager");
    let val_name = to_wide_nul("PendingFileRenameOperations");
    let mut hkey = HKEY::default();
    let open_res = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_QUERY_VALUE | KEY_SET_VALUE,
            &mut hkey,
        )
    };
    if open_res.is_err() {
        return Ok(0);
    }

    let mut reg_type = REG_VALUE_TYPE::default();
    let mut byte_len = 0u32;
    let query_len = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(val_name.as_ptr()),
            None,
            Some(&mut reg_type),
            None,
            Some(&mut byte_len),
        )
    };
    if query_len.is_err() || reg_type != REG_MULTI_SZ || byte_len < 4 {
        let _ = unsafe { RegCloseKey(hkey) };
        return Ok(0);
    }

    let mut raw = vec![0u8; byte_len as usize];
    let query_data = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(val_name.as_ptr()),
            None,
            Some(&mut reg_type),
            Some(raw.as_mut_ptr()),
            Some(&mut byte_len),
        )
    };
    if query_data.is_err() {
        let _ = unsafe { RegCloseKey(hkey) };
        return Ok(0);
    }

    let words: Vec<u16> = raw[..byte_len as usize]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .collect();
    let entries = parse_multi_sz(&words);
    let (filtered, removed) = filter_pending_deletes_for_dir(&entries, install_dir);
    if removed > 0 {
        if filtered.is_empty() {
            let _ = unsafe { RegDeleteValueW(hkey, PCWSTR(val_name.as_ptr())) };
        } else {
            let encoded = encode_multi_sz(&filtered);
            let bytes = unsafe {
                std::slice::from_raw_parts(encoded.as_ptr().cast::<u8>(), encoded.len() * 2)
            };
            let set_res =
                unsafe { RegSetValueExW(hkey, PCWSTR(val_name.as_ptr()), 0, REG_MULTI_SZ, Some(bytes)) };
            if set_res.is_err() {
                let _ = unsafe { RegCloseKey(hkey) };
                return Err(format!("RegSetValueExW(PendingFileRenameOperations) failed: {set_res:?}"));
            }
        }
    }
    let _ = unsafe { RegCloseKey(hkey) };
    Ok(removed)
}

fn parse_multi_sz(words: &[u16]) -> Vec<String> {
    let mut entries = Vec::new();
    let mut start = 0usize;
    while start < words.len() {
        let Some(rel_end) = words[start..].iter().position(|&w| w == 0) else {
            break;
        };
        if rel_end == 0 {
            if entries.len() % 2 == 1 {
                entries.push(String::new());
                start += 1;
                continue;
            }
            break;
        }
        entries.push(String::from_utf16_lossy(&words[start..start + rel_end]));
        start += rel_end + 1;
    }
    entries
}

fn encode_multi_sz(entries: &[String]) -> Vec<u16> {
    let mut out = Vec::new();
    for s in entries {
        out.extend(OsStr::new(s).encode_wide());
        out.push(0);
    }
    out.push(0);
    out
}

/// Notifies Windows Explorer to refresh shell associations and context menus without killing `explorer.exe`.
pub fn notify_shell_assoc_changed() {
    // SAFETY: `SHCNE_ASSOCCHANGED` with `SHCNF_IDLIST` and null pointers safely refreshes Explorer caches.
    unsafe {
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
    }
}

/// Safely restarts `explorer.exe` while capturing and reopening open Explorer folder windows.
pub fn restart_explorer_preserving_windows() {
    let urls = stop_explorer_saving_windows();
    start_explorer_with_windows(&urls);
}

fn to_wide_nul(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt;
    use tempfile::TempDir;

    #[test]
    fn filter_pending_renames_removes_install_dir_deletes_only() {
        let entries = vec![
            r"\??\C:\Program Files\FileOps\fileops_shellext.dll".to_owned(),
            String::new(),
            r"\??\C:\OtherApp\locked.dll".to_owned(),
            String::new(),
            r"\??\C:\Program Files\FileOps\old.tmp".to_owned(),
            r"\??\C:\Program Files\FileOps\new.tmp".to_owned(),
        ];
        let install_dir = Path::new(r"C:\Program Files\FileOps");
        let (filtered, removed) = filter_pending_deletes_for_dir(&entries, install_dir);
        assert_eq!(removed, 1);
        assert_eq!(
            filtered,
            vec![
                r"\??\C:\OtherApp\locked.dll".to_owned(),
                String::new(),
                r"\??\C:\Program Files\FileOps\old.tmp".to_owned(),
                r"\??\C:\Program Files\FileOps\new.tmp".to_owned(),
            ]
        );
    }

    #[test]
    fn build_pending_delete_temp_path_keeps_canonical_path_free() {
        let tmp = TempDir::new().expect("tempdir");
        let dll = tmp.path().join("fileops_shellext.dll");
        std::fs::write(&dll, b"dummy").expect("write");

        // Hold a handle with FILE_SHARE_READ | FILE_SHARE_DELETE (like a loaded DLL) and verify rename.
        let _lock = OpenOptions::new()
            .read(true)
            .share_mode(1 | 4)
            .open(&dll)
            .expect("open lock");

        let staged = stage_locked_file_for_delete(&dll).expect("stage");
        assert!(staged.exists());
        assert!(!dll.exists(), "canonical DLL path must be moved aside");
    }

    #[test]
    fn sparse_package_dir_check_rejects_unregistered_dir() {
        let tmp = TempDir::new().expect("tempdir");
        assert!(!is_sparse_package_registered_for_dir(tmp.path()));
    }
}
