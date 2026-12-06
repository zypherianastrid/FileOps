$ErrorActionPreference = "Stop"

Push-Location "$PSScriptRoot\.."
try {
    Write-Host "[1/3] Running cargo clippy..."
    cargo clippy --workspace --all-targets -- -D warnings
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    Write-Host "[2/3] Running cargo test..."
    cargo test --workspace
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    Write-Host "[3/3] Running TypeScript check..."
    Push-Location "ui"
    try {
        npm run lint
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    } finally {
        Pop-Location
    }
} finally {
    Pop-Location
}

Write-Host "All checks passed."
