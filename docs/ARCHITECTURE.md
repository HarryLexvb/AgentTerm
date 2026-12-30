# Architecture

AgentTerm is one Rust package exposing a library and a command-line application. Its design separates domain data,
external integration contracts, persistence, application workflows and terminal presentation. It uses traits at the
boundaries that require substitution in tests; it does not introduce a framework or service layer for every module.

## System overview

```mermaid
flowchart TD
    User[Keyboard and mouse] --> UI[Ratatui interface]
    CLI[Clap commands] --> UseCases[Typed application workflows]
    UI --> UseCases
    UseCases --> Index[Indexing and search]
    UseCases --> Launch[Launch planning]
    UseCases --> Delete[Deletion and quarantine]
    Index --> Adapters[Capability-based adapters]
    Delete --> Adapters
    Adapters --> Native[Native histories and metadata]
    Index --> Store[SQLite catalog and FTS5]
    UseCases --> Preferences[Local preferences and workspaces]
    Launch --> WT[Windows Terminal]
    WT --> Wrapper[Independent launch wrapper]
    Wrapper --> Program[Original command-line program]
```

The application reads native histories for discovery, indexing and preview. Original records are changed only by an
explicitly confirmed deletion/restore workflow or by the original program during its normal runtime. AgentTerm does
not embed an inference engine, replace external CLIs, or implement a terminal emulator.

## Module map

| Module | Responsibility |
|---|---|
| `domain` | Sessions, profiles, integration IDs, launch specifications and common value types |
| `agents` | Adapter registry, capabilities, storage discovery, format parsing and resume contracts |
| `discovery` | Bounded executable/version probes; installation status without authentication inspection |
| `manifest` | Declarative custom integrations, validation and approval identity |
| `indexer`, `sync` | Incremental indexing, native metadata reconciliation and debounced file watching |
| `storage`, `search` | SQLite schema, catalog queries, FTS5, escaped search terms and user metadata |
| `launch`, `launcher` | Native terminal plans, ordered launch steps, worker progress and cancellation |
| `registry`, `procscan` | PID identity, launch state verification and conservative deletion process guards |
| `deletion`, `cleanup`, `quarantine` | Plan/preview/confirm/execute/reconcile and no-overwrite restoration |
| `workspaces`, `projects`, `quick` | Ordered workspace entries, project identity and safe shortcut decisions |
| `config`, `settings`, `profiles`, `platform` | Validated settings, isolated profiles and operating-system paths |
| `sanitize`, `export`, `dirbrowser` | Safe display text, create-new exports and bounded directory browsing |
| `tui` | Application state, actions, mouse hit regions, responsive layout, themes and terminal lifecycle |

## Integration boundary

`AgentAdapter` owns each external format and invocation contract. Other modules use typed sessions and launch
specifications instead of parsing an integration's JSONL or SQLite schema themselves. `AgentId` is a validated string
identity; core workflows are not a fixed two-tool switch.

Capabilities distinguish discovery, message history, resume, new-session launch, monitoring and deletion. Detecting
an executable does not grant capabilities. Adding a tool means implementing an adapter or a validated manifest, not
adding format-specific conditions throughout the UI and storage code.

Native databases are opened read-only and never migrated. Formats and versions verified for each adapter are
recorded in its source module. Provider/model metadata is preserved as recorded, without inferring a user's current
authentication or configuration.

## Persistence and indexing

| Store | Contents | Recovery boundary |
|---|---|---|
| `index.db` | Session catalog, searchable visible text, file stamps and derived metadata | Rebuildable from native histories |
| `user.db` | Favorites and aliases | User-owned; not discarded with a corrupt index |
| `registry.db` | Launch IDs, process identities, session IDs and launch state | Independent runtime tracking |
| JSON stores | Saved workspaces and project metadata | Versioned, bounded records; migration preserves backups |
| `config.toml` | Validated preferences and integration configuration | Comment-preserving edits; invalid input is not overwritten |
| Quarantine | Recoverable histories and original-path manifests | Explicit no-overwrite restoration |

The indexer compares file size and modification time before parsing changed histories. Supported native titles and
timestamps reconcile separately, so file maintenance does not become the authoritative conversation date when
verified native metadata exists. File timestamps remain a fallback and the incremental change-detection key.

Parsing is streamed and bounded. Search uses parameterized queries and quoted FTS5 tokens. Index writes are batched;
schema initialization and migration are serialized transactionally to avoid concurrent first-open races. Corruption
can quarantine and rebuild the derived index; transient lock, permission or I/O errors do not justify discarding it.

## Event and worker model

The UI redraws in response to input or background messages rather than a busy render loop. Pointer motion and button
release events do not cause unnecessary redraws. SQLite work, directory enumeration, discovery, cleanup and launch
jobs run outside rendering with their own bounded state and connections as appropriate.

File events enter a bounded queue and are debounced. An overflow requests a full reconciliation instead of losing
changes silently. The watcher can pause/resume and recover when a configured root disappears and returns. Active
launch records are rechecked while their view is visible; a PID is paired with process creation time to reject reuse.

## Native process ownership

```mermaid
flowchart LR
    Manager[AgentTerm manager] --> Plan[Terminal launch request]
    Plan --> Host[Windows Terminal host]
    Host --> Run[agentterm __run]
    Run --> Child[External executable]
    Run --> Registry[(Launch registry)]
    Manager -. observes .-> Registry
```

The wrapper and external program belong to Windows Terminal, not the manager's lifetime. Closing the manager does
not intentionally terminate independently running panes. AgentTerm does not focus, signal or kill external sessions.
The registry distinguishes launcher, wrapper, shim and actual program identities; wrapper startup is not a claim of
application readiness.

One/two-pane launches use a native terminal plan. Three/four-pane layouts issue a split only after the previous
wrapper reports through the registry, because terminal focus changes asynchronously. A new pane is not inserted into
an already-running workspace: the host does not expose a sufficiently reliable tab/pane address for that contract.

Three or more splits in the current host are opt-in. Separate windows or ordered tabs avoid the current-tab focus
hazard. No implementation changes the user's global Windows Terminal settings to make a plan work.

## Safety-sensitive workflows

Deletion has separate planning, preview, confirmation, execution and reconciliation stages. It validates capability,
scope, ownership, path confinement and file identity. Running/recent sessions and uncertain bulk process state are
guarded. Execution revalidates each record; cancellation stops between records and does not undo completed work.

Restoration uses the quarantine manifest and refuses an existing destination. Custom manifests never receive
deletion capability. See [Security model](SECURITY.md) for the input and data-safety boundaries.

## Technology stack

| Component | Role |
|---|---|
| Rust 2024 | Typed application state, bounded parsing, native integration |
| Ratatui / Crossterm backend | Terminal rendering, input and lifecycle restoration |
| Rusqlite / SQLite / FTS5 | Local catalog, transactions and content search |
| Notify | File-system events |
| Clap | CLI parsing and generated help |
| Serde / Serde JSON / TOML | Structured records and configuration |
| Ruzstd | Streaming zstd decoding |
| Unicode Width | Terminal-cell-aware layout |
| Windows Terminal / Win32 | Native tabs, panes, process identity and local time |

Dependency versions are locked in `Cargo.lock`. These choices keep the runtime local and avoid a browser shell,
embedded database service or daemon. See [Development](DEVELOPMENT.md) for build and verification commands.
