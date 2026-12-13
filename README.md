<div align="center">

# AgentTerm

**Your sessions. Your terminal. One workspace.**

A lightweight, local-first workspace and session manager for Windows Terminal.

[![Windows 11](https://img.shields.io/badge/platform-Windows%2011-0078D4?style=flat-square)](docs/INSTALLATION.md)
[![Rust 2024](https://img.shields.io/badge/built%20with-Rust%202024-DEA584?style=flat-square)](Cargo.toml)
[![MIT License](https://img.shields.io/badge/license-MIT-2EA44F?style=flat-square)](LICENSE)
[![CI](https://github.com/HarryLexvb/AgentTerm/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/HarryLexvb/AgentTerm/actions/workflows/ci.yml)

[Get started](#get-started) · [Documentation](docs/README.md) · [Themes](docs/VISUAL_TOUR.md) · [Contributing](CONTRIBUTING.md)

</div>

AgentTerm brings existing command-line sessions into a searchable local catalog. Find an old conversation, inspect
its context, and reopen the original tool in the correct directory. Stage several sessions into a workspace and
launch them in native tabs or split panes.

It runs as a Rust terminal application. No browser interface, application server, terminal emulator, or background
service is required. External tools keep their own histories, authentication, and runtime behavior.

<!-- screenshot: overview -->

<!-- asset:start -->
![AgentTerm - overview](https://github.com/user-attachments/assets/62f73ac3-81c3-4bf1-88e3-7f6a8fa800ae)
<!-- asset:end -->

> **Release status:** `0.9.0-rc.3` is a release candidate. Windows 11 and Windows Terminal are the verified desktop
> target. This repository does not claim a stable 1.0 release or verified runtime support for every detected tool.

## Why AgentTerm

- **Find sessions across projects.** Search titles, directories, IDs, dates, and indexed message text. Switch between
  global and current-directory scopes, archive filters, and creation/update ordering.
- **Recover context quickly.** Preview bounded, sanitized message history before resuming the original session.
  Supported compressed histories participate in discovery, search, and recovery.
- **Build native workspaces.** Combine ordered sessions from registered integrations, including several sessions of
  one tool. Use side-by-side panes, stacked panes, separate tabs, or a dedicated window.
- **Use the mouse or keyboard.** Context menus, multi-selection, clickable actions, a command palette, and plain-key
  shortcuts share the same action handlers.
- **Keep your preferences.** Save workspaces, favorite sessions and projects, and add local aliases without editing
  the original project directories.
- **Stay local.** Application-owned indexes and metadata remain on disk. AgentTerm has no telemetry, network listener,
  or history-upload feature. Launched tools retain their own network behavior.
- **Choose your interface.** Five built-in themes, color-depth fallbacks, ASCII markers, and layouts that adapt to
  terminal size.

## Get started

**Download for Windows x64:** open [v0.9.0-rc.3 Releases](https://github.com/HarryLexvb/AgentTerm/releases/tag/v0.9.0-rc.3),
download `AgentTerm-0.9.0-rc.3-windows-x86_64.zip` and `SHA256SUMS.txt`, verify the checksum, extract the ZIP and open
`Start-AgentTerm.cmd`. No Rust or compiler installation is needed. Requires Windows 11 and Windows Terminal.
See [Installation](docs/INSTALLATION.md) for verification, command-line download and optional per-user installation.

Install the external command-line tools you intend to use separately. The package is an unsigned release candidate.

**Build from source:** requires a current stable Rust MSVC toolchain and the Visual Studio C++ build tools with Windows SDK.

From the project directory:

```powershell
cargo build --locked --release
.\target\release\agentterm.exe
```

For predictable launches into the same terminal host, use a named Windows Terminal window:

```powershell
wt -w agentterm new-tab --title AgentTerm -- "$PWD\target\release\agentterm.exe" --host-window agentterm
```

Optional per-user installation, without changing PATH or creating shortcuts:

```powershell
.\scripts\install.ps1
```

The installer supports explicit `-AddToPath` and `-DesktopShortcut` options. See [Installation](docs/INSTALLATION.md)
for their effects, updates, and removal. No administrator installation is required.

## A typical workflow

1. Open **History** and search for a title, project, or phrase.
2. Select a session and press `Space` to preview it, or right-click for its available actions.
3. Press `Enter` to resume it in its original directory.
4. For several sessions, use **Add to workspace** or `+` on each one.
5. Open **List** or `W`, review the order, choose a layout, and select **Launch**.

AgentTerm checks missing directories, capabilities, profile compatibility, and known running sessions. It explains
problems instead of silently substituting another conversation. A running session prompts before a duplicate launch.

## Command-line interface

```powershell
agentterm history --plain --limit 20
agentterm search "database migration"
agentterm resume SESSION_ID --dry-run
agentterm workspace list
agentterm workspace open "Backend review" --dry-run
agentterm doctor
```

| Command | Purpose |
|---|---|
| `agentterm` | Open the interactive history interface |
| `history`, `search` | Browse or search the local catalog |
| `resume`, `last`, `new` | Reopen a selected session or start a supported tool |
| `workspace list`, `workspace open` | List and launch saved workspaces |
| `dashboard`, `projects` | Open the dashboard or manage project metadata |
| `refresh`, `doctor` | Refresh histories or inspect installation/index diagnostics |
| `export` | Export visible messages to an explicitly chosen new local file |
| `delete-history`, `quarantine` | Preview guarded history deletion and recoverable restoration |
| `integrations` | Inspect and manage declarative integration approvals |

Use `agentterm --help` or `agentterm COMMAND --help` for exact arguments. See the [User guide](docs/USER_GUIDE.md) for
keyboard shortcuts, selection, workspace controls, and safe cleanup.

## Integrations and compatibility

Real session recovery and native workspace workflows have been tested with **OpenAI Codex CLI** and **Anthropic
Claude Code**. Other built-ins expose only their verified capabilities. A detected executable is not proof that
history, recovery, or every runtime workflow is supported. Gemini CLI and OpenCode adapters have fixture-level
coverage; other entries may be launch-only or detection-only. Custom manifests cannot grant history deletion.

See the [integration capability matrix](docs/INTEGRATIONS.md) and [known limitations](docs/COMPATIBILITY.md).

## Themes

| Theme | Character |
|---|---|
| AgentTerm Dark | High-contrast default dark palette |
| Midnight | Deep blue surfaces and restrained accents |
| Dracula | Dark violet surfaces with bright accents |
| Nord | Cool, muted colors |
| Light | A light background with dark text |

Press `F6` for live preview. `Enter` saves the selection; `Esc` restores the previous theme. For one run:

```powershell
agentterm --theme nord
agentterm --no-color
```

The [visual tour](docs/VISUAL_TOUR.md) describes the themes and screenshot provenance.

## Privacy and recovery

Browsing and indexing read native histories; explicit deletion is a separate workflow with scope preview, safety
guards, confirmation, and optional quarantine. Native tools can change their own metadata when resumed.

The index can contain conversation text. Enable `metadata_only` to avoid indexing message bodies, and sanitize any
exports or diagnostics before sharing them. Quarantine is not an independent backup or a forensic erasure feature.
Read the [security policy](SECURITY.md) and [configuration guide](docs/CONFIGURATION.md).

## Architecture and stack

Rust 2024 powers the application. Ratatui provides rendering and terminal input through its Crossterm backend;
SQLite/FTS5 stores the searchable catalog; Notify supplies file events; Clap handles commands; Serde and TOML handle
structured configuration; Ruzstd streams compressed histories. Windows Terminal provides native tabs and panes.

Adapters own external formats and capabilities. The UI orchestrates typed actions; indexing and launch work happen
outside the render path. Derived search data is separated from user preferences. See [Architecture](docs/ARCHITECTURE.md)
for the module map, process model, persistence boundaries, and design tradeoffs.

## Development

```powershell
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-features
cargo build --locked --release
```

The test infrastructure includes isolated synthetic histories, ConPTY interaction checks, and native Windows Terminal
probes with harmless stand-ins. Desktop probes are distinct from hosted CI and real-tool verification.

See [Development](docs/DEVELOPMENT.md), [Contributing](CONTRIBUTING.md), and the [Changelog](CHANGELOG.md).

## Author and license

Created and maintained by [Harold Alejandro Villanueva Borda](https://github.com/HarryLexvb).

AgentTerm is licensed under the [MIT License](LICENSE). Third-party components retain their original licenses;
distributions must include [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt).
