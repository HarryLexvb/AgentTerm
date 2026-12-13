<#
.SYNOPSIS  Per-user installation of AgentTerm (no administrator rights needed).
.PARAMETER InstallDir      Target directory. Default: %LOCALAPPDATA%\Programs\AgentTerm
.PARAMETER Source          Path of agentterm.exe to install. Defaults to the packaged executable, then ..\target\release\agentterm.exe for source builds.
.PARAMETER AddToPath       Add InstallDir to the *user* PATH.
.PARAMETER DesktopShortcut Create a per-user shortcut that opens AgentTerm in a named Windows Terminal window ('agentterm') so launched agents open as tabs in exactly that window (plain console if wt.exe is missing).
.PARAMETER ShortcutDir     Where the shortcut is created. Default: the current user's Desktop.
.PARAMETER Force           Replace an existing installation without a backup.
Nothing is modified outside InstallDir unless -AddToPath / -DesktopShortcut is given.
#>
[CmdletBinding()]
param(
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Programs\AgentTerm'),
    [string]$Source = '',
    [switch]$AddToPath,
    [switch]$DesktopShortcut,
    [string]$ShortcutDir = [Environment]::GetFolderPath('Desktop'),
    [switch]$Force
)
$ErrorActionPreference = 'Stop'
if (-not $Source) {
    $Source = Join-Path $PSScriptRoot '..\agentterm.exe'
    if (-not (Test-Path -LiteralPath $Source -PathType Leaf)) {
        $Source = Join-Path $PSScriptRoot '..\target\release\agentterm.exe'
    }
}
if (-not (Test-Path -LiteralPath $Source -PathType Leaf)) { throw "agentterm.exe not found at '$Source'. Run 'cargo build --release' first." }
$Source = (Resolve-Path -LiteralPath $Source).Path
$target = Join-Path $InstallDir 'agentterm.exe'

if (Test-Path -LiteralPath $target) {
    $running = Get-Process -Name agentterm -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $target }
    if ($running) { throw "AgentTerm is running from '$target'. Close it and retry." }
    if (-not $Force) {
        $backup = "$target.bak"
        Copy-Item -LiteralPath $target -Destination $backup -Force
        Write-Host "Existing installation backed up to $backup"
    }
}
New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
$tmp = "$target.new"
Copy-Item -LiteralPath $Source -Destination $tmp -Force
Move-Item -LiteralPath $tmp -Destination $target -Force
Write-Host "Installed: $target"

if ($AddToPath) {
    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    $parts = @($userPath -split ';' | Where-Object { $_ })
    if ($parts -notcontains $InstallDir) {
        [Environment]::SetEnvironmentVariable('Path', (($parts + $InstallDir) -join ';'), 'User')
        Write-Host "Added to user PATH (open a new terminal to use 'agentterm')."
    } else { Write-Host 'Already on user PATH.' }
}
if ($DesktopShortcut) {
    $wt = Get-Command wt.exe -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Force -Path $ShortcutDir | Out-Null
    $lnk = Join-Path $ShortcutDir 'AgentTerm.lnk'
    $sh = (New-Object -ComObject WScript.Shell).CreateShortcut($lnk)
    if ($wt) { $sh.TargetPath = $wt.Source; $sh.Arguments = "-w agentterm new-tab --title AgentTerm -- `"$target`" --host-window agentterm" } else { $sh.TargetPath = $target }
    $sh.WorkingDirectory = $env:USERPROFILE
    $sh.Description = 'AgentTerm session manager'
    $sh.Save()
    Write-Host "Shortcut created: $lnk"
}
Write-Host "Done. Run: $target   (or 'agentterm' if PATH was updated)"
