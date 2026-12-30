# Security policy

## Reporting a vulnerability

Use the repository's private vulnerability reporting feature, if enabled. Avoid posting working exploits,
credentials, conversation contents, or private session files in a public issue. If private reporting is unavailable,
open a minimal issue requesting a private contact channel without disclosing sensitive details.

Include the affected version, a synthetic reproduction, the expected security boundary, the observed result, and
the impact. Do not test against someone else's histories, accounts, or terminal processes.

There is no guaranteed response-time SLA. Security fixes target the current development line; historical release
candidates do not have a separately maintained support branch.

## Security boundaries

AgentTerm is a local terminal application. Its own application code does not host a network service or upload
histories. External programs launched by the user have their own network behavior, account policies, and permissions.

History files are untrusted input. Browsing and indexing do not execute conversation text. Explicit deletion and
restoration are separate, guarded operations; recoverable copies are not a substitute for independent backups.

Local indexes and exports may contain sensitive text. Metadata-only indexing reduces stored message content but
does not promise forensic erasure of database free pages, write-ahead logs, backups, or exported files.

See [Security model](docs/SECURITY.md) for implementation details.
