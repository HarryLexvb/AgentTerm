# Installation

## Supported environment

- Windows 11 with Windows Terminal available as `wt.exe`.
- A current stable Rust toolchain targeting `x86_64-pc-windows-msvc` for source builds.
- Visual Studio C++ build tools and a Windows SDK for the MSVC linker.
- Separately installed command-line integrations for the sessions you want to launch.

Linux and macOS are not verified release targets. AgentTerm does not install external integrations or configure their
accounts. The current package is `0.9.0-rc.3`, a release candidate; do not assume an unlisted binary release exists.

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

Close the installed AgentTerm executable, build the desired version and run the installer again. The installer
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
