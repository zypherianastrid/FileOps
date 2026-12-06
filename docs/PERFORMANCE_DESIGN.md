# FileOps I/O Pipeline & Adaptive Scheduler Design

## 1. Streaming Enumeration Pipeline

Traditional file managers perform a full recursive scan before transferring a single byte, wasting seconds of user wait time on 100,000+ file trees. FileOps uses a **producer-consumer streaming pipeline**:

1. **Enumerators (`FindFirstFileExW` with `FindExInfoBasic` + `FIND_FIRST_EX_LARGE_FETCH`)**:
   - Skips 8.3 short-name queries (`FindExInfoBasic`) and uses 64 KB directory fetch buffers (`FIND_FIRST_EX_LARGE_FETCH`).
   - Uses `\\?\` extended-length prefixes internally to support paths > 260 characters without `MAX_PATH` truncation.
   - Emits discovered directory creation batches and file work items immediately into a bounded lock-free/crossbeam work queue while updating atomic `items_total` and `bytes_total` counters on the fly.
2. **Directory Pre-Creation Batching**:
   - Target directories are created once per unique directory path (deduplicated via concurrent hash set), eliminating redundant `CreateDirectoryW` syscalls per file.

## 2. Adaptive Media-Aware Scheduler

- On operation start, the scheduler probes source and destination volumes (`IOCTL_STORAGE_QUERY_PROPERTY`).
- **Auto-Tuning Calibration**: A lightweight per-volume concurrency profile is cached in SQLite/memory and bounded to safe limits (`1..=64` workers) so desktop responsiveness is preserved.
- **Priority & Throttling**:
  - Supports `Background` (`SetThreadPriority` + `FILE_IO_PRIORITY_HINT_INFO` `IoPriorityHintLow`), `Normal`, and `High`.
  - Optional token-bucket byte rate limiter (`throttle_bps`) enforces bandwidth caps without busy-waiting.

## 3. Small-File vs Large-File Fast Paths

- **Small Files (<= 256 KB)**:
  - Pooled, page-aligned reusable buffers (zero per-file heap allocation).
  - Conditional metadata inspection: Alternate Data Streams (`FindFirstStreamW`), ACLs (`GetSecurityInfo`), and EFS are queried **only** when `dwFileAttributes` or volume flags indicate their presence, avoiding redundant syscalls on standard files.
- **Large Files (> 1 MB)**:
  - **ReFS Block Cloning**: Attempts `FSCTL_DUPLICATE_EXTENTS_TO_FILE` when source and destination reside on the same ReFS volume.
  - **ODX Offload**: Attempts `FSCTL_OFFLOAD_READ` / `FSCTL_OFFLOAD_WRITE` on capable storage/SAN volumes.
  - **Overlapped Multi-Buffer Pipeline / `IoRing`**: Uses 1–8 MB ring-buffered overlapped reads and writes (`FILE_FLAG_OVERLAPPED` + `FILE_FLAG_NO_BUFFERING` for aligned multi-GB transfers, falling back cleanly for unaligned tail bytes) with `IoRing` on Windows 11 when capability probe succeeds.
- **Same-Volume Move**:
  - Single atomic `SetFileInformationByHandle(FileRenameInfo)` / `MoveFileExW` on top-level folders or files; never recursively copies/deletes within the same volume.
- **Cross-Volume Move**:
  - Copy + optional verification + journal commit **before** unlinking source items.
- **Delete**:
  - **Permanent**: Bottom-up parallel branch deletion using `SetFileInformationByHandle(FileDispositionInfoEx)` with `FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE` (with fallback to `SetFileAttributesW` + `DeleteFileW` if unsupported).
  - **Recycle Bin**: Parallel `$R<id>.<ext>` rename/move into `X:\$Recycle.Bin\<UserSID>\` with valid Windows v2 `$I<id>.<ext>` binary metadata header, verified for Explorer restore compatibility, with `IFileOperation` fallback for unsupported volumes (e.g., network shares).

## 4. Crash-Recovery Journal & Lock-Free Progress

- **SQLite WAL Group Commit**: Operations log intent and batch completions in SQLite (`PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;`) using batched transactions (e.g., every 256–1024 items or 250 ms) instead of per-file `fsync`.
- **Progress Aggregation**: Workers update `AtomicU64` counters (`bytes_done`, `items_done`, `current_item_bytes`) with `Ordering::Relaxed`. A dedicated ticker samples these counters at **<= 30 Hz** (`33 ms`) and pushes `ServerMessage::Progress` over the Named Pipe, ensuring UI updates never stall I/O workers.
