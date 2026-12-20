# Automated Build & Zero-Cache Cleanup Script for DockNotes
# Compiles the optimized release binary, copies `docknotes.exe` to the project root,
# wipes the entire `target/` build cache (~900+ MB) and temporary files, and launches `docknotes.exe`.

$ErrorActionPreference = "Stop"
Set-Location $PSScriptRoot

Write-Host "[1/4] Stopping any running DockNotes instance..." -ForegroundColor Cyan
Stop-Process -Name "docknotes" -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 250

Write-Host "[2/4] Building optimized release binary..." -ForegroundColor Cyan
cargo build --release
if ($LASTEXITCODE -ne 0) {
    throw "cargo build --release failed with exit code $LASTEXITCODE"
}

$builtExe = Join-Path $PSScriptRoot "target\release\docknotes.exe"
$rootExe  = Join-Path $PSScriptRoot "docknotes.exe"
Copy-Item -Path $builtExe -Destination $rootExe -Force

Write-Host "[3/4] Cleaning Cargo build cache (target/) and temporary artifacts..." -ForegroundColor Cyan
cargo clean
if (Test-Path (Join-Path $PSScriptRoot "target")) {
    Remove-Item -Path (Join-Path $PSScriptRoot "target") -Recurse -Force -ErrorAction SilentlyContinue
}
Remove-Item -Path (Join-Path $PSScriptRoot "*.pdb") -Force -ErrorAction SilentlyContinue
Remove-Item -Path (Join-Path $PSScriptRoot "*.old.exe") -Force -ErrorAction SilentlyContinue

$sizeMb = [math]::Round((Get-Item $rootExe).Length / 1MB, 2)
Write-Host "[4/4] Done! docknotes.exe ($sizeMb MB) ready with 0 MB of build cache left behind." -ForegroundColor Green

Start-Process -FilePath $rootExe
