param(
    [Parameter(Mandatory = $true)]
    [string]$BenchCommand,
    [string]$OutEtl = "fileops_trace.etl"
)

$ErrorActionPreference = "Stop"

Write-Host "Starting ETW recording (FileIO, DiskIO, CPU) -> $OutEtl"
wpr.exe -start GeneralProfile -start FileIO -start DiskIO
try {
    Invoke-Expression $BenchCommand
} finally {
    Write-Host "Stopping ETW recording..."
    wpr.exe -stop $OutEtl "FileOps Benchmark ETW Trace"
    Write-Host "Saved ETW trace to $OutEtl. Open with Windows Performance Analyzer (wpa.exe) to inspect IRP_MJ_CREATE/WdFilter.sys/IOCP wait stacks."
}
