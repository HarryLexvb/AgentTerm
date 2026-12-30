<#
.SYNOPSIS Build a Windows x64 portable ZIP and SHA-256 file. Does not upload or install anything.
#>
[CmdletBinding()]
param([string]$OutputDir = '')
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
if (-not $OutputDir) { $OutputDir = Join-Path $root 'artifacts/releases' }
$OutputDir = [IO.Path]::GetFullPath($OutputDir)
$metadata = Get-Content -LiteralPath (Join-Path $root 'Cargo.toml') -Raw
$version = [regex]::Match($metadata, '(?m)^version\s*=\s*"([^"]+)"').Groups[1].Value
if (-not $version) { throw 'Package version not found' }
$name = "AgentTerm-$version-windows-x86_64"
$stage = Join-Path $OutputDir $name
$zip = "$stage.zip"
if ((Test-Path -LiteralPath $stage) -or (Test-Path -LiteralPath $zip)) { throw 'Choose a fresh output directory; existing packages are never overwritten.' }
Push-Location $root
$previousFlags = $env:RUSTFLAGS
try {
    # Embed the MSVC runtime so a clean machine needs no separate redistributable.
    $env:RUSTFLAGS = "$previousFlags -C target-feature=+crt-static".Trim()
    & cargo build --locked --release --target x86_64-pc-windows-msvc
    if ($LASTEXITCODE -ne 0) { throw 'Release build failed' }
    $exe = Join-Path $root 'target/x86_64-pc-windows-msvc/release/agentterm.exe'
    $actual = & $exe --version
    if ($LASTEXITCODE -ne 0 -or "$actual".Trim() -ne "agentterm $version") { throw "Unexpected executable version: $actual" }
    New-Item -ItemType Directory -Path (Join-Path $stage 'scripts') -Force | Out-Null
    Copy-Item -LiteralPath $exe -Destination (Join-Path $stage 'agentterm.exe')
    foreach ($file in @('LICENSE', 'THIRD_PARTY_NOTICES.txt')) {
        Copy-Item -LiteralPath (Join-Path $root $file) -Destination $stage
    }
    foreach ($file in @('install.ps1', 'uninstall.ps1')) {
        Copy-Item -LiteralPath (Join-Path $PSScriptRoot $file) -Destination (Join-Path $stage 'scripts')
    }
    @'
@echo off
where wt.exe >nul 2>nul
if errorlevel 1 (
  echo Windows Terminal is required. Install it, then try again.
  pause
  exit /b 1
)
wt.exe -w agentterm new-tab --title AgentTerm -- "%~dp0agentterm.exe" --host-window agentterm
'@ | Set-Content -LiteralPath (Join-Path $stage 'Start-AgentTerm.cmd') -Encoding ascii
    @"
AgentTerm $version - Windows x64
Copyright (c) 2026 Harold Alejandro Villanueva Borda. MIT licensed.

Requirements: Windows 11 x64 and Windows Terminal (wt.exe).
Rust, Git and C++ build tools are NOT needed to use this binary.
Install your desired command-line integrations separately.

1. Extract the ENTIRE ZIP into a folder you own.
2. Open Start-AgentTerm.cmd, or run it from Windows Terminal.
3. Keep this folder while using the portable executable.

Optional per-user install (no administrator rights needed), from this folder:
  .\scripts\install.ps1
Default destination: %LOCALAPPDATA%\Programs\AgentTerm.
To launch the installed copy:
  wt -w agentterm new-tab --title AgentTerm -- "`$env:LOCALAPPDATA\Programs\AgentTerm\agentterm.exe" --host-window agentterm
The installer does not change PATH or create shortcuts unless explicitly requested.
If PowerShell blocks a downloaded script, review it and follow your organization's
policy. Portable launch does not require running a PowerShell script.

Updating: close AgentTerm, extract the new package and run its installer again.
Configuration and local data are separate from the executable folder.
Removing a portable copy: remove its extracted folder; user data remains.
Removing an installed copy: .\scripts\uninstall.ps1 (keeps user data by default).

This is an unsigned release candidate, not the stable 1.0 release.
Windows may show a publisher/reputation warning for downloaded unsigned files.
Verify the ZIP against the separate SHA256SUMS.txt before extracting it.
SHA-256 verifies file integrity, not publisher identity or code signing.

Documentation: https://github.com/HarryLexvb/AgentTerm/blob/main/docs/README.md
Source and issues: https://github.com/HarryLexvb/AgentTerm
"@ | Set-Content -LiteralPath (Join-Path $stage 'README.txt') -Encoding utf8
    Compress-Archive -LiteralPath $stage -DestinationPath $zip -CompressionLevel Optimal
    $hash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant()
    "$hash  $name.zip" | Set-Content -LiteralPath (Join-Path $OutputDir 'SHA256SUMS.txt') -Encoding ascii
    Write-Host "Created: $zip"
    Write-Host "SHA256: $hash"
} finally {
    $env:RUSTFLAGS = $previousFlags
    Pop-Location
}
