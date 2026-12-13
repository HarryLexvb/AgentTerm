# Dependency and distribution policy

AgentTerm's own source is [MIT licensed](../LICENSE), copyright 2026 Harold Alejandro Villanueva Borda. Dependency
licenses are separate; the project's MIT grant does not replace their notices or terms.

## Supported target

`deny.toml` reviews the `x86_64-pc-windows-msvc` dependency graph. Target-specific packages for unsupported operating
systems can remain in `Cargo.lock`; they must be reviewed before those platforms are enabled. `publish = false` in
`Cargo.toml` prevents accidental package-registry publication and does not restrict the MIT license or GitHub hosting.

## License allow-list

| License | Current purpose | Distribution action |
|---|---|---|
| MIT | Project and permissive dependency options | Preserve copyright and permission notices |
| Apache-2.0 | Permissive dependency options | Preserve license and applicable NOTICE material |
| Apache-2.0 WITH LLVM-exception | Dependency exception | Preserve the supplied license and exception |
| Zlib | Required dependency option | Preserve its supplied notice |
| CC0-1.0 | Notify | Preserve supplied text; no patent grant is implied |
| Unicode-3.0 | Unicode identifier data | Preserve the supplied Unicode notice |

For an OR-expression, the policy accepts a permitted option rather than assuming every option is licensed under MIT.
No copyleft exception or blanket license override is introduced. AgentTerm itself is checked under the same policy;
there is no private-workspace exemption for a missing project license.

## Notices

[`THIRD_PARTY_NOTICES.txt`](../THIRD_PARTY_NOTICES.txt) preserves the license files collected from the resolved linked
Windows dependency graph. Include it with binary distributions and keep this project's LICENSE alongside it. Review
and regenerate notices when dependencies change. Do not remove upstream authors merely to simplify a contributor list.

## Checks

Cargo-audit checks known RustSec advisories. Cargo-deny checks advisories, banned dependency patterns, licenses and
sources. The policy rejects yanked packages and unknown Git/registry sources; duplicate versions remain warnings for
review rather than being silently hidden. Tool output is a snapshot, not a warranty or a full security review.

See [Development](DEVELOPMENT.md) for commands and [Security](../SECURITY.md) for vulnerability reporting.
