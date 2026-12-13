# Integrations

AgentTerm separates an installed executable from the capabilities it can safely offer. The Agents view shows its
installation status, version, enablement and capability category. **Authentication is unknown:** discovery does not
log in or read credentials.

## Built-in capabilities

| Integration | History / preview | Resume | New session | History deletion | Verification scope |
|---|---|---|---|---|---|
| OpenAI Codex CLI | Yes, including supported `.jsonl.zst` histories | Yes | Yes | Yes, guarded | Real Windows Terminal and native recovery tested |
| Anthropic Claude Code | Yes, top-level project histories | Yes | Yes | Yes, guarded | Real Windows Terminal and native recovery tested |
| Gemini CLI | Adapter-supported | Adapter-supported | Yes | No | Synthetic fixtures; runtime unverified |
| OpenCode | Adapter-supported SQLite format | Adapter-supported | Yes | No | Synthetic fixtures; runtime unverified |
| GitHub Copilot CLI | No | No | Launch only | No | Contract/discovery checks; runtime unverified |
| Qwen Code | No | No | Launch only | No | Contract/discovery checks; runtime unverified |
| Aider | No | No | Launch only | No | Contract/discovery checks; runtime unverified |
| Ollama | No | No | No built-in launch | No | Detection only |

Capability support is not a guarantee for every upstream version or storage layout. Tested runtime versions during
release-candidate acceptance were Codex CLI `0.177.3`, Claude Code `2.1.346` and Windows Terminal `1.25.3131.0`.
They are verification references, not enforced minimum or maximum versions. Read [Compatibility](COMPATIBILITY.md)
before interpreting a native picker difference as data loss.

Disabling a tool affects AgentTerm only. Refresh Agents rechecks supported executable locations and version output;
it does not install tools, alter global PATH, or change native configuration. Incompatible executables are displayed
as such instead of being counted as a working integration.

## Custom manifests

Place TOML manifests in the `integrations` directory beside AgentTerm's configuration file. A launch-only example:

```toml
schema = 1
id = "mytool"
display_name = "My Tool"
executable = "mytool"
version_args = ["--version"]
working_directory = "required"

[new_session]
args = ["--dir={cwd}"]
```

Arguments are an array; each expansion remains one argument. Supported placeholders are `{cwd}` and, in a resume
contract, `{session_id}`. Shell and interpreter executables are rejected. Unknown schemas, unsupported fields and
unsafe history roots fail validation rather than being guessed.

Optional history and resume contracts:

```toml
[resume]
args = ["resume", "{session_id}"]

[history]
format = "jsonl"
roots = ['C:\Example\MyTool\sessions']
id = "/session"
cwd = "/cwd"
title = "/name"
created = "/at"
role = "/role"
text = "/text"
```

History field mappings are JSON pointers. `role` and `text` identify visible user/assistant message text. A manifest
only receives the capabilities implied by verified declarations; it never receives deletion capability.

## Approval lifecycle

```powershell
agentterm integrations list
agentterm integrations approve mytool
agentterm integrations approve mytool --yes
agentterm integrations revoke mytool
```

The approval command without `--yes` previews the exact command. Approval is tied to the manifest and executable
identity; changing either requires renewed approval. Replacing an executable is not silently trusted. Invalid or
unapproved integrations do not prevent unrelated integrations from working.

For adapter-level extensions, follow the domain and capability boundaries in [Architecture](ARCHITECTURE.md) and
the fixture-only requirements in [Contributing](../CONTRIBUTING.md).
