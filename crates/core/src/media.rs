//! Storage media detection, Windows capability probing, and adaptive concurrency scheduling.

use std::collections::HashMap;
use std::ffi::{c_void, OsStr};
use std::mem::size_of;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use fileops_ipc::{IoPriority, MediaType, PerformanceMode};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, GetDriveTypeW, GetVolumeInformationW, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    PropertyStandardQuery, StorageDeviceProperty, StorageDeviceSeekPenaltyProperty,
    DEVICE_SEEK_PENALTY_DESCRIPTOR, STORAGE_DESCRIPTOR_HEADER, STORAGE_DEVICE_DESCRIPTOR,
    STORAGE_PROPERTY_QUERY,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL, THREAD_PRIORITY_HIGHEST,
    THREAD_PRIORITY_NORMAL,
};

use crate::path::{to_wide_nul, volume_root};

const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_REMOTE: u32 = 4;
const BUS_TYPE_NVME: u32 = 17;
const IOCTL_STORAGE_QUERY_PROPERTY_CODE: u32 = 0x002D_1400;

/// Detected capabilities of a volume and the host Windows build.
#[derive(Debug, Clone)]
pub struct VolumeCapabilities {
    /// Volume root string (e.g., `C:\`).
    pub volume_root: String,
    /// Detected storage media class.
    pub media_type: MediaType,
    /// Filesystem name (e.g., `NTFS`, `ReFS`, `exFAT`).
    pub filesystem: String,
    /// Whether ReFS block cloning (`FSCTL_DUPLICATE_EXTENTS_TO_FILE`) is potentially supported.
    pub supports_refs_block_clone: bool,
    /// Whether `IoRing` is available on this Windows build.
    pub supports_ioring: bool,
    /// Whether this volume looks like a ReFS Dev Drive (advisory for Defender performance mode).
    pub is_dev_drive_candidate: bool,
    /// Recommended worker count for this volume.
    pub recommended_workers: u16,
}

static VOLUME_CACHE: OnceLock<Mutex<HashMap<String, VolumeCapabilities>>> = OnceLock::new();

fn cache() -> &'static Mutex<HashMap<String, VolumeCapabilities>> {
    VOLUME_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Probes whether `kernelbase.dll` exports `CreateIoRing` (Windows 11+).
pub fn is_ioring_supported() -> bool {
    static IORING_OK: OnceLock<bool> = OnceLock::new();
    *IORING_OK.get_or_init(|| {
        let dll = to_wide_nul(OsStr::new("kernelbase.dll"));
        // SAFETY: `dll` is a NUL-terminated UTF-16 string.
        let module = unsafe { LoadLibraryW(PCWSTR(dll.as_ptr())) };
        match module {
            Ok(h) => {
                // SAFETY: `h` is a valid module handle and `"CreateIoRing"` is NUL-terminated ASCII.
                let proc = unsafe { GetProcAddress(h, windows::core::s!("CreateIoRing")) };
                proc.is_some()
            }
            Err(_) => false,
        }
    })
}

/// Applies the requested `IoPriority` to the current worker thread.
pub fn apply_thread_io_priority(priority: IoPriority) {
    let win_prio = match priority {
        IoPriority::Background => THREAD_PRIORITY_BELOW_NORMAL,
        IoPriority::Normal => THREAD_PRIORITY_NORMAL,
        IoPriority::High => THREAD_PRIORITY_HIGHEST,
    };
    // SAFETY: `GetCurrentThread` returns a valid pseudo-handle.
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), win_prio) };
}

/// Probes and caches volume capabilities (`MediaType`, filesystem, `IoRing`, concurrency).
pub fn probe_volume(path: &Path) -> VolumeCapabilities {
    let root = volume_root(path).unwrap_or_else(|_| r"C:\".to_owned());
    if let Ok(guard) = cache().lock() {
        if let Some(existing) = guard.get(&root) {
            return existing.clone();
        }
    }

    let caps = probe_volume_uncached(&root);
    if let Ok(mut guard) = cache().lock() {
        guard.insert(root, caps.clone());
    }
    caps
}

/// Computes the worker concurrency count given source/dest capabilities and user settings.
pub fn select_worker_count(
    src: &VolumeCapabilities,
    dst: Option<&VolumeCapabilities>,
    mode: PerformanceMode,
    thread_override: Option<u16>,
) -> u16 {
    if let Some(manual) = thread_override {
        return manual.clamp(1, 256);
    }

    let base = match dst {
        Some(d) => src.recommended_workers.min(d.recommended_workers),
        None => src.recommended_workers,
    };

    let cpu_cap = std::thread::available_parallelism()
        .map(|n| (n.get() as u16).saturating_mul(2))
        .unwrap_or(16)
        .clamp(4, 64);

    let tuned = match mode {
        PerformanceMode::Eco => (base / 2).max(1),
        PerformanceMode::Auto => base.min(cpu_cap),
        PerformanceMode::Maximum => base.max(cpu_cap.min(64)).min(64),
    };

    // Never overwhelm rotational HDDs even in Maximum mode.
    if src.media_type == MediaType::Hdd
        || dst.is_some_and(|d| d.media_type == MediaType::Hdd)
    {
        return tuned.min(2);
    }

    tuned.max(1)
}

fn probe_volume_uncached(root: &str) -> VolumeCapabilities {
    let ioring = is_ioring_supported();
    if root.starts_with(r"\\") {
        return VolumeCapabilities {
            volume_root: root.to_owned(),
            media_type: MediaType::Smb,
            filesystem: "SMB".to_owned(),
            supports_refs_block_clone: false,
            supports_ioring: ioring,
            is_dev_drive_candidate: false,
            recommended_workers: 8,
        };
    }

    let root_wide = to_wide_nul(OsStr::new(root));
    // SAFETY: `root_wide` is NUL-terminated.
    let drive_type = unsafe { GetDriveTypeW(PCWSTR(root_wide.as_ptr())) };

    let mut fs_name_buf = [0u16; 64];
    let mut fs_flags = 0u32;
    // SAFETY: `root_wide` is NUL-terminated and `fs_name_buf` is valid for writing.
    let fs_ok = unsafe {
        GetVolumeInformationW(
            PCWSTR(root_wide.as_ptr()),
            None,
            None,
            None,
            Some(&mut fs_flags),
            Some(&mut fs_name_buf),
        )
    };
    let filesystem = if fs_ok.is_ok() {
        let len = fs_name_buf
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(fs_name_buf.len());
        String::from_utf16_lossy(&fs_name_buf[..len])
    } else {
        "UNKNOWN".to_owned()
    };

    let media_type = if drive_type == DRIVE_REMOTE {
        MediaType::Smb
    } else if drive_type == DRIVE_REMOVABLE {
        MediaType::Removable
    } else {
        query_physical_media_type(root)
    };

    let recommended_workers = match media_type {
        MediaType::Nvme => 32,
        MediaType::Ssd => 16,
        MediaType::Hdd => 2,
        MediaType::Smb => 8,
        MediaType::Removable => 2,
        MediaType::Unknown => 8,
    };

    let is_refs = filesystem.eq_ignore_ascii_case("ReFS");

    VolumeCapabilities {
        volume_root: root.to_owned(),
        media_type,
        filesystem,
        supports_refs_block_clone: is_refs,
        supports_ioring: ioring,
        is_dev_drive_candidate: is_refs,
        recommended_workers,
    }
}

fn query_physical_media_type(root: &str) -> MediaType {
    let drive_letter = root.chars().next().unwrap_or('C');
    let volume_device = format!(r"\\.\{drive_letter}:");
    let wide = to_wide_nul(OsStr::new(&volume_device));

    // SAFETY: Opening volume device with 0 access (metadata/ioctl query only).
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            HANDLE::default(),
        )
    };

    let Ok(handle) = handle else {
        return MediaType::Ssd;
    };

    let result = inspect_storage_properties(handle);
    // SAFETY: `handle` was successfully opened by `CreateFileW`.
    let _ = unsafe { CloseHandle(handle) };
    result
}

fn inspect_storage_properties(handle: HANDLE) -> MediaType {
    // 1. Check seek penalty (HDD vs SSD/NVMe).
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceSeekPenaltyProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    let mut penalty = DEVICE_SEEK_PENALTY_DESCRIPTOR::default();
    let mut bytes_ret = 0u32;

    // SAFETY: `query` and `penalty` are valid stack structs with exact sizes.
    let penalty_ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY_CODE,
            Some((&query as *const STORAGE_PROPERTY_QUERY).cast::<c_void>()),
            size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            Some((&mut penalty as *mut DEVICE_SEEK_PENALTY_DESCRIPTOR).cast::<c_void>()),
            size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>() as u32,
            Some(&mut bytes_ret),
            None,
        )
    };

    if penalty_ok.is_ok() && penalty.IncursSeekPenalty.as_bool() {
        return MediaType::Hdd;
    }

    // 2. Query bus type to distinguish NVMe from SATA/SAS SSD.
    let dev_query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    let mut header = STORAGE_DESCRIPTOR_HEADER::default();
    // SAFETY: Querying descriptor header size.
    let hdr_ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY_CODE,
            Some((&dev_query as *const STORAGE_PROPERTY_QUERY).cast::<c_void>()),
            size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            Some((&mut header as *mut STORAGE_DESCRIPTOR_HEADER).cast::<c_void>()),
            size_of::<STORAGE_DESCRIPTOR_HEADER>() as u32,
            Some(&mut bytes_ret),
            None,
        )
    };

    if hdr_ok.is_ok() && header.Size as usize >= size_of::<STORAGE_DEVICE_DESCRIPTOR>() {
        let mut buf = vec![0u8; header.Size as usize];
        // SAFETY: `buf` is sized according to `header.Size`.
        let dev_ok = unsafe {
            DeviceIoControl(
                handle,
                IOCTL_STORAGE_QUERY_PROPERTY_CODE,
                Some((&dev_query as *const STORAGE_PROPERTY_QUERY).cast::<c_void>()),
                size_of::<STORAGE_PROPERTY_QUERY>() as u32,
                Some(buf.as_mut_ptr().cast::<c_void>()),
                buf.len() as u32,
                Some(&mut bytes_ret),
                None,
            )
        };
        if dev_ok.is_ok() {
            // SAFETY: `buf` is at least `size_of::<STORAGE_DEVICE_DESCRIPTOR>()` bytes.
            let desc = unsafe { &*(buf.as_ptr().cast::<STORAGE_DEVICE_DESCRIPTOR>()) };
            if desc.BusType.0 as u32 == BUS_TYPE_NVME {
                return MediaType::Nvme;
            }
        }
    }

    MediaType::Ssd
}
