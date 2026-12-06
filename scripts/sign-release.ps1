param(
    [Parameter(Mandatory = $false)]
    [string]$ReleaseDir = "$PSScriptRoot\..\dist\release",
    [string]$PfxPath = $env:FILEOPS_SIGN_PFX,
    [string]$PfxPassword = $env:FILEOPS_SIGN_PASSWORD,
    [string]$Thumbprint = $env:FILEOPS_SIGN_THUMBPRINT,
    [string]$TimestampUrl = "http://timestamp.digicert.com"
)

$ErrorActionPreference = "Stop"

$signtool = Get-Command signtool.exe -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source
if (-not $signtool) {
    $kits = "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\signtool.exe"
    $signtool = Get-ChildItem $kits -ErrorAction SilentlyContinue | Sort-Object FullName -Descending | Select-Object -First 1 -ExpandProperty FullName
}
if (-not $signtool) {
    throw "signtool.exe not found. Install Windows 10/11 SDK."
}

$targets = @(
    "$ReleaseDir\fileops-service.exe",
    "$ReleaseDir\fileops-ui.exe",
    "$ReleaseDir\fileops-installer.exe",
    "$ReleaseDir\fileops_shellext.dll",
    "$ReleaseDir\fileops_hook.dll",
    "$ReleaseDir\FileOps-Setup-0.1.1-x64.exe"
) | Where-Object { Test-Path $_ }

if (-not $PfxPath -and -not $Thumbprint) {
    throw "Provide -PfxPath (or FILEOPS_SIGN_PFX) or -Thumbprint (or FILEOPS_SIGN_THUMBPRINT)."
}

foreach ($file in $targets) {
    Write-Host "Signing $file..."
    if ($PfxPath) {
        & $signtool sign /fd SHA256 /tr $TimestampUrl /td SHA256 /f $PfxPath /p $PfxPassword $file
    } else {
        & $signtool sign /fd SHA256 /tr $TimestampUrl /td SHA256 /sha1 $Thumbprint $file
    }
    if ($LASTEXITCODE -ne 0) {
        throw "signtool failed for $file (exit $LASTEXITCODE)"
    }
}

Write-Host "All release artifacts signed successfully."
