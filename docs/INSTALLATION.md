# Installation

## Supported environment

- Windows 11 with Windows Terminal available as `wt.exe`.
- Windows x64 for the prebuilt package. ARM64 and x86 binaries are not provided.
- For source builds only: a stable Rust MSVC toolchain, Visual Studio C++ build tools and Windows SDK.
- Separately installed command-line integrations for the sessions you want to launch.

Linux and macOS are not verified release targets. AgentTerm does not install external integrations or configure their
accounts. The current package is `0.9.0-rc.3`, a release candidate.

## Download and run (no compilation)

Open [v0.9.0-rc.3](https://github.com/HarryLexvb/AgentTerm/releases/tag/v0.9.0-rc.3) and download
`AgentTerm-0.9.0-rc.3-windows-x86_64.zip` and `SHA256SUMS.txt` from **Assets**. The automatically generated
**Source code** archives are for developers, not the prebuilt application.

Compare this command's result with the checksum file:

```powershell
Get-FileHash .\AgentTerm-0.9.0-rc.3-windows-x86_64.zip -Algorithm SHA256
```

Extract the entire ZIP into a folder you own, then open `Start-AgentTerm.cmd`. Windows Terminal is required;
Rust, Git and C++ build tools are not needed. This launcher opens a named terminal host without changing PATH,
terminal settings or creating shortcuts. The package is portable, but configuration and indexes still use the
normal per-user data directories.

The release executable and scripts are unsigned. Windows may display a publisher or reputation warning.
Checksums verify integrity, not publisher identity. Follow your organization's policy for downloaded applications.

Alternatively, download using PowerShell (then verify, extract and launch):

```powershell
$release = 'https://github.com/HarryLexvb/AgentTerm/releases/download/v0.9.0-rc.3'
Invoke-WebRequest "$release/AgentTerm-0.9.0-rc.3-windows-x86_64.zip" -OutFile '.\AgentTerm-0.9.0-rc.3-windows-x86_64.zip'
Invoke-WebRequest "$release/SHA256SUMS.txt" -OutFile '.\SHA256SUMS.txt'
```

WinGet, Scoop and Chocolatey packages are not currently published.

## Build and run

```powershell
cargo build --locked --release
.\target\release\agentterm.exe --version
.\target\release\agentterm.exe
```

Use a named Windows Terminal host when you want launches to join that exact window:

```powershell
wt -w agentterm new-tab --title AgentTerm -- "$PWD\target\release\agentterm.exe" --host-window agentterm
```

The hidden host argument identifies the intended window; AgentTerm does not modify Windows Terminal's settings or
guess an unrelated window by its title.

## Optional per-user installation

```powershell
.\scripts\install.ps1
```

Default destination: `%LOCALAPPDATA%\Programs\AgentTerm`. This copies the executable; it does not change PATH or create
a shortcut unless you request those options:

```powershell
.\scripts\install.ps1 -AddToPath -DesktopShortcut
```

`-AddToPath` edits the **user** PATH. `-DesktopShortcut` creates a shortcut that opens a named Windows Terminal host
when available. Open a new shell after a PATH change. Review `Get-Help .\scripts\install.ps1` and the script parameters
for custom installation/source/shortcut directories.

## Update

Close the installed AgentTerm executable, download and extract the desired package (or build it), and run its installer again. The installer
preserves a backup unless you explicitly choose its replacement option. Configuration and local data are separate
from the executable; updating the binary is not a history cleanup operation.

## Remove

```powershell
.\scripts\uninstall.ps1
```

This removes the installed executable while keeping user data. Optional `-RemoveFromPath` and `-RemoveShortcut`
reverse those explicitly requested installation changes. `-RemoveUserData` additionally deletes AgentTerm's local
configuration, index, metadata and recovery data after confirmation. Do not use it when you need saved preferences or
quarantined histories. The external tools' native conversations are outside the uninstall scope.

## Troubleshooting

| Symptom | Check |
|---|---|
| Linker not found | Install the MSVC C++ build tools and Windows SDK |
| Native pane launch unavailable | Confirm `wt.exe` exists and run in the named host |
| Integration missing | Check its executable path in Agents, then Refresh Agents |
| No histories | Confirm the integration's history root/profile and Refresh History |
| No colors | Check `NO_COLOR`, explicit color mode and the terminal's capabilities |
| Session cannot resume | Inspect missing-directory/profile/account/capability explanations |
| Bulk cleanup blocked | Close the affected native tools yourself; the application never terminates them |

`agentterm doctor` reports paths, versions, discovery and index state. Review output for private paths before sharing
it. See [Configuration](CONFIGURATION.md) and [Compatibility](COMPATIBILITY.md).
