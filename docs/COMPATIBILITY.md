# Compatibility and limitations

## Verified environment

The supported release target is Windows 11, MSVC x86-64 and Windows Terminal. Native acceptance used Windows Terminal
`1.25.3131.0`, Codex CLI `0.177.3` and Claude Code `2.1.346`. These are tested versions, not a promise about every
upstream version. Other integrations have the narrower verification scopes listed in [Integrations](INTEGRATIONS.md).

The current version is `0.9.0-rc.3`. Preparing a source repository or passing automated checks does not promote it to
1.0.0. A release decision remains separate from repository publication.

## Native history differences

Native tools decide which records their interactive pickers show. AgentTerm indexes supported local history records
and excludes known internal/subagent records; a count difference is not by itself proof of deletion or corruption.

Codex native Created/Updated metadata is reconciled when available. File modification time remains an indexing key
and fallback. Resuming a compressed conversation can make Codex materialize a plain rollout and update metadata.

Claude continuation-parent records can remain visible in AgentTerm even when its native picker displays only the
continuation. The upstream filtering rule is not sufficiently established to hide local records by guesswork. Both
IDs can remain browsable; do not assume they are duplicate physical files.

An external runtime may initially show only recent scrollback after resume. This does not establish which older
messages it can load. AgentTerm's own preview is deliberately bounded and is not an unlimited transcript viewer.

## Native launch constraints

- Windows Terminal supplies tabs/panes; AgentTerm cannot reliably address an arbitrary existing workspace pane.
- New panes are not inserted into an already-running workspace.
- Three/four-pane host splits are opt-in because user focus changes during launch can redirect subsequent splits.
- A registered wrapper proves startup identity, not application readiness or successful authentication.
- The application does not detect and manage every external session launched independently of it.
- A duplicate warning is confirmation, not automatic reuse/focusing of the existing pane.

## Cleanup and recovery

Native bulk deletion remains conservatively blocked when affected tools are running or process state is uncertain.
This can block deletion even for an isolated history root while a separate real process is running. Release-binary
bulk desktop acceptance must be performed in an appropriately isolated environment with disposable data.

Quarantine is local and cannot restore a file over an existing destination. Native shared indexes, remote copies,
tool caches and forensic traces may remain after a conversation-file removal. Backups, exports and native account
management are separate responsibilities.

## Platform and runtime scope

Linux/macOS behavior, unsupported native storage versions, additional real integrations and automatic account
switching are not claimed. Discovery does not establish runtime compatibility. The dependency policy is scoped to
the Windows build; enabling another platform needs a fresh runtime and license review.
