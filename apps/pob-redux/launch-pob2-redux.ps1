<#
.SYNOPSIS
    Launch the canonical pure-Rust PoB Redux PoE2 1.0 desktop UI backed by pob2-core.
.PARAMETER Build
    Optional build file (.xml, .json, or .build) to open on startup.
    Defaults to the newest build file in Documents\Path of Building (PoE2)\Builds\.
#>
param(
    [string]$Build = ""
)

$ErrorActionPreference = "Stop"
$AppRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
$CoreRoot = Split-Path -Parent (Split-Path -Parent $AppRoot)

if ($env:POB2_PACK) {
    $PackPath = $env:POB2_PACK
} else {
    $Pack10 = Join-Path $CoreRoot "packs\poe2-1_0.pack"
    $Pack05 = Join-Path $CoreRoot "packs\poe2-0_5.pack"
    $PackPath = if (Test-Path $Pack10) { $Pack10 } else { $Pack05 }
}
if (-not (Test-Path $PackPath)) {
    throw "PoE2 data pack not found at '$PackPath'. Build it with 'pob2-ggpk' or set POB2_PACK to a valid .pack file."
}
$env:POB2_PACK = (Resolve-Path $PackPath).Path
Remove-Item Env:POB_REDUX_POB_ROOT -ErrorAction SilentlyContinue

if ($Build) {
    if (-not (Test-Path $Build)) {
        throw "Requested build file not found: '$Build'"
    }
    $env:POB_REDUX_OPEN = (Resolve-Path $Build).Path
} else {
    $Docs = [Environment]::GetFolderPath('MyDocuments')
    if (-not $Docs) { $Docs = Join-Path $env:USERPROFILE "Documents" }
    $PobDir = Join-Path $Docs "Path of Building (PoE2)\Builds"
    if (Test-Path $PobDir) {
        $Latest = Get-ChildItem -Path $PobDir -Recurse -File -ErrorAction SilentlyContinue |
            Where-Object { $_.Extension -in '.xml', '.json', '.build' } |
            Sort-Object LastWriteTimeUtc -Descending | Select-Object -First 1
        if ($Latest) { $env:POB_REDUX_OPEN = $Latest.FullName }
    }
}

$Exe = Join-Path $AppRoot "target\release\pob-redux.exe"
if (-not (Test-Path $Exe)) {
    throw "pob-redux.exe not found at '$Exe'. Build frontend & app with: 'bun run build' then 'cargo build --release -p pob-redux'."
}

Write-Host "Launching PoB Redux 1.0 (pure-Rust pob2-core): $Exe"
Write-Host "  POB2_PACK      = $env:POB2_PACK"
Write-Host "  POB_REDUX_OPEN = $env:POB_REDUX_OPEN"
Start-Process -FilePath $Exe -WorkingDirectory $AppRoot
