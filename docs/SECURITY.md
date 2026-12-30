# Security model

This document describes implementation boundaries, not a guarantee that all defects have been found. Vulnerability
reporting instructions are in the root [security policy](../SECURITY.md).

## Untrusted inputs

Histories, native metadata, integration manifests, saved workspaces and configuration can be malformed or malicious.
Parsing and display must not turn any of them into executable instructions.

| Boundary | Controls |
|---|---|
| Program launch | Separate program/argument vectors; validated IDs and placeholders; no execution of conversation text |
| SQL | Parameter binding, escaped LIKE terms and quoted FTS5 tokens |
| Terminal output | Control/escape, bidi override and unsafe invisible-character sanitation |
| Paths | Explicit storage scopes, bounded traversal, symlink/junction restrictions and identity revalidation |
| Resources | Streaming reads, bounded line/message/preview sizes, worker queues and discovery timeouts |
| Manifests | Closed schemas, rejected shell/interpreter integrations, explicit approval tied to file/executable identity |

The command palette dispatches typed actions rather than accepting arbitrary shell commands. The directory browser
lists paths without executing their contents. Exports use create-new semantics and never overwrite an existing file.

## Histories and local data

Indexing and previews read native histories. Explicit confirmed deletion and restoration are the exceptions.
Launching an original program can cause that program to update metadata, decompress a rollout, or write normal
session records. AgentTerm does not promise byte-identical native files after resume.

The derived index can contain sensitive visible text. `metadata_only` and `clear-content` reduce indexed message
content, while titles and other metadata remain. SQLite free pages, WAL files, backups and exports may retain older
bytes. This is not a forensic-erasure guarantee.

There is no application telemetry, listener, history-upload endpoint or background network service. External tools
launched by the user retain their own network behavior and security policies. The application does not change their
authentication, sandbox or permission settings.

## Deletion and restoration

- Scope is explicit and shown before execution.
- Unsupported adapters cannot delete native history.
- Running and recently changed records are protected. Bulk deletion uses conservative process guards because a
  process name cannot safely establish every conversation it has open.
- Uncertain process state requires the supported explicit confirmation; confirmed running processes still block bulk
  cleanup.
- Paths and file identity are checked again before each removal; changed or unsafe records are skipped.
- Recoverable mode stores a quarantine manifest and copy rather than promising permanent erasure.
- Restoration refuses an existing destination and retains failed recoverable copies.
- Cancellation stops between records; it does not reverse already completed removals.

Deleting a native conversation file may leave its tool's shared metadata, caches or remote copies. Credentials,
settings and project directories are outside the conversation-file deletion scope. Use independent backups for
important data.

## Profiles and runtime identity

Discovery probes executable versions without reading credentials or declaring a user authenticated. Public
account-attribution metadata, where supported, is not proof of the current login. Different isolated storage roots
are blocked; known conflicting account attribution is blocked or explained according to the compatibility check.
AgentTerm does not switch accounts automatically.

Launch identity uses PID plus process creation time. The wrapper records actual program identity separately from
launcher and shim processes. A reused PID is not treated as the original session. Active records are observational;
the manager has no workflow for terminating or focusing external programs.

## Integration trust

Custom integrations must be approved explicitly. The approval binds the manifest bytes and resolved executable
identity. Editing a manifest or replacing the executable withdraws that approval. Native databases are read-only and
are not migrated by adapters. Manifest capabilities cannot grant deletion.

## Dependency policy and distribution

The Windows dependency policy is in `deny.toml`; license text is preserved in
[`THIRD_PARTY_NOTICES.txt`](../THIRD_PARTY_NOTICES.txt). Cargo-audit checks the lockfile against RustSec, and cargo-deny
checks advisories, dependency bans, licenses and sources. A clean scan is a snapshot of known advisories, not a code
audit. Warnings remain visible and findings must not be suppressed merely to obtain a passing build.

Local test artifacts, real histories, exports, machine configuration and credentials are excluded from publication.
Screenshots must use synthetic data and must be reviewed before uploading. See [Dependency policy](DEPENDENCIES.md)
and [Development](DEVELOPMENT.md).
