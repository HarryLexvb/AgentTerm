# Changelog

Notable product changes are recorded here. Versions below describe development milestones; their presence does not
imply that a GitHub release or binary distribution was published.

## [Unreleased]

### Added

- A Windows x64 portable binary package with a named-terminal launcher, optional per-user installer and SHA-256 checksum.
- MIT license, author/package metadata and a public documentation set covering installation, daily workflows,
  configuration, architecture, integrations, compatibility, dependency policy and development.
- Contributor/security guidance, issue and pull-request templates, and Windows CI with pinned action revisions.
- A publication boundary for private settings, local instructions, build products and acceptance artifacts.
- A native application visual tour for all five built-in themes, hosted as GitHub attachments outside Git history.
- A physical Windows CI temporary directory so hosted-runner path aliases do not invalidate deletion-safety fixtures.

## [0.9.0-rc.3]

### Fixed

- Concurrent index initialization and schema migration now serialize under a transaction, recheck schema state,
  retry bounded lock contention and avoid quarantining live indexes on transient errors.

### Added

- Windows-scoped dependency policy and third-party distribution notices.
- Release-binary synthetic coverage for guarded bulk deletion, compressed histories, restoration and collisions.
- Coverage for continuation records without guessing native filtering rules.

### Verification and limitations

- Native Codex recovery was exercised in side-by-side and stacked Windows Terminal panes without submitted prompts.
- Claude continuation-parent visibility and Codex scrollback remain documented compatibility limitations.
- Bulk-deletion desktop acceptance remains environment-dependent when existing user processes trigger its guard.
- The application remains a release candidate; there is no automatic promotion to 1.0.0.

## [0.9.0-rc.2]

- Codex Created/Updated ordering now reconciles native thread timestamps instead of relying on rollout modification
  time when verified native metadata exists. Existing indexed records update without reparsing every history file.
- Updated serde to `1.0.230`, replacing the yanked `1.0.229` family.
- Reconciled native conversation IDs and both sort orders, with timestamp fallback for unsupported/missing metadata.

## [0.9.0-rc.1]

- Hardened compressed-output limits and clarified which native/shared metadata remains after history deletion.
- Verified synthetic compressed indexing, preview, search, resume arguments, quarantine and restoration.
- Corrected result-context mouse focus, launch-only capability labels and minimal Settings cancellation hints during
  native acceptance testing.

## [0.6.1]

- Added streaming discovery and indexing of zstd-compressed Codex rollouts.
- Added quarantine listing/restoration and native title reconciliation.
- Strengthened custom integration approval with SHA-256 manifest/executable identity.
- Added bounded launch-only contracts for additional recognized command-line tools.

## [0.6.0]

- Added global/current-directory scopes, archive filters, creation/update sorting and dynamic integration filters.
- Preferred native conversation names over first-prompt fallback titles.
- Added declarative custom CLI manifests and executable discovery refresh.

## [0.5.7]

- Added right-click menus, shared toolbar actions, Ctrl/Shift multi-selection and bulk cleanup preview.
- Added recoverable-copy defaults, complete-cleanup confirmation and worker progress/cancellation.
- Avoided redraws for pointer motion and button releases.

## [0.5.6]

- Moved workspace launch onto a worker with per-entry progress and cancellation.
- Hardened wrapper identity and refused risky multi-pane host layouts unless explicitly enabled.

## [0.5.5]

- Paced three/four-pane insertion through wrapper registration, resolving asynchronous terminal-focus races.
- Verified equal columns/rows and a four-pane grid with harmless native probes.

## [0.5.4]

- Replaced fixed pairs with ordered, integration-neutral workspace entries and versioned migration backups.
- Added selection review, reordering, removal, clearing and saved workspace controls.

## [0.5.3]

- Added fixture-verified Gemini CLI and OpenCode history adapters with recorded provider/model metadata.

## [0.5.2]

- Added bounded executable discovery, dynamic integration settings and the Agents view.

## [0.5.1]

- Introduced validated integration IDs, registry-driven capabilities and conservative bulk process guards.

## [0.5.0]

- Added guarded native conversation deletion with planning, preview, confirmation, quarantine and reconciliation.

## [0.4.0]

- Added grouped navigation, a visible transient workspace strip, layout controls and contextual first-use help.

## [0.3.3]

- Added transient workspace staging and verified independent two-pane lifetimes with stand-ins.

## [0.3.2]

- Added named-host targeting so native tabs open in the intended Windows Terminal window.

## [0.3.1]

- Unified project path identity across directory spellings and verified native window/pane launch plans.

## [0.3.0]

- Added dashboard actions, command palette, validated Settings, project aliases/favorites, folder browser and exports.

## [0.2.1]

- Hardened input sanitation, bounds, path/profile checks, process identity and dependency security.

## [0.2.0]

- Added live history watching, active-launch tracking, saved workspaces and profile attribution.

## [0.1.1]

- Added responsive wide/standard/compact/minimal layouts, details overlays, scrollbars and contextual dialogs.
- Introduced five semantic themes, color-depth fallback, live theme preview and terminal restoration improvements.

## [0.1.0]

- Initial Rust terminal interface with local history discovery, search, preview and native session recovery.
