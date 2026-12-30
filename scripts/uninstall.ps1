<#
.SYNOPSIS  Removes AgentTerm. Codex and Claude Code conversations are never touched.
.PARAMETER InstallDir     Installation directory. Default: %LOCALAPPDATA%\Programs\AgentTerm
.PARAMETER RemoveFromPath Remove InstallDir from the user PATH.
.PARAMETER RemoveShortcut Remove the shortcut created by install.ps1 -DesktopShortcut.
.PARAMETER ShortcutDir    Folder holding the shortcut. Default: the current user's Desktop.
.PARAMETER RemoveUserData Also delete AgentTerm's index, aliases/favorites and config (asks to confirm unless -Yes).
#>
[CmdletBinding()]
param(
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Programs\AgentTerm'),
    [switch]$RemoveFromPath,
    [switch]$RemoveShortcut,
    [string]$ShortcutDir = [Environment]::GetFolderPath('Desktop'),
    [switch]$RemoveUserData,
    [switch]$Yes
)
$ErrorActionPreference = 'Stop'
$target = Join-Path $InstallDir 'agentterm.exe'
$running = Get-Process -Name agentterm -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $target }
if ($running) { throw "AgentTerm is running from '$target'. Close it and retry." }

foreach ($f in @($target, "$target.bak", "$target.new")) { if (Test-Path -LiteralPath $f) { Remove-Item -LiteralPath $f -Force; Write-Host "Removed $f" } }
if ((Test-Path -LiteralPath $InstallDir) -and -not (Get-ChildItem -LiteralPath $InstallDir -Force)) { Remove-Item -LiteralPath $InstallDir -Force }

if ($RemoveFromPath) {
    $parts = @([Environment]::GetEnvironmentVariable('Path', 'User') -split ';' | Where-Object { $_ -and $_ -ne $InstallDir })
    [Environment]::SetEnvironmentVariable('Path', ($parts -join ';'), 'User')
    Write-Host 'Removed from user PATH.'
}
if ($RemoveShortcut) {
    $lnk = Join-Path $ShortcutDir 'AgentTerm.lnk'
    if (Test-Path -LiteralPath $lnk) { Remove-Item -LiteralPath $lnk -Force; Write-Host 'Removed shortcut.' }
}
if ($RemoveUserData) {
    $dirs = @((Join-Path $env:LOCALAPPDATA 'agentterm'), (Join-Path $env:APPDATA 'agentterm')) | Where-Object { Test-Path -LiteralPath $_ }
    if ($dirs) {
        Write-Host "This permanently deletes AgentTerm data (aliases, favorites, saved workspaces, launch registry, index, config):`n  $($dirs -join "`n  ")"
        $ok = $Yes
        if (-not $ok) { $ok = (Read-Host 'Type YES to confirm') -ceq 'YES' }
        if ($ok) { $dirs | ForEach-Object { Remove-Item -LiteralPath $_ -Recurse -Force; Write-Host "Deleted $_" } } else { Write-Host 'User data kept.' }
    }
} else { Write-Host 'User data (aliases, favorites, saved workspaces, launch registry, index, config) was kept. Use -RemoveUserData to delete it.' }
Write-Host 'Your Codex and Claude Code conversations were not modified.'
