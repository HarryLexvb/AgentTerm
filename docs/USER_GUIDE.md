# User guide

## Find and reopen a session

History starts with a global scope. Click the search row or press `/` or `Ctrl+K`. Search supports titles, projects,
native/internal IDs, dates and indexed visible message text. Use the integration chips, scope, archive and sort
controls to narrow the list. `Esc` clears a search; an empty result does not delete or hide the source files.

Select a row and press `Space` to preview its recent visible messages. `Enter` resumes it using the original
integration. A missing directory or incompatible profile is explained before launch; the application does not pick a
different conversation as a substitute.

## Keyboard reference

| Key | Action |
|---|---|
| `/`, `Ctrl+K` | Edit search |
| `Enter` | Resume the selection, or stage it when configured to do so |
| `Space` | Preview visible messages |
| `i` | Selected-record details |
| `n` | New supported session |
| `+` | Add selected session to the transient workspace |
| `W` | Review transient workspace entries |
| `L` | Launch staged entries |
| `-` | Clear the transient workspace |
| `w` | Open a workspace workflow for the selection |
| `S` | Save the current selection as a workspace |
| `f` | Toggle favorite |
| `a`, `F2` | Edit alias where supported |
| `o` | Open the selected project folder |
| `p` | Profiles |
| `Ctrl+P` | Command palette |
| `F3`, `F4` | Cycle views |
| `Tab` | Switch panels |
| `F5`, `R` | Refresh the current history or discovery context |
| `P` | Pause/resume live synchronization |
| `C`, `B`, `O` | Cycle directory scope, archive filter and ordering |
| `m` | Toggle selection for bulk actions |
| `D` | Preview deletion for the current selection/scope |
| `U` | Recover deleted conversations |
| `F6`, `t` | Theme preview |
| `F1`, `?` | Contextual help |
| `Esc` | Cancel/back, clear search or clear marked rows according to context |
| `q` | Quit the manager |

Dialogs and focused search fields use their own input context; consult the footer and Help for the active view.
Windows Terminal can intercept some control-key combinations, so plain-key alternatives are provided.

## Mouse actions

Click navigation, filters, buttons and rows. Double-clicking a resumable session opens it. The wheel scrolls the list
under the pointer. Right-click a row or empty area for context-specific actions; unavailable operations explain why
they cannot run.

`Ctrl+click` toggles marked rows; `Shift+click` extends a range. The toolbar counts selected rows hidden by a filter.
Use Clear or `Esc` to remove marks. Copy session ID uses the terminal clipboard protocol and also reports the ID;
the terminal may decline clipboard access.

## Workspaces

Staging is an ordered list of session entries, not a fixed pair. Add several sessions, review the list, reorder or
remove entries, and choose a layout. Several distinct sessions of one integration are allowed; the same session
twice is refused. Saved workspaces retain IDs, directories and profile/provider metadata rather than transcript text.

| Layout | Intended use |
|---|---|
| Side | Two panes; supported three/four-entry plans in an appropriate destination |
| Stacked | Two panes or supported equal-row plans |
| Tabs | One native tab per entry; suitable for larger workspaces |
| Window | A dedicated native host, avoiding current-host split focus hazards |

Three/four-pane splits in the current host require the explicit `host_splits` setting. Changing tabs while a
multi-step split opens can misdirect later splits; prefer a dedicated window or tabs. More than four panes needs
tabs. Adding a pane into an already-running saved workspace is not supported.

Launch progress means requested/started/registered, not that an external program is ready. Cancellation stops
remaining entries; already opened programs continue. Closing the manager does not intentionally close independent
program panes.

## Projects, favorites and aliases

Projects group histories by normalized directory identity while preserving the original launch path. Favorite and
alias metadata is local to AgentTerm. It does not rename project folders or edit the native conversation file.
The dashboard offers recent projects, sessions and saved-workspace actions.

## History cleanup

Deleting a saved workspace is different from deleting a conversation. Conversation cleanup operates on native
history files and must be reviewed carefully:

1. Right-click Delete for a session, mark several rows, or open Clean All to choose a scope.
2. Review deletable files, skipped records, favorites/archive behavior and recoverable-copy mode.
3. Confirm only disposable or intentionally selected data. Bulk operations require the exact displayed phrase.
4. Keep important independent backups. Cancellation does not undo already completed removals.

Running or recent sessions are protected. A running process can block all bulk cleanup for its integration because
the application cannot safely infer every session the process uses. Do not bypass this guard with test settings.
Complete cleanup includes favorites and archived records and requires its stronger confirmation.

Use Recover or `U` to inspect quarantine, mark rows and confirm restoration. An existing original destination is
never overwritten. Restoring native history also reconciles the local index. Native shared metadata or remote copies
can remain after deletion; this is not an account-wide erasure tool.

## Themes and responsive layout

Open `F6`, preview a palette, and use Enter to save or Escape to cancel. The interface adapts from wide/standard
details layouts to compact/minimal navigation; very small windows request more space. Hidden toolbar actions remain
available through context menus, the command palette or keyboard shortcuts.

## Exports and diagnostics

Exports write only visible, sanitized messages to a new file. They can still contain secrets originally typed into
a conversation. Inspect them before sharing. Diagnostic output may contain local paths or organization labels;
sanitize it before opening an issue. See [Security](../SECURITY.md).
