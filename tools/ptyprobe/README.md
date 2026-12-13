# ptyprobe

Real-ConPTY verification harness for AgentTerm (Windows 11). It starts `agentterm.exe` inside a pseudo console,
sends keys, SGR mouse events and resizes, and inspects the screen through a VT parser (`vt100`).

* Synthetic only: the harness generates its own histories in a temporary home and sets `USERPROFILE`, `APPDATA`,
  `LOCALAPPDATA` and `AGENTTERM_HOME` to it. No real agent, account or conversation is touched.
* Checks cover layouts and resize, keyboard/mouse, themes, NO_COLOR/`--no-color`, color depth, terminal restore on `q` and
  Ctrl+C, theme persistence, live history sync (add file, pause, resume), Active/Workspaces views, workspace persistence.

```powershell
cargo build --release                     # in the repository root
cd tools\ptyprobe
cargo run --release -- ..\..\target\release\agentterm.exe        # add --dump to print screens
# idle measurements against an existing home (config.toml inside it): --idle <seconds> --home <dir>
```

This is automated terminal-emulator verification. It is not a substitute for looking at a real Windows Terminal window.

The harness prints its actual check results; do not infer a passing run from this document. See
[Development](../../docs/DEVELOPMENT.md) for the native desktop verification boundary.
