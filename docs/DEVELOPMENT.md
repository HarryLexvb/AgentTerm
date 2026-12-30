# Development

AgentTerm is a Rust 2024 application with a library and a command-line binary. Windows 11 with Windows Terminal is the
verified desktop environment. Other operating systems are not currently a supported release target.

## Build environment

Install a current stable Rust MSVC toolchain and the Visual Studio C++ build tools with the Windows SDK. Work from
the project root:

```powershell
cargo build --locked
cargo run -- --help
cargo build --locked --release
```

The release executable is `target/release/agentterm.exe`. The lockfile is committed for reproducible dependency
resolution. Optimized builds use thin link-time optimization and one code generation unit.

## Quality gates

```powershell
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-features
cargo build --locked --release
```

Use a specific integration-test target or test filter while developing. Add regression coverage for a reproduced
defect rather than tests that simply duplicate the implementation. Benchmarks are useful when performance changes;
they are not a substitute for correctness checks.

## Terminal verification

The ConPTY harness starts the executable in a real pseudo console, feeds keyboard/mouse/resize events, and checks
its rendered terminal screen. Its temporary histories and configuration are isolated from user data:

```powershell
cargo run --locked --release --manifest-path tools/ptyprobe/Cargo.toml -- "$PWD/target/release/agentterm.exe"
```

This proves terminal-emulator behavior, not native pointer targeting in a desktop window.

For launch changes, build the harmless probe executables and run the existing native Windows Terminal probe on an
interactive Windows desktop:

```powershell
cargo build --example wtws --example wtws_tui --example standin
powershell -NoProfile -File tools/wtprobe_ws.ps1
```

The probe uses the production launch wrapper, disposable directories and stand-in processes. It observes native pane
geometry and launch identity. It must not close pre-existing windows or start authenticated external programs.
Hosted CI does not substitute for this interactive desktop check.

The [bulk-deletion verification runbook](BULK_DELETE.md) uses only disposable histories in an appropriately isolated
environment. Existing real processes must never be terminated or hidden to obtain a passing result.

## Dependency checks

Install the checkers in a development-only location; a global PATH change is unnecessary:

```powershell
cargo install cargo-audit --locked --root .dev-tools
cargo install cargo-deny --locked --root .dev-tools
& ./.dev-tools/bin/cargo-audit.exe audit
& ./.dev-tools/bin/cargo-deny.exe check
```

Review findings rather than adding ignores to obtain a passing result. `deny.toml` defines the supported Windows
target and dependency license/source policy. Ship `THIRD_PARTY_NOTICES.txt` with binary distributions; update it when
the linked dependency set changes. Other target platforms need a separate license and runtime review.

## Continuous integration

The GitHub workflow runs formatting, Clippy, tests, a release build and synthetic ConPTY checks on Windows, plus
dependency policy checks. Workflow actions are pinned to reviewed commit IDs. CI has read-only repository
permissions and does not publish releases, open authenticated sessions, or run destructive user-history tests.

The Windows test job creates a physical temporary directory on the runner's system drive and checks its ancestors
for reparse points. Hosted-runner default temporary paths can resolve through junctions or alternate spellings, which
correctly trigger the application's deletion guards. Tests need real disposable paths; the guards are not disabled
or relaxed for CI.

Do not interpret a workflow file as a successful workflow run; the first remote execution occurs only after the
repository is uploaded and GitHub Actions is enabled.

## Source layout

| Path | Purpose |
|---|---|
| `src/` | Application, domain, adapters, persistence and terminal UI |
| `tests/` | Unit-facing integration scenarios and synthetic fixtures |
| `examples/` | Benchmarks and harmless launch-probe executables |
| `scripts/` | Per-user installation and removal |
| `tools/ptyprobe/` | Isolated terminal-emulator verification |
| `tools/wtprobe_ws.ps1` | Native Windows Terminal workspace verification |
| `docs/` | Public product and contributor documentation |

Generated artifacts, local acceptance logs, private configuration and machine-specific instructions do not belong in
the published repository. See [Contributing](../CONTRIBUTING.md) and [Architecture](ARCHITECTURE.md).

## Prepare a source handoff

```powershell
powershell -NoProfile -File scripts/prepare-source.ps1
```

This creates a source ZIP and SHA-256 file manifest under the ignored `artifacts/publication` directory. It uses an
explicit public-file selection and excludes build trees, local instructions, private histories, logs and screenshot
binaries. It does not initialize Git, create commits, push code or create a remote repository. Use a fresh output
directory for another archive rather than overwriting a reviewed handoff.

Documentation screenshots are referenced by permanent GitHub attachment URLs. Once the reviewed images are uploaded,
`scripts/set-screenshot-urls.ps1 -Manifest FILE.json` inserts their actual URLs into the marked README/visual-tour
locations. It does not upload files. Review the final archive and any existing Git index before publishing; ignore
rules do not untrack files that were committed previously.

## Package a Windows binary

```powershell
.\scripts\package-windows.ps1 -OutputDir .\artifacts\releases\review
```

This builds the explicit `x86_64-pc-windows-msvc` target with a statically linked MSVC runtime, verifies the executable version against Cargo.toml and
creates a portable ZIP plus `SHA256SUMS.txt`. The package contains only the executable, launcher, quick-start
instructions, licenses and optional install/uninstall scripts. It refuses to overwrite an existing package.
It does not install, sign, commit, tag or publish anything. Review the ZIP, verify its checksum, test the extracted
copy and optional installer in a disposable directory, and complete the release gates before uploading assets.

Publish candidate versions as GitHub pre-releases. Keep version-specific download links; stable `latest` links do
not represent pre-releases. WinGet/Scoop distribution and code signing are not currently configured.
