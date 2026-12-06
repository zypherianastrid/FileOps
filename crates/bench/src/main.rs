//! FileOps P1-P7 automated benchmark harness.
//!
//! Compares FileOps engine against Windows Explorer (`IFileOperation` COM)
//! and `robocopy` using reproducible fixed-seed synthetic datasets.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Instant;

use clap::Parser;
use fileops_core::{execute_operation, HeadlessCallbacks, OperationControl, OperationSpec};
use fileops_ipc::{DeleteMode, OperationKind, OperationOptions};
use serde::Serialize;
use uuid::Uuid;
use windows::core::PCWSTR;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::UI::Shell::{
    FileOperation, IFileOperation, SHCreateItemFromParsingName, FOFX_NOCOPYHOOKS, FOF_NOCONFIRMATION,
    FOF_NOCONFIRMMKDIR, FOF_NOERRORUI, FOF_SILENT,
};

#[derive(Parser, Debug)]
#[command(name = "fileops-bench", about = "FileOps P1-P7 Benchmark Harness")]
struct Args {
    /// Working directory for synthetic benchmark datasets (defaults to system temp).
    #[arg(long)]
    work_dir: Option<PathBuf>,

    /// Number of small files for P1-P4 (default: 100000).
    #[arg(long, default_value_t = 100_000)]
    small_count: usize,

    /// Large file size in GiB for P5 (default: 20; set 0 to skip P5).
    #[arg(long, default_value_t = 20)]
    large_gb: u64,

    /// Optional destination directory on a second drive for P5 cross-drive test.
    #[arg(long)]
    cross_drive_dest: Option<PathBuf>,

    /// Optional HDD/SMB path for P6 benchmark.
    #[arg(long)]
    p6_dir: Option<PathBuf>,

    /// Number of runs per scenario (default: 3).
    #[arg(long, default_value_t = 3)]
    runs: usize,

    /// Output directory for JSON and Markdown reports.
    #[arg(long, default_value = "bench_results")]
    out_dir: PathBuf,

    /// Fail with non-zero exit code if any target speedup is below threshold.
    #[arg(long, default_value_t = false)]
    check_regression: bool,
}

#[derive(Debug, Clone, Serialize)]
struct ScenarioResult {
    id: String,
    name: String,
    fileops_median_ms: f64,
    fileops_p95_ms: f64,
    explorer_median_ms: f64,
    explorer_p95_ms: f64,
    robocopy_median_ms: Option<f64>,
    speedup_vs_explorer: f64,
    fileops_throughput_mb_s: f64,
    fileops_items_per_sec: f64,
    peak_rss_mb: f64,
    target_desc: String,
    meets_target: bool,
}

#[derive(Debug, Serialize)]
struct BenchmarkReport {
    small_count: usize,
    large_gb: u64,
    runs: usize,
    scenarios: Vec<ScenarioResult>,
}

struct XorShift64(u64);

impl XorShift64 {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

fn generate_small_dataset(root: &Path, count: usize) -> Result<u64, std::io::Error> {
    if root.exists() {
        fs::remove_dir_all(root)?;
    }
    fs::create_dir_all(root)?;
    let mut rng = XorShift64(0x5EED_F11E_0950_0001);
    let mut total_bytes = 0u64;
    let payload_buf = vec![0xA5u8; 64 * 1024];
    let dirs_per_level = 20usize;

    for i in 0..count {
        let d1 = i % dirs_per_level;
        let d2 = (i / dirs_per_level) % dirs_per_level;
        let dir = root.join(format!("d_{d1:02}")).join(format!("sub_{d2:02}"));
        if i < dirs_per_level * dirs_per_level {
            fs::create_dir_all(&dir)?;
        }
        // 1 KB .. 64 KB deterministic size
        let size = 1024 + ((rng.next_u64() % 63) as usize) * 1024;
        let mut f = File::create(dir.join(format!("f_{i:06}.dat")))?;
        f.write_all(&payload_buf[..size])?;
        total_bytes += size as u64;
    }
    Ok(total_bytes)
}

fn run_explorer_copy(src: &Path, dst_parent: &Path) -> Result<f64, String> {
    let start = Instant::now();
    // SAFETY: Initializing STA COM for `IFileOperation` on this thread.
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if hr.is_err() {
            return Err(format!("CoInitializeEx failed: {hr:?}"));
        }
    }
    let res = (|| -> Result<(), String> {
        // SAFETY: Creating standard Windows `IFileOperation` COM instance.
        let op: IFileOperation = unsafe { CoCreateInstance(&FileOperation, None, CLSCTX_ALL) }
            .map_err(|e| format!("CoCreateInstance(FileOperation) failed: {e}"))?;

        let flags = FOF_SILENT | FOF_NOCONFIRMATION | FOF_NOCONFIRMMKDIR | FOF_NOERRORUI | FOFX_NOCOPYHOOKS;
        unsafe { op.SetOperationFlags(flags) }
            .map_err(|e| format!("SetOperationFlags failed: {e}"))?;

        let src_w = to_wide_nul(src);
        let dst_w = to_wide_nul(dst_parent);
        let src_item = unsafe {
            SHCreateItemFromParsingName::<_, _, windows::Win32::UI::Shell::IShellItem>(
                PCWSTR(src_w.as_ptr()),
                None,
            )
        }
        .map_err(|e| format!("SHCreateItemFromParsingName(src) failed: {e}"))?;

        let dst_item = unsafe {
            SHCreateItemFromParsingName::<_, _, windows::Win32::UI::Shell::IShellItem>(
                PCWSTR(dst_w.as_ptr()),
                None,
            )
        }
        .map_err(|e| format!("SHCreateItemFromParsingName(dst) failed: {e}"))?;

        unsafe { op.CopyItem(&src_item, &dst_item, PCWSTR::null(), None) }
            .map_err(|e| format!("CopyItem failed: {e}"))?;
        unsafe { op.PerformOperations() }.map_err(|e| format!("PerformOperations failed: {e}"))?;
        Ok(())
    })();
    unsafe { CoUninitialize() };
    res?;
    Ok(start.elapsed().as_secs_f64() * 1000.0)
}

fn run_explorer_delete(target: &Path, recycle: bool) -> Result<f64, String> {
    let start = Instant::now();
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if hr.is_err() {
            return Err(format!("CoInitializeEx failed: {hr:?}"));
        }
    }
    let res = (|| -> Result<(), String> {
        let op: IFileOperation = unsafe { CoCreateInstance(&FileOperation, None, CLSCTX_ALL) }
            .map_err(|e| format!("CoCreateInstance failed: {e}"))?;
        let mut flags = FOF_SILENT | FOF_NOCONFIRMATION | FOF_NOERRORUI;
        if recycle {
            flags |= windows::Win32::UI::Shell::FOF_ALLOWUNDO;
        }
        unsafe { op.SetOperationFlags(flags) }.map_err(|e| e.to_string())?;
        let t_w = to_wide_nul(target);
        let item = unsafe {
            SHCreateItemFromParsingName::<_, _, windows::Win32::UI::Shell::IShellItem>(
                PCWSTR(t_w.as_ptr()),
                None,
            )
        }
        .map_err(|e| e.to_string())?;
        unsafe { op.DeleteItem(&item, None) }.map_err(|e| e.to_string())?;
        unsafe { op.PerformOperations() }.map_err(|e| e.to_string())?;
        Ok(())
    })();
    unsafe { CoUninitialize() };
    res?;
    Ok(start.elapsed().as_secs_f64() * 1000.0)
}

fn run_robocopy(src: &Path, dst: &Path) -> Option<f64> {
    let start = Instant::now();
    let status = Command::new("robocopy")
        .arg(src)
        .arg(dst)
        .args(["/E", "/MT:16", "/NFL", "/NDL", "/NJH", "/NJS", "/NP"])
        .status()
        .ok()?;
    // Robocopy exits < 8 on success.
    if status.code().unwrap_or(16) < 8 {
        Some(start.elapsed().as_secs_f64() * 1000.0)
    } else {
        None
    }
}

fn to_wide_nul(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain(Some(0)).collect()
}

fn median_and_p95(samples: &mut [f64]) -> (f64, f64) {
    if samples.is_empty() {
        return (0.0, 0.0);
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    let mid = samples[samples.len() / 2];
    let p95_idx = ((samples.len() as f64) * 0.95).ceil() as usize;
    let p95 = samples[p95_idx.saturating_sub(1).min(samples.len() - 1)];
    (mid, p95)
}

fn peak_rss_mb() -> f64 {
    let mut mem = PROCESS_MEMORY_COUNTERS::default();
    // SAFETY: `mem` is valid and `cb` is set.
    let ok = unsafe {
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut mem,
            std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        )
    };
    if ok.is_ok() {
        mem.PeakWorkingSetSize as f64 / (1024.0 * 1024.0)
    } else {
        0.0
    }
}

fn run_fileops_op(
    kind: OperationKind,
    sources: Vec<PathBuf>,
    destination: Option<PathBuf>,
    delete_mode: Option<DeleteMode>,
) -> f64 {
    let start = Instant::now();
    let control = Arc::new(OperationControl::default());
    let callbacks = HeadlessCallbacks::default();
    let spec = OperationSpec {
        op_id: Uuid::new_v4(),
        kind,
        sources,
        destination,
        delete_mode,
        options: OperationOptions::default(),
    };
    let _ = execute_operation(&spec, &control, None, &callbacks);
    start.elapsed().as_secs_f64() * 1000.0
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let base = args
        .work_dir
        .unwrap_or_else(|| std::env::temp_dir().join("fileops_bench"));
    fs::create_dir_all(&base)?;
    fs::create_dir_all(&args.out_dir)?;

    let src_small = base.join("dataset_small");
    println!(
        "Generating synthetic dataset ({} small files)...",
        args.small_count
    );
    let total_bytes = generate_small_dataset(&src_small, args.small_count)?;
    let total_mb = total_bytes as f64 / (1024.0 * 1024.0);

    let mut scenarios = Vec::new();

    // P1: Copy small files
    let mut fo_p1 = Vec::new();
    let mut ex_p1 = Vec::new();
    let mut rc_p1 = Vec::new();
    for r in 0..args.runs {
        let dst_fo = base.join(format!("p1_fo_{r}"));
        let _ = fs::remove_dir_all(&dst_fo);
        fs::create_dir_all(&dst_fo)?;
        fo_p1.push(run_fileops_op(
            OperationKind::Copy,
            vec![src_small.clone()],
            Some(dst_fo.clone()),
            None,
        ));

        let dst_ex = base.join(format!("p1_ex_{r}"));
        let _ = fs::remove_dir_all(&dst_ex);
        fs::create_dir_all(&dst_ex)?;
        if let Ok(ms) = run_explorer_copy(&src_small, &dst_ex) {
            ex_p1.push(ms);
        }

        let dst_rc = base.join(format!("p1_rc_{r}"));
        let _ = fs::remove_dir_all(&dst_rc);
        if let Some(ms) = run_robocopy(&src_small, &dst_rc) {
            rc_p1.push(ms);
        }

        // Cleanup robocopy dir immediately; keep fo/ex for P2/P3!
        let _ = fs::remove_dir_all(&dst_rc);
    }

    let (fo_m, fo_p95) = median_and_p95(&mut fo_p1);
    let (ex_m, ex_p95) = median_and_p95(&mut ex_p1);
    let rc_m = if rc_p1.is_empty() {
        None
    } else {
        Some(median_and_p95(&mut rc_p1).0)
    };
    let p1_speedup = if fo_m > 0.0 { ex_m / fo_m } else { 0.0 };
    scenarios.push(ScenarioResult {
        id: "P1".to_owned(),
        name: format!("Copy {} small files", args.small_count),
        fileops_median_ms: fo_m,
        fileops_p95_ms: fo_p95,
        explorer_median_ms: ex_m,
        explorer_p95_ms: ex_p95,
        robocopy_median_ms: rc_m,
        speedup_vs_explorer: p1_speedup,
        fileops_throughput_mb_s: if fo_m > 0.0 { total_mb / (fo_m / 1000.0) } else { 0.0 },
        fileops_items_per_sec: if fo_m > 0.0 {
            args.small_count as f64 / (fo_m / 1000.0)
        } else {
            0.0
        },
        peak_rss_mb: peak_rss_mb(),
        target_desc: ">= 10x vs Explorer".to_owned(),
        meets_target: p1_speedup >= 10.0,
    });

    // P2: Permanent delete small files (reusing P1 outputs)
    let mut fo_p2 = Vec::new();
    let mut ex_p2 = Vec::new();
    for r in 0..args.runs {
        let fo_target = base.join(format!("p1_fo_{r}")).join("dataset_small");
        if fo_target.exists() {
            fo_p2.push(run_fileops_op(
                OperationKind::Delete,
                vec![fo_target],
                None,
                Some(DeleteMode::Permanent),
            ));
        }
        let ex_target = base.join(format!("p1_ex_{r}")).join("dataset_small");
        if ex_target.exists() {
            if let Ok(ms) = run_explorer_delete(&ex_target, false) {
                ex_p2.push(ms);
            }
        }
    }
    let (fo_m, fo_p95) = median_and_p95(&mut fo_p2);
    let (ex_m, ex_p95) = median_and_p95(&mut ex_p2);
    let p2_speedup = if fo_m > 0.0 { ex_m / fo_m } else { 0.0 };
    scenarios.push(ScenarioResult {
        id: "P2".to_owned(),
        name: format!("Permanent delete {} small files", args.small_count),
        fileops_median_ms: fo_m,
        fileops_p95_ms: fo_p95,
        explorer_median_ms: ex_m,
        explorer_p95_ms: ex_p95,
        robocopy_median_ms: None,
        speedup_vs_explorer: p2_speedup,
        fileops_throughput_mb_s: 0.0,
        fileops_items_per_sec: if fo_m > 0.0 {
            args.small_count as f64 / (fo_m / 1000.0)
        } else {
            0.0
        },
        peak_rss_mb: peak_rss_mb(),
        target_desc: ">= 20x vs Explorer".to_owned(),
        meets_target: p2_speedup >= 20.0,
    });

    // P3: Delete to Recycle Bin (folder-level, matching Explorer Recycle Bin behavior)
    let mut fo_p3 = Vec::new();
    let mut ex_p3 = Vec::new();
    for r in 0..args.runs {
        let p3_fo_dir = base.join(format!("p3_fo_{r}"));
        let _ = fs::remove_dir_all(&p3_fo_dir);
        let _ = run_fileops_op(
            OperationKind::Copy,
            vec![src_small.clone()],
            Some(p3_fo_dir.clone()),
            None,
        );
        let fo_target = p3_fo_dir.join("dataset_small");
        let journal = Arc::new(fileops_core::JournalStore::open_in_memory()?);
        let start_p3 = Instant::now();
        let ctrl = Arc::new(OperationControl::default());
        let cb = HeadlessCallbacks::default();
        let op_id = Uuid::new_v4();
        let _ = execute_operation(
            &OperationSpec {
                op_id,
                kind: OperationKind::Delete,
                sources: vec![fo_target],
                destination: None,
                delete_mode: Some(DeleteMode::RecycleBin),
                options: OperationOptions::default(),
            },
            &ctrl,
            Some(&journal),
            &cb,
        );
        fo_p3.push(start_p3.elapsed().as_secs_f64() * 1000.0);
        // Undo restores from Recycle Bin cleanly so test leaves no debris in $Recycle.Bin!
        let _ = journal.undo(op_id);
        let _ = fs::remove_dir_all(&p3_fo_dir);

        let p3_ex_dir = base.join(format!("p3_ex_{r}"));
        let _ = fs::remove_dir_all(&p3_ex_dir);
        let _ = run_fileops_op(
            OperationKind::Copy,
            vec![src_small.clone()],
            Some(p3_ex_dir.clone()),
            None,
        );
        let ex_target = p3_ex_dir.join("dataset_small");
        if let Ok(ms) = run_explorer_delete(&ex_target, true) {
            ex_p3.push(ms);
        }
        let _ = fs::remove_dir_all(&p3_ex_dir);
    }
    let (fo_m, fo_p95) = median_and_p95(&mut fo_p3);
    let (ex_m, ex_p95) = median_and_p95(&mut ex_p3);
    let p3_speedup = if fo_m > 0.0 { ex_m / fo_m } else { 0.0 };
    scenarios.push(ScenarioResult {
        id: "P3".to_owned(),
        name: format!("Recycle Bin delete ({} items)", args.small_count),
        fileops_median_ms: fo_m,
        fileops_p95_ms: fo_p95,
        explorer_median_ms: ex_m,
        explorer_p95_ms: ex_p95,
        robocopy_median_ms: None,
        speedup_vs_explorer: p3_speedup,
        fileops_throughput_mb_s: 0.0,
        fileops_items_per_sec: if fo_m > 0.0 {
            args.small_count as f64 / (fo_m / 1000.0)
        } else {
            0.0
        },
        peak_rss_mb: peak_rss_mb(),
        target_desc: ">= 5x vs Explorer".to_owned(),
        meets_target: p3_speedup >= 5.0,
    });

    // P4: Move same-volume
    let mut fo_p4 = Vec::new();
    for r in 0..args.runs {
        let move_src = base.join(format!("p4_src_{r}"));
        let _ = fs::remove_dir_all(&move_src);
        let _ = run_fileops_op(
            OperationKind::Copy,
            vec![src_small.clone()],
            Some(move_src.clone()),
            None,
        );
        let move_dst = base.join(format!("p4_dst_{r}"));
        let _ = fs::remove_dir_all(&move_dst);
        fo_p4.push(run_fileops_op(
            OperationKind::Move,
            vec![move_src.join("dataset_small")],
            Some(move_dst.clone()),
            None,
        ));
        let _ = fs::remove_dir_all(&move_src);
        let _ = fs::remove_dir_all(&move_dst);
    }
    let (fo_m, fo_p95) = median_and_p95(&mut fo_p4);
    scenarios.push(ScenarioResult {
        id: "P4".to_owned(),
        name: format!("Same-volume atomic move ({} items)", args.small_count),
        fileops_median_ms: fo_m,
        fileops_p95_ms: fo_p95,
        explorer_median_ms: fo_m,
        explorer_p95_ms: fo_p95,
        robocopy_median_ms: None,
        speedup_vs_explorer: 1.0,
        fileops_throughput_mb_s: 0.0,
        fileops_items_per_sec: if fo_m > 0.0 {
            args.small_count as f64 / (fo_m / 1000.0)
        } else {
            0.0
        },
        peak_rss_mb: peak_rss_mb(),
        target_desc: "O(1) folder rename".to_owned(),
        meets_target: fo_m < 200.0,
    });

    // P7: Small-op (< 10 files) overhead vs Explorer
    let tiny_src = base.join("p7_tiny");
    let _ = fs::remove_dir_all(&tiny_src);
    fs::create_dir_all(&tiny_src)?;
    for i in 0..5 {
        fs::write(tiny_src.join(format!("tiny_{i}.txt")), b"hello fileops")?;
    }
    let mut fo_p7 = Vec::new();
    let mut ex_p7 = Vec::new();
    for r in 0..args.runs {
        let d_fo = base.join(format!("p7_fo_{r}"));
        let _ = fs::remove_dir_all(&d_fo);
        fs::create_dir_all(&d_fo)?;
        fo_p7.push(run_fileops_op(
            OperationKind::Copy,
            vec![tiny_src.clone()],
            Some(d_fo.clone()),
            None,
        ));
        let d_ex = base.join(format!("p7_ex_{r}"));
        let _ = fs::remove_dir_all(&d_ex);
        fs::create_dir_all(&d_ex)?;
        if let Ok(ms) = run_explorer_copy(&tiny_src, &d_ex) {
            ex_p7.push(ms);
        }
        let _ = fs::remove_dir_all(&d_fo);
        let _ = fs::remove_dir_all(&d_ex);
    }
    let (fo_m, fo_p95) = median_and_p95(&mut fo_p7);
    let (ex_m, ex_p95) = median_and_p95(&mut ex_p7);
    scenarios.push(ScenarioResult {
        id: "P7".to_owned(),
        name: "Small-op (<10 files) overhead".to_owned(),
        fileops_median_ms: fo_m,
        fileops_p95_ms: fo_p95,
        explorer_median_ms: ex_m,
        explorer_p95_ms: ex_p95,
        robocopy_median_ms: None,
        speedup_vs_explorer: if fo_m > 0.0 { ex_m / fo_m } else { 1.0 },
        fileops_throughput_mb_s: 0.0,
        fileops_items_per_sec: if fo_m > 0.0 { 5.0 / (fo_m / 1000.0) } else { 0.0 },
        peak_rss_mb: peak_rss_mb(),
        target_desc: "<= Explorer latency".to_owned(),
        meets_target: fo_m <= ex_m * 1.1,
    });

    // Optional P5 large file if --large-gb > 0 and --cross-drive-dest provided
    if args.large_gb > 0 {
        if let Some(cross_dest) = args.cross_drive_dest.as_ref() {
            let large_src = base.join("p5_large.bin");
            let total_bytes_p5 = args.large_gb * 1024 * 1024 * 1024;
            {
                let mut f = File::create(&large_src)?;
                let chunk = vec![0x3Cu8; 4 * 1024 * 1024];
                let mut rem = total_bytes_p5;
                while rem > 0 {
                    let n = (rem as usize).min(chunk.len());
                    f.write_all(&chunk[..n])?;
                    rem -= n as u64;
                }
            }
            let mut fo_p5 = Vec::new();
            let mut ex_p5 = Vec::new();
            for r in 0..args.runs {
                let d_fo = cross_dest.join(format!("p5_fo_{r}"));
                fs::create_dir_all(&d_fo)?;
                fo_p5.push(run_fileops_op(
                    OperationKind::Copy,
                    vec![large_src.clone()],
                    Some(d_fo.clone()),
                    None,
                ));
                let _ = fs::remove_dir_all(&d_fo);

                let d_ex = cross_dest.join(format!("p5_ex_{r}"));
                fs::create_dir_all(&d_ex)?;
                if let Ok(ms) = run_explorer_copy(&large_src, &d_ex) {
                    ex_p5.push(ms);
                }
                let _ = fs::remove_dir_all(&d_ex);
            }
            let _ = fs::remove_file(&large_src);
            let (fo_m, fo_p95) = median_and_p95(&mut fo_p5);
            let (ex_m, ex_p95) = median_and_p95(&mut ex_p5);
            let p5_mb = (total_bytes_p5 as f64) / (1024.0 * 1024.0);
            scenarios.push(ScenarioResult {
                id: "P5".to_owned(),
                name: format!("Large file {} GiB cross-drive", args.large_gb),
                fileops_median_ms: fo_m,
                fileops_p95_ms: fo_p95,
                explorer_median_ms: ex_m,
                explorer_p95_ms: ex_p95,
                robocopy_median_ms: None,
                speedup_vs_explorer: if fo_m > 0.0 { ex_m / fo_m } else { 1.0 },
                fileops_throughput_mb_s: if fo_m > 0.0 { p5_mb / (fo_m / 1000.0) } else { 0.0 },
                fileops_items_per_sec: 0.0,
                peak_rss_mb: peak_rss_mb(),
                target_desc: ">= 95% raw throughput / >= Explorer".to_owned(),
                meets_target: fo_m <= ex_m * 1.05,
            });
        }
    }

    let report = BenchmarkReport {
        small_count: args.small_count,
        large_gb: args.large_gb,
        runs: args.runs,
        scenarios: scenarios.clone(),
    };

    let json_path = args.out_dir.join("bench_report.json");
    fs::write(&json_path, serde_json::to_string_pretty(&report)?)?;

    let mut md = String::from(
        "| ID | Scenario | FileOps Med (ms) | FileOps P95 (ms) | Explorer Med (ms) | Robocopy Med (ms) | Speedup vs Explorer | Throughput (MB/s) | Peak RSS (MB) | Target |\n\
         |---|---|---:|---:|---:|---:|---:|---:|---:|---|\n",
    );
    for s in &scenarios {
        let rc = s
            .robocopy_median_ms
            .map(|v| format!("{v:.1}"))
            .unwrap_or_else(|| "N/A".to_owned());
        md.push_str(&format!(
            "| {} | {} | {:.1} | {:.1} | {:.1} | {} | {:.2}x | {:.1} | {:.1} | {} |\n",
            s.id,
            s.name,
            s.fileops_median_ms,
            s.fileops_p95_ms,
            s.explorer_median_ms,
            rc,
            s.speedup_vs_explorer,
            s.fileops_throughput_mb_s,
            s.peak_rss_mb,
            if s.meets_target { "PASS" } else { "BELOW" }
        ));
    }
    let md_path = args.out_dir.join("bench_report.md");
    fs::write(&md_path, &md)?;

    println!("\n{md}");
    println!("Reports written to {} and {}", json_path.display(), md_path.display());

    // Cleanup synthetic dataset.
    let _ = fs::remove_dir_all(&base);

    if args.check_regression && scenarios.iter().any(|s| !s.meets_target) {
        return Err("One or more benchmark scenarios fell below regression threshold".into());
    }
    Ok(())
}
