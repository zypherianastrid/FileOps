# FileOps System Architecture

## End-to-End Flow

```mermaid
flowchart LR
    EX["Windows Explorer\n(explorer.exe / Open-Save Dialogs)"]
    SE["fileops-shellext.dll\n(IExplorerCommand / IContextMenu)"]
    HK["fileops-hook.dll\n(Minimal Input & UI Interception\n+ Fail-Open Watchdog)"]
    NP["Windows Named Pipe\n\\\\.\\pipe\\FileOpsService_<SID>\n(DACL: Owner + SYSTEM)"]
    SV["fileops-service.exe\n(Resident Per-User Service & Queue)"]
    EN["fileops-core\n(Streaming Enumerator, Adaptive Scheduler,\nIOCP / IoRing Workers, SQLite WAL)"]
    UI["fileops-ui.exe\n(Tauri 2 + React + TypeScript\nPre-warmed WebView2 < 150 ms)"]

    EX -->|"Context Menu"| SE
    EX -->|"Ctrl+C/X/V, Del, Ribbon/CmdBar"| HK
    SE -->|"ClientMessage (Length-Prefixed JSON)"| NP
    HK -->|"ClientMessage / Ping Watchdog"| NP
    HK -.->|"Fail-Open if Service Down\nor Integration Paused"| EX
    NP --> SV
    SV --> EN
    EN -->|"Atomic Progress <= 30 Hz\nConflicts / Errors"| SV
    SV -->|"ServerMessage"| NP
    NP --> UI
    UI -->|"User Actions / Resolutions"| NP
```

## Workspace Crates

| Crate | Path | Responsibility |
|-------|------|----------------|
| `fileops-ipc` | `crates/ipc` | Wire protocol (`ClientMessage`/`ServerMessage`), length-prefixed framing, strict path/input validation, and per-user SID Named Pipe DACL security. |
| `fileops-core` | `crates/core` | High-performance I/O engine: streaming directory enumeration, media detection, adaptive concurrency scheduler, IOCP/IoRing copy/move/delete workers, Recycle Bin `$R/$I` writer, BLAKE3 streaming verification, and SQLite WAL crash-recovery journal. |
| `fileops-service` | `crates/service` | Per-user resident background process, Named Pipe server, operation queue manager, settings persistence, tray integration, and pre-warmed UI launcher. |
| `fileops-shellext` | `crates/shellext` | In-proc COM DLL implementing `IExplorerCommand` (Windows 11 sparse package identity) and `IContextMenu` + `IShellExtInit` (Windows 10 & classic menu). |
| `fileops-hook` | `crates/hook` | Defensive per-thread Explorer interception DLL for keyboard shortcuts (`Ctrl+C/X/V`, `Delete`, `Shift+Delete`) and native Ribbon/CommandBar hiding, guarded by a fail-open service watchdog. |
| `fileops-installer` | `crates/installer` | Per-machine installer/uninstaller helper for COM registration, sparse package registration, safe Explorer restart, pending-delete cleanup, and rollback. |
| `fileops-bench` | `crates/bench` | Reproducible synthetic dataset generator and P1–P7 benchmark suite comparing FileOps against Windows Explorer (`IFileOperation`) and `robocopy`. |
| `fileops-ui` | `ui/` | Tauri 2 + React + TypeScript (strict) frontend with pre-warmed WebView2 window (< 150 ms appearance), custom accessible components, and system light/dark theming. |
