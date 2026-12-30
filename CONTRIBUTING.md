# Contributing

Contributions should keep AgentTerm small, predictable, and native to the terminal.

## Before starting

Check existing issues before proposing a change. For a new integration or a change to history formats, describe the
upstream contract, supported versions, and the evidence used to verify it. Report bugs with a minimal reproduction,
the application version, Windows Terminal version, and expected and actual behavior.

Do not include credentials, real session files, conversation text, private project paths, or unredacted diagnostic
output in an issue or pull request. Use synthetic fixtures for reproductions.

## Development environment

- Windows 11 and Windows Terminal.
- A current stable Rust toolchain with the MSVC target.
- The Visual Studio C++ build tools and Windows SDK required by that target.

```powershell
cargo build
cargo run -- --help
```

## Architecture boundaries

- Keep format-specific parsing and command construction inside adapters.
- Declare capabilities only after verifying their contracts.
- Treat session files, configuration, and terminal text as untrusted input.
- Pass programs and arguments separately; never execute text from a history record.
- Use the existing history deletion and restoration pipeline.
- Preserve user data and independent terminal processes.
- Keep indexing, discovery, and launching off the rendering path.
- Avoid new runtime dependencies unless they solve a demonstrated problem.

See [Architecture](docs/ARCHITECTURE.md) for the module boundaries and data flow.

## Validation

Run the checks relevant to your change while developing. Before submitting:

```powershell
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features
cargo build --release
```

Changes to terminal input or rendering should also run the [ConPTY harness](tools/ptyprobe/README.md). Changes to
native launch planning need the Windows Terminal probe described in [Development](docs/DEVELOPMENT.md).

Tests must use isolated synthetic histories and harmless executables. Do not start authenticated external tools,
send inference requests, edit real histories, alter system settings, or terminate unrelated processes.

## Pull requests

Keep each pull request focused. Explain the user-visible problem, the resulting behavior, and how it was verified.
Include a focused regression test for a reproducible defect. Mark any behavior that was tested only with fixtures;
constructed launch arguments do not prove native pane behavior.

Update the relevant documentation and the Unreleased changelog entry. Preserve third-party attribution notices.

## License

Unless explicitly stated otherwise, contributions are provided under the project's MIT license. Third-party
components remain governed by their own licenses and attribution requirements.
