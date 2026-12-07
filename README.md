<p align="center">
  <img src="FileOpsLogo/fileops-logo-horizontal.svg" alt="FileOps Logo" width="320" />
</p>

<h1 align="center">FileOps</h1>

<p align="center">
  <strong>High-performance Copy, Cut, Paste, and Delete engine &amp; Windows Explorer shell integration for Windows 10/11 (x64)</strong>
</p>

<p align="center">
  <a href="https://github.com/zypherianastrid/FileOps/releases/latest">
    <img src="https://img.shields.io/badge/version-v0.1.2-4f46e5?style=flat-square" alt="Version v0.1.2" />
  </a>
  <img src="https://img.shields.io/badge/platform-Windows%2010%20%2F%2011%20x64-0ea5e9?style=flat-square" alt="Windows 10/11 x64" />
  <img src="https://img.shields.io/badge/built%20with-Rust%20%2B%20Tauri%202%20%2B%20React%2019-f97316?style=flat-square" alt="Rust + Tauri 2 + React 19" />
  <img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-16a34a?style=flat-square" alt="MIT OR Apache-2.0" />
</p>

---

**FileOps** accelerates **Copy, Cut, Paste, and Delete** operations in Windows Explorer using a media-aware parallel Rust I/O engine (`IoRing` / `IOCP`), SQLite WAL crash recovery, official `$R/$I` v2 Recycle Bin integration, and a pre-warmed Tauri 2 + React 19 UI.

## Key Features

- **Media-Aware Parallel I/O Engine (`crates/core`)**: Automatically detects storage characteristics (`NVMe`, `SATA/USB SSD`, `HDD`, `SMB/NAS`, `Removable`) via `IOCTL_STORAGE_QUERY_PROPERTY` and adapts concurrency, buffer sizes, and `IoRing` / overlapped `IOCP` pipelines.
- **Same-Volume Atomic Move & Permanent Delete**: Instant `O(1)` atomic rename on same-volume moves and fast deletion using `FILE_DISPOSITION_POSIX_SEMANTICS`.
- **Official Recycle Bin Support**: Writes standard v2 `$R`/`$I` Recycle Bin metadata so deleted items remain fully restorable from Windows Recycle Bin.
- **Optional Streaming BLAKE3 Verification**: Verify copied files on the fly without extra read passes.
- **SQLite WAL Crash-Recovery Journal & Undo/Redo**: Tracks in-flight operations, supports pause/resume, and provides operation history with Undo/Redo.
- **Windows 11 & Windows 10 Context Menu (`crates/shellext`)**:
  - **Windows 11**: Native `IExplorerCommand` integration via Sparse Package identity (`windows.fileExplorerContextMenus`).
  - **Windows 10 & Classic Menu**: `IContextMenu` + `IShellExtInit` fallback under `ContextMenuHandlers`, with automatic duplicate suppression when Sparse Package COM is active.
- **Fail-Open Resident Service (`crates/service`)**: Per-user background service communicating over a SID-restricted Named Pipe (`\\.\pipe\FileOpsService_<SID>`), with a one-click **Pause Integration** kill switch in Settings.
- **Bilingual Desktop UI (`ui/`)**: Pre-warmed WebView2 window (`< 150 ms` reveal), Indonesian & English translations, Light/Dark/System themes, conflict resolution dialog, and live throughput/ETA telemetry.

---

## Screenshots

### Progress & Queue Management
| Single Operation Progress | Queue & Recent Operations |
|---|---|
| ![FileOps Progress View](docs/screenshots/ui_progress.png) | ![FileOps Queue View](docs/screenshots/ui_queue.png) |

### History & Settings
| Operation History & Undo | Settings & Version (`v0.1.2`) |
|---|---|
| ![FileOps History View](docs/screenshots/ui_history.png) | ![FileOps Settings View](docs/screenshots/ui_settings.png) |

### Conflict, Delete Choice & Error Dialogs
| File Conflict Resolution | Delete Method Choice | Access / I/O Error Prompt |
|---|---|---|
| ![FileOps Conflict Dialog](docs/screenshots/ui_conflict.png) | ![FileOps Delete Choice Dialog](docs/screenshots/ui_delete_choice.png) | ![FileOps Error Dialog](docs/screenshots/ui_error.png) |

---

## Benchmark Highlights

Measured locally with `fileops-bench` (see [bench_report.md](bench_results/bench_report.md)):

| ID | Scenario | FileOps Median | Explorer Median | Speedup vs Explorer |
|---|---|---:|---:|---:|
| P1 | Copy 2,000 small files | 718.6 ms | 10,351.8 ms | **14.41x** |
| P2 | Permanent delete 2,000 small files | 171.5 ms | 1,774.9 ms | **10.35x** |
| P3 | Recycle Bin delete (2,000 items) | 60.8 ms | 1,011.9 ms | **16.64x** |
| P4 | Same-volume atomic move (2,000 items) | 8.2 ms | 8.2 ms | **1.00x** |
| P7 | Small-op (<10 files) overhead | 7.4 ms | 38.0 ms | **5.13x** |

---

## Architecture

```text
Windows Explorer (IExplorerCommand / IContextMenu)
        │
        ▼  Length-prefixed JSON over SID-ACL Named Pipe
fileops-service.exe (Queue, Settings, Tray, SQLite WAL Journal)
        │
        ├──▶ fileops-core (Enumerator, Media Scheduler, IoRing/IOCP, BLAKE3)
        └──▶ fileops-ui.exe (Tauri 2 + React 19 + TypeScript)
```

| Crate / Path | Responsibility |
|---|---|
| [`crates/ipc`](crates/ipc) | Wire protocol (`ClientMessage`/`ServerMessage`), framing, input validation, and SID-restricted Named Pipe DACL. |
| [`crates/core`](crates/core) | High-speed enumerator, media-aware scheduler, IOCP/IoRing workers, Recycle Bin `$R/$I`, BLAKE3, and SQLite WAL journal. |
| [`crates/service`](crates/service) | Per-user resident service, Named Pipe server, operation queue, tray icon, and UI process host. |
| [`crates/shellext`](crates/shellext) | COM DLL (`fileops_shellext.dll`) implementing `IExplorerCommand` and `IContextMenu` + `IShellExtInit`. |
| [`crates/hook`](crates/hook) | Fail-open Explorer shortcut & Ribbon/CommandBar helper (`fileops_hook.dll`). |
| [`crates/installer`](crates/installer) | COM registration, Windows 11 Sparse Package registration, pending-delete cleanup, and rollback CLI. |
| [`crates/bench`](crates/bench) | Reproducible synthetic dataset generator and P1–P7 benchmark runner against `IFileOperation` and `robocopy`. |
| [`ui/`](ui) | Tauri 2 + React 19 + Vite + strict TypeScript desktop UI. |

---

## Installation (End Users)

1. Download **`FileOps-Setup-0.1.2-x64.exe`** from the [Releases](https://github.com/zypherianastrid/FileOps/releases) page.
2. Run the installer (or install silently with `FileOps-Setup-0.1.2-x64.exe /S`).
3. Right-click any file, folder, or folder background in Windows Explorer and choose **FileOps** → **Salin / Potong / Tempel / Hapus dengan FileOps**.

> **Note:** On Windows 11, modern context menu integration uses a Sparse Package (`AppxManifest.xml`, requires Developer Mode or a trusted code-signing certificate); otherwise FileOps automatically falls back to classic `IContextMenu`.

---

## Building from Source

### Prerequisites
- Windows 10 22H2+ or Windows 11 (x64)
- Rust toolchain (`x86_64-pc-windows-msvc`)
- Node.js & npm
- NSIS (`makensis.exe`) for building the `.exe` installer

### Build & Package

```bat
"build installer.bat"
```

Or step-by-step:

```powershell
cd ui
npm ci
npm run build
cd ..
cargo build --workspace --release --target x86_64-pc-windows-msvc
.\scripts\build-release.ps1
```

### Verification & Tests

```powershell
.\scripts\check.ps1
python tests\phase1_verify.py
python tests\phase6_ui_verify.py
python tests\context_menu_verify.py
```

---

## Changelog

### v0.1.2
- **Added**: Automatic Administrator elevation (`requireAdministrator` UAC manifest on `fileops-service.exe` and `fileops-ui.exe`, elevated `FileOpsServiceAutoStart` Scheduled Task on logon, `runas` fallback in `fileops_shellext.dll`, and Administrator status indicator in Settings).
- **Added**: Interactive **Delete Method Choice** dialog (`Move to Recycle Bin` / `Pindahkan ke sampah` vs `Delete permanently` / `Hapus permanen`) whenever deleting via Explorer context menu or `Delete` shortcut.

### v0.1.1
- **Fixed**: Context menu missing after uninstall → reinstall before reboot (`PendingFileRenameOperations` now cleaned on install and locked DLLs are renamed to unique temp files before scheduling reboot-delete).
- **Fixed**: `IContextMenu` duplicate/suppression detection now verifies actual `PackagedCom\ClassIndex` registration and DLL presence on disk before suppressing fallback.
- **Fixed**: `Add-AppxPackage` no longer uses `-ForceApplicationShutdown` (which could hang `AppXSvc` when Explorer held the shell extension) and enforces a 20s timeout; NSIS now uses `SetRegView 64` for 64-bit Uninstall registry entries.
- **Added**: Version badge (`v0.1.1`) and service version readout in the **Settings** tab, plus live Windows Shell context menu COM verification tests.

---

## Documentation

- [Architecture Overview](docs/ARCHITECTURE.md)
- [Technical Decisions & Compatibility Matrix](docs/TECH_DECISIONS.md)
- [Performance Design](docs/PERFORMANCE_DESIGN.md)
- [User Guide (ID)](docs/USER_GUIDE.md)
- [QA Checklist](docs/QA_CHECKLIST.md)

## License

Dual-licensed under [MIT OR Apache-2.0](Cargo.toml).
