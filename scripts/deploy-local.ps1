<#
.SYNOPSIS
    Safe 1-command build, swap, verify, and relaunch script for local pure-Rust `pob2-core` + `pob-redux`.

.DESCRIPTION
    Eliminates the three failure modes of manual local deploys on Windows:
      1. Stops any running `pob-redux.exe` BEFORE linking so Cargo never fails with `os error 5` after a 5-min LTO link.
      2. Mirrors `pob-redux.exe` to BOTH `apps\pob-redux\target\release\pob-redux.exe` AND
         `$env:LOCALAPPDATA\PoB Redux\pob-redux.exe` so Start Menu / Windows Search never runs a stale binary.
      3. Relaunches `pob-redux.exe` with the active build XML as its startup arg so it opens the disk file
         directly instead of a stale WebView2 `localStorage` autosave.

.EXAMPLE
    .\scripts\deploy-local.ps1 -Cli -App -Launch
    .\scripts\deploy-local.ps1 -SwapOnly -Launch
#>
[CmdletBinding()]
param(
    [switch]$Cli,
    [switch]$Frontend,
    [switch]$App,
    [switch]$SwapOnly,
    [switch]$Test,
    [switch]$Launch,
    [string]$BuildXml = ""
)

$ErrorActionPreference = "Stop"
if (-not $BuildXml) {
    $BuildsDir = Join-Path $env:USERPROFILE "Documents\Path of Building (PoE2)\Builds"
    if (Test-Path $BuildsDir) {
        $Latest = Get-ChildItem -Path $BuildsDir -Filter "*.xml" -ErrorAction SilentlyContinue | Sort-Object LastWriteTime -Descending | Select-Object -First 1
        if ($Latest) { $BuildXml = $Latest.FullName }
    }
}
$RepoRoot = Split-Path -Parent $PSScriptRoot
$ReduxDir = Join-Path $RepoRoot "apps\pob-redux"
$DepsExe = Join-Path $ReduxDir "target\release\deps\pob_redux.exe"
$ReleaseExe = Join-Path $ReduxDir "target\release\pob-redux.exe"
$InstalledExe = Join-Path $env:LOCALAPPDATA "PoB Redux\pob-redux.exe"
$Pob2Exe = Join-Path $RepoRoot "target\release\pob2.exe"
$Pack10 = Join-Path $RepoRoot "packs\poe2-1_0.pack"

if (-not ($Cli -or $Frontend -or $App -or $SwapOnly -or $Test -or $Launch)) {
    $Cli = $true
    $App = $true
}

if ($Cli) {
    Write-Host "[1] Building pob2.exe (release)..." -ForegroundColor Cyan
    cargo build --release --manifest-path (Join-Path $RepoRoot "Cargo.toml") -p pob2-cli
    if ($LASTEXITCODE -ne 0) { throw "pob2-cli build failed" }
    Write-Host "    Running pob2.exe --selftest on poe2-1_0.pack..." -ForegroundColor DarkCyan
    & $Pob2Exe --selftest --pack $Pack10
    if ($LASTEXITCODE -ne 0) { throw "pob2.exe --selftest failed" }
}

if ($Frontend) {
    Write-Host "[2] Type-checking & building PoB Redux Svelte frontend..." -ForegroundColor Cyan
    Push-Location $ReduxDir
    try {
        bun run check
        if ($LASTEXITCODE -ne 0) { throw "bun run check failed" }
        bun run build
        if ($LASTEXITCODE -ne 0) { throw "bun run build failed" }
    } finally {
        Pop-Location
    }
}

if ($Test) {
    Write-Host "[3] Running pob-engine release tests..." -ForegroundColor Cyan
    cargo test --release --manifest-path (Join-Path $ReduxDir "Cargo.toml") -p pob-engine -- --test-threads=1
    if ($LASTEXITCODE -ne 0) { throw "pob-engine tests failed" }
}

if ($App -or $SwapOnly) {
    $running = Get-Process -Name "pob-redux" -ErrorAction SilentlyContinue
    if ($running) {
        Write-Host "[4] Stopping running pob-redux.exe (PID: $($running.Id -join ', ')) before binary swap..." -ForegroundColor Yellow
        $running | Stop-Process -Force
        Start-Sleep -Milliseconds 600
    }

    if ($App) {
        Write-Host "[5] Building pure-Rust pob-redux.exe (release)..." -ForegroundColor Cyan
        cargo build --release --manifest-path (Join-Path $ReduxDir "Cargo.toml") -p pob-redux
        if ($LASTEXITCODE -ne 0) { throw "pob-redux build failed" }
    } elseif ($SwapOnly) {
        if (-not (Test-Path $DepsExe)) { throw "No built binary at $DepsExe" }
        Copy-Item $DepsExe $ReleaseExe -Force
    }

    if (Test-Path (Split-Path -Parent $InstalledExe)) {
        Copy-Item $ReleaseExe $InstalledExe -Force
        Write-Host "    Mirrored -> $InstalledExe" -ForegroundColor Green
    }
    $fi = Get-Item $ReleaseExe
    Write-Host "    Deployed: $($fi.FullName) ($($fi.Length) bytes, $($fi.LastWriteTime))" -ForegroundColor Green
}

if ($Launch) {
    if (-not (Test-Path $ReleaseExe)) { throw "Missing $ReleaseExe" }
    if ($BuildXml -and (Test-Path $BuildXml)) {
        Write-Host "[6] Launching PoB Redux directly on $BuildXml..." -ForegroundColor Cyan
        Start-Process -FilePath $ReleaseExe -WorkingDirectory $RepoRoot -ArgumentList ('"' + $BuildXml + '"')
    } else {
        Write-Host "[6] Launching PoB Redux..." -ForegroundColor Cyan
        Start-Process -FilePath $ReleaseExe -WorkingDirectory $RepoRoot
    }
}
