# FileOps Technical Decisions & Compatibility Matrix

## 1. Explorer Interception Strategy & Fail-Open Safety

### What is Intercepted & Why
1. **Context Menu (`fileops-shellext.dll`)**:
   - **Windows 11**: `IExplorerCommand` registered via Sparse Package Identity (`AppxManifest.xml`) so FileOps Copy/Cut/Paste/Delete appear directly in the modern Windows 11 context menu.
   - **Windows 10 & Win11 "Show more options"**: `IContextMenu` + `IShellExtInit` registered under `HKLM\Software\Classes\*\shellex\ContextMenuHandlers` and `Directory`/`Folder` keys.
2. **Keyboard Shortcuts & Native UI (`fileops-hook.dll`)**:
   - Installed via per-thread `SetWindowsHookExW(WH_GETMESSAGE)` / UI Automation + defensive IAT/Detour hooks on `explorer.exe` shell command dispatch (`IFileOperation` / `CDefView` accelerator translation) **only** on Explorer UI threads.
   - Intercepts `Ctrl+C`, `Ctrl+X`, `Ctrl+V`, `Delete`, `Shift+Delete` when focus is inside Explorer shell views (`SysListView32`, `DirectUIHWND`, `ItemsView`) or Desktop, reading selection via `IShellBrowser`/`IFolderView2` and clipboard via `CF_HDROP` + `Preferred DropEffect`.
   - Hides/disables built-in Copy, Cut, Paste, Delete buttons in Windows 10 Ribbon (`UIRibbon`) and Windows 11 Command Bar (`Windows.UI.CommandBar` / XAML island) and replaces them with FileOps actions.

### Risks & Mitigations
- **Risk**: Windows feature updates changing internal `explorer.exe` XAML/Ribbon layouts or `CDefView` vtables.
  - **Mitigation**: Build-number signature verification at DLL attach. If the Windows build or expected UI class/signature is unrecognized, `fileops-hook.dll` logs a diagnostic event, disables the unrecognized hook cleanly, and leaves native Explorer intact.
- **Risk**: `fileops-service.exe` crashes or is killed by the user.
  - **Mitigation (Fail-Open Watchdog)**: Before intercepting any shortcut or command, `fileops-hook.dll` checks a shared heartbeat / fast non-blocking pipe `Ping` (< 5 ms timeout). If the service is unreachable or `integration_paused == true`, the hook immediately passes the input/command back to native Windows Explorer.
- **Risk**: Blocking Explorer's UI thread.
  - **Mitigation**: Zero disk I/O or heavy work inside `explorer.exe`. The hook only extracts selected paths and sends a small `ClientMessage::StartOperation` over the Named Pipe with short timeouts, then returns immediately.

## 2. Windows Version Compatibility Matrix

| Capability / Feature | Windows 10 22H2 (19045) | Windows 11 22H2/23H2 | Windows 11 24H2+ | Fallback if Unavailable |
|----------------------|-------------------------|----------------------|------------------|-----------------------|
| `IExplorerCommand` (Win11 modern menu) | N/A (uses `IContextMenu`) | Supported (Sparse Pkg) | Supported (Sparse Pkg) | `IContextMenu` classic handler |
| `IContextMenu` + `IShellExtInit` | Supported | Supported ("Show more") | Supported ("Show more") | Command-line / UI drop target |
| Ribbon / Command Bar hiding | Win10 Ribbon (`UIRibbon`) | Win11 CommandBar | Win11 CommandBar (tabbed) | Keyboard + Context Menu only |
| `IoRing` (`IORING_VERSION_3`) | Not available | Supported (build >= 22000; full write ops >= 22621) | Supported | Overlapped I/O + IOCP thread pool |
| `FILE_DISPOSITION_POSIX_SEMANTICS` | Supported (NTFS) | Supported (NTFS) | Supported (NTFS) | Standard `DeleteFileW` / `SetFileInformationByHandle` |
| ReFS Block Cloning (`FSCTL_DUPLICATE_EXTENTS_TO_FILE`) | ReFS volumes only | ReFS volumes only | ReFS / Dev Drive | Standard IOCP/IoRing copy |
| ODX (`FSCTL_OFFLOAD_READ`/`WRITE`) | SAN/Storage Spaces supporting ODX | Supported on capable storage | Supported on capable storage | Standard IOCP/IoRing copy |
| Recycle Bin `$R`/`$I` format | Supported (v2 `$I` header) | Supported (v2 `$I` header) | Supported (v2 `$I` header) | `IFileOperation` / `SHFileOperationW` |

## 3. Media-Aware Performance Strategy Matrix

Media type is detected at runtime via `IOCTL_STORAGE_QUERY_PROPERTY` (`StorageDeviceSeekPenaltyProperty`, `StorageDeviceProperty` bus type) and `GetDriveTypeW` / UNC prefix detection.

| Media Type | Concurrency (Queue Depth) | I/O Strategy | Buffer Size | Rationale |
|------------|---------------------------|--------------|-------------|-----------|
| **NVMe** | High (16–64, runtime-calibrated) | Streaming enum + IOCP/IoRing parallel open/read/write + batch mkdir | 64 KB small / 4–8 MB large (`NO_BUFFERING`) | Exploits deep NVMe submission queues & multi-core scaling. |
| **SATA/USB SSD** | Moderate-High (8–24) | Streaming enum + IOCP parallel pipeline | 64 KB small / 2–4 MB large | Avoids saturating SATA AHCI 32-slot NCQ while keeping pipeline full. |
| **HDD (Rotational)** | Low (1–2 streams) | Directory-order sorting, sequential batching, minimal seek | 128 KB–2 MB | Concurrent random I/O destroys HDD throughput due to head seeks. |
| **SMB / NAS** | Moderate (4–16) | Large pipelined overlapped requests, SMB multichannel/compression aware | 1–4 MB | Hides network RTT latency without overwhelming NAS metadata locks. |
| **Removable (USB/SD)** | Conservative (2–4) | Buffered/safe write-through option, careful flush | 256 KB–1 MB | Prevents USB controller stalls and data loss on early removal. |

## 4. GPU Evaluation Decision

**Decision: GPU acceleration is NOT used.**
File copy, move, and delete workloads are strictly bound by storage I/O latency, NTFS/ReFS metadata locks, kernel syscall overhead, and Windows Defender minifilter scanning (`WdFilter.sys`). Offloading buffer copies or optional BLAKE3 hashing to a GPU introduces PCIe host-to-device/device-to-host transfer latency and driver synchronization overhead that exceeds CPU SIMD (`AVX2`/`AVX-512` in `blake3`) throughput. Only if future benchmarks on specialized workloads prove a net win will GPU compute be reconsidered.

## 5. Windows Defender & Dev Drive Policy

- **Security Integrity**: FileOps **never** disables, bypasses, or tampers with Windows Defender (`WdFilter.sys`) or any third-party AV minifilter.
- **Benchmark Honesty**: All P1–P7 benchmarks are executed with Windows Defender active in real-world conditions; Defender's per-file `IRP_MJ_CREATE`/`IRP_MJ_CLEANUP` scan overhead on 100,000 small files is measured and reported transparently.
- **Dev Drive Advisory**: When FileOps detects a ReFS Dev Drive with Defender Performance Mode available (Windows 11), it surfaces a non-intrusive optimization tip in Settings without altering system policy automatically.
