# Configuration

AgentTerm reads optional TOML configuration. Missing settings use defaults; unknown fields and invalid values are
reported rather than silently written over. The Settings dialog edits supported values while preserving comments.

## Locations

| Data | Default Windows location |
|---|---|
| Configuration | `%APPDATA%\agentterm\config.toml` |
| Search index and local metadata | `%LOCALAPPDATA%\agentterm` |

Set `AGENTTERM_HOME` for an isolated configuration and data directory. This is useful for demos and development; it
does not relocate the external tools' own histories. Each integration has a separate storage-root setting and may
also honor its native environment variable.

## Common settings

```toml
metadata_only = false

[ui]
theme = "agentterm-dark"
color_mode = "auto"
show_icons = true
startup_view = "history"
enter_opens = "resume"

[sync]
live = true
debounce_ms = 600

[terminal]
destination = "tab"
arrangement = "panes"
split_percent = 50
host_splits = false

[projects]
recent_limit = 20
```

| Setting | Values and behavior |
|---|---|
| `metadata_only` | `true` avoids storing searchable message bodies; metadata such as titles remains |
| `ui.theme` | `agentterm-dark`, `midnight`, `dracula`, `nord`, `light` |
| `ui.color_mode` | `auto`, `truecolor`, `ansi256`, `ansi16`, `none`; automatic mode honors `NO_COLOR` |
| `ui.show_icons` | Unicode markers when `true`, ASCII alternatives when `false` |
| `ui.startup_view` | `history` or `dashboard`; restart required |
| `ui.enter_opens` | `resume` opens the session; `split` adds it to the workspace selection |
| `sync.live` | Watch supported history roots; manual refresh remains available |
| `sync.debounce_ms` | Quiet period before indexing a burst of file changes, 50–10000 ms |
| `terminal.destination` | `tab` in the named host or `window` in a separate host |
| `terminal.arrangement` | `panes` or `tabs` |
| `terminal.split_percent` | First pane share, 20–80 percent |
| `terminal.host_splits` | Opt-in three/four-pane splitting in the current host; default `false` |
| `projects.recent_limit` | Recent project count, 1–100 |

Some settings require a restart; the dialog labels them. A command-line `--theme` or `--no-color` applies to one run:

```powershell
agentterm --theme nord
agentterm --no-color
```

## Integration configuration

Each registered integration uses `[agents.<id>]`. Supported keys are `enabled`, `executable` and, when applicable,
`home`. Disabling an entry affects AgentTerm only; it does not uninstall or reconfigure the external program.
Executable overrides must identify an existing executable. Authentication status is unknown because discovery does
not read credentials or log in.

Optional `[profiles.<name>]` entries associate an integration ID with an isolated `config_dir`. A profile does not
grant permission to switch an external account, bypass compatibility checks, or change native security settings.

## Data and privacy

Use `agentterm clear-content` to remove indexed message text while retaining metadata. This does not erase native
histories or exports and does not guarantee forensic erasure of SQLite free pages, WAL files or backups. Read
[Security](../SECURITY.md) before sharing diagnostics or exported data.
