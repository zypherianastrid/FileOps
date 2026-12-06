# FileOps QA Checklist & Release Gate

## 1. Automated Verification (Verified in CI / Local)
- [x] `cargo clippy --workspace --all-targets -- -D warnings` (0 clippy warnings/errors)
- [x] `cargo test --workspace` (all unit & integration tests across `ipc`, `core`, `service`, `shellext`, `hook`, `installer`)
- [x] `npm run build` (`tsc --noEmit && vite build`, strict TypeScript)
- [x] `python -m py_compile` + `tests/phase1_verify.py` + `tests/phase6_ui_verify.py` (Playwright UI & zero-stub check)
- [x] `fileops-bench` P1/P2/P4/P7 comparison against `IFileOperation` (Explorer) and `robocopy`

## 2. Manual Desktop Verification Scenarios
1. **Copy 100.000 file kecil (NVMe -> NVMe)**: Jalankan `fileops-bench --small-count 100000 --runs 3` pada dataset penuh dan verifikasi median/p95 serta `bench_report.md`.
2. **Copy 1 file >= 50 GB lintas drive**: Jalankan `fileops-bench --large-gb 50 --cross-drive-dest <Drive2>:\bench` dan verifikasi throughput >= 95% raw sequential.
3. **Cut lintas drive**: Potong folder berisi data penting dari drive A ke drive B, pastikan file sumber tidak dihapus sebelum copy + verifikasi selesai.
4. **Delete massal (Permanen & Recycle Bin)**: Hapus 100.000 file ke Recycle Bin dan pastikan item muncul serta bisa di-**Restore** dari Recycle Bin Windows Explorer.
5. **Crash di tengah operasi lalu resume**: Matikan paksa `fileops-service.exe` saat menyalin, jalankan kembali, dan pastikan `journal.db` mendeteksi operasi `in_progress`.
6. **Fail-open watchdog**: Matikan paksa `fileops-service.exe` saat Explorer terbuka; tekan `Ctrl+C`/`Ctrl+V`/`Delete` dan pastikan Explorer bawaan langsung mengambil alih tanpa macet.
7. **Uninstall & pemulihan total**: Jalankan `Uninstall.exe /S`, restart Explorer, dan verifikasi seluruh menu konteks serta pintasan kembali 100% ke Windows Explorer bawaan.
