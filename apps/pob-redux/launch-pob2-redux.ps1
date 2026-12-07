<#
.SYNOPSIS
    Launch the pure-Rust (zero-LuaJIT) PoB Redux PoE2 desktop testing UI backed by pob2-core.
.PARAMETER Build
    Optional build file (.xml, .json, or .build) to open on startup. Defaults to moonlaif if present.
.PARAMETER Release
    Use the release binary if built, else falls back to debug.
#>
param(
    [string]$Build = "",
    [switch]$Release
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
$CoreRoot = Split-Path -Parent (Split-Path -Parent $RepoRoot)
$PackPath = Join-Path $CoreRoot "packs\poe2-0_5.pack"

$env:POB_REDUX_GAME = "poe2"
if ($env:POB2_PACK) {
    $PackPath = $env:POB2_PACK
}
if (-not (Test-Path $PackPath)) {
    throw "PoE2 data pack not found at $PackPath. Download it from repo root with:`n  python tools/get-pack.py`n(or build from a local PoE2 install with: cargo run --release -p pob2-ggpk -- build-pack)"
}
$env:POB2_PACK = $PackPath
Remove-Item Env:POB_REDUX_POB_ROOT -ErrorAction SilentlyContinue

if ($Build -and (Test-Path $Build)) {
    $env:POB_REDUX_OPEN = (Resolve-Path $Build).Path
} else {
    $DefaultBuild = Join-Path $CoreRoot "fixtures\moonlaif.char.json"
    $DefaultXml = Join-Path $CoreRoot "fixtures\archetypes\01_warrior_melee_2h.xml"
    if (Test-Path $DefaultBuild) {
        $env:POB_REDUX_OPEN = $DefaultBuild
    } elseif (Test-Path $DefaultXml) {
        $env:POB_REDUX_OPEN = $DefaultXml
    }
}

$ReleaseExe = Join-Path $RepoRoot "target\release\pob-redux.exe"
$DebugExe = Join-Path $RepoRoot "target\debug\pob-redux.exe"

$Exe = if ($Release) {
    if (Test-Path $ReleaseExe) { $ReleaseExe } else { throw "Release binary not found at $ReleaseExe. Run 'cargo build -p pob-redux --release' first." }
} elseif ((Test-Path $ReleaseExe) -and (Test-Path $DebugExe)) {
    if ((Get-Item $ReleaseExe).LastWriteTimeUtc -ge (Get-Item $DebugExe).LastWriteTimeUtc) { $ReleaseExe } else { $DebugExe }
} elseif (Test-Path $ReleaseExe) {
    $ReleaseExe
} elseif (Test-Path $DebugExe) {
    $DebugExe
} else {
    throw "pob-redux.exe not found in target\release or target\debug. Run 'cargo build -p pob-redux' first."
}

Write-Host "Launching PoB Redux (zero-LuaJIT pob2-core): $Exe"
Write-Host "  POB2_PACK      = $env:POB2_PACK"
Write-Host "  POB_REDUX_OPEN = $env:POB_REDUX_OPEN"
Start-Process -FilePath $Exe -WorkingDirectory $RepoRoot
