@echo off
setlocal enabledelayedexpansion

set "ROOT=%~dp0"
if "%ROOT:~-1%"=="\" set "ROOT=%ROOT:~0,-1%"

echo ==================================================
echo   FileOps 64-bit Installer Builder
echo ==================================================

echo [1/4] Building Frontend UI (TypeScript + Vite)...
pushd "%ROOT%\ui"
call npm ci
if errorlevel 1 goto :fail
call npm run build
if errorlevel 1 goto :fail
popd

echo [2/4] Building 64-bit Rust Workspace (Release)...
pushd "%ROOT%"
cargo build --workspace --release --target x86_64-pc-windows-msvc
if errorlevel 1 goto :fail
popd

echo [3/4] Staging 64-bit binaries to dist\release...
set "REL_TARGET=%ROOT%\target\x86_64-pc-windows-msvc\release"
set "OUT_DIR=%ROOT%\dist\release"
if not exist "%OUT_DIR%" mkdir "%OUT_DIR%"

for %%F in (
    fileops-service.exe
    fileops-ui.exe
    fileops-installer.exe
    fileops-bench.exe
    fileops_shellext.dll
) do (
    if not exist "%REL_TARGET%\%%F" (
        echo ERROR: Missing release artifact "%REL_TARGET%\%%F"
        goto :fail
    )
    copy /Y "%REL_TARGET%\%%F" "%OUT_DIR%\%%F" >nul
)
copy /Y "%ROOT%\packaging\sparse\AppxManifest.xml" "%OUT_DIR%\AppxManifest.xml" >nul
copy /Y "%ROOT%\ui\src-tauri\icons\icon.ico" "%OUT_DIR%\icon.ico" >nul
if not exist "%OUT_DIR%\Assets" mkdir "%OUT_DIR%\Assets"
copy /Y "%ROOT%\packaging\sparse\Assets\*" "%OUT_DIR%\Assets\" >nul

echo [4/4] Building 64-bit NSIS Installer (.exe)...
set "MAKENSIS="
where makensis.exe >nul 2>&1 && for /f "delims=" %%I in ('where makensis.exe') do set "MAKENSIS=%%I"
if "%MAKENSIS%"=="" if exist "%ProgramFiles(x86)%\NSIS\makensis.exe" set "MAKENSIS=%ProgramFiles(x86)%\NSIS\makensis.exe"
if "%MAKENSIS%"=="" if exist "%ProgramFiles%\NSIS\makensis.exe" set "MAKENSIS=%ProgramFiles%\NSIS\makensis.exe"

if "%MAKENSIS%"=="" (
    echo ERROR: makensis.exe ^(NSIS^) tidak ditemukan.
    echo Silakan install NSIS terlebih dahulu ^(misal: winget install NSIS.NSIS^) lalu jalankan ulang script ini.
    exit /b 1
)

"%MAKENSIS%" "%ROOT%\packaging\nsis\fileops.nsi"
if errorlevel 1 goto :fail

echo.
echo SUKSES! Installer 64-bit dibuat di:
echo   %OUT_DIR%\FileOps-Setup-0.1.2-x64.exe
exit /b 0

:fail
echo.
echo BUILD GAGAL dengan kode error %errorlevel%.
exit /b 1
