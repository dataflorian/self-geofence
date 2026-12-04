<#
.SYNOPSIS
    Builds and tests self-geofence.exe (Rust). Static C runtime (.cargo\config.toml); local paths stripped from the binary.
    Run in a normal (non-elevated) window.
#>
[CmdletBinding()]
param([switch]$SkipTests)

$ErrorActionPreference = 'Stop'
$cargo = (Get-Command cargo.exe -ErrorAction SilentlyContinue).Source
if (-not $cargo) { $cargo = Join-Path $env:USERPROFILE ".cargo\bin\cargo.exe" }
if (-not (Test-Path -LiteralPath $cargo)) { throw "cargo not found: install Rust (rustup) first." }
# Encoded flags (0x1F-separated) survive the spaces in the folder path; they replace config.toml's rustflags, so crt-static is repeated
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE ".cargo" }
$env:CARGO_ENCODED_RUSTFLAGS = @("-C", "target-feature=+crt-static", "--remap-path-prefix=$cargoHome=cargo", "--remap-path-prefix=$PSScriptRoot=geofence") -join [char]0x1F
Push-Location $PSScriptRoot
try {
    if (-not $SkipTests) {
        & $cargo test
        if ($LASTEXITCODE -ne 0) { throw "cargo test failed" }
    }
    & $cargo build --release
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
    foreach ($name in "self-geofence-setup.exe", "self-geofence.exe") {
        $exe = Join-Path $PSScriptRoot "target\release\$name"
        $text = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($exe))
        if ($text.Contains($env:USERPROFILE) -or $text -match 'VCRUNTIME140') { throw "$name still holds a local path or needs VCRUNTIME140" }
        Write-Host "Built $exe ($([math]::Round((Get-Item $exe).Length / 1KB)) KB, no local paths, static CRT)." -ForegroundColor Green
    }
} finally { Pop-Location; Remove-Item Env:CARGO_ENCODED_RUSTFLAGS -ErrorAction SilentlyContinue }
