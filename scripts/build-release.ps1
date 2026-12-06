$ErrorActionPreference = "Stop"

$Root = Resolve-Path "$PSScriptRoot\.."
$ReleaseTarget = "$Root\target\x86_64-pc-windows-msvc\release"
$OutDir = "$Root\dist\release"

Write-Host "[1/4] Building UI frontend..."
Push-Location "$Root\ui"
try {
    npm ci
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    npm run build
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
} finally {
    Pop-Location
}

Write-Host "[2/4] Building Rust workspace (release)..."
Push-Location $Root
try {
    cargo build --workspace --release
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
} finally {
    Pop-Location
}

Write-Host "[3/4] Staging release artifacts -> $OutDir..."
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$artifacts = @(
    "fileops-service.exe",
    "fileops-ui.exe",
    "fileops-installer.exe",
    "fileops-bench.exe",
    "fileops_shellext.dll",
    "fileops_hook.dll"
)
foreach ($a in $artifacts) {
    $src = Join-Path $ReleaseTarget $a
    if (Test-Path $src) {
        Copy-Item $src (Join-Path $OutDir $a) -Force
    }
}
Copy-Item "$Root\packaging\sparse\AppxManifest.xml" (Join-Path $OutDir "AppxManifest.xml") -Force
Copy-Item "$Root\ui\src-tauri\icons\icon.ico" (Join-Path $OutDir "icon.ico") -Force
New-Item -ItemType Directory -Force -Path (Join-Path $OutDir "Assets") | Out-Null
Copy-Item "$Root\packaging\sparse\Assets\*" (Join-Path $OutDir "Assets") -Force

Write-Host "[4/4] Building NSIS installer (if makensis is installed)..."
$makensis = Get-Command makensis.exe -ErrorAction SilentlyContinue
if ($makensis) {
    & $makensis.Source "$Root\packaging\nsis\fileops.nsi"
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
} else {
    Write-Warning "makensis.exe not found; skipped .exe installer compilation. Staged binaries are in $OutDir."
}

Write-Host "Release build completed."
