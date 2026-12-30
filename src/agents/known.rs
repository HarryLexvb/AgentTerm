//! Built-in launch-only integrations for recognized tools whose bare invocation is documented upstream.
//!
//! Each entry starts the tool's interactive session in a directory and nothing else: no history, resume or deletion,
//! because no storage or resume contract was verified (a history format found in documentation is not enough to
//! read it safely). Verified from the vendors' documentation (2026-12, tools not installed here, so the behavior is
//! documented-but-not-run):
//! - GitHub Copilot CLI: `copilot` starts an interactive session (docs.github.com, "Using GitHub Copilot CLI").
//!   `copilot --resume <id>` exists, but AgentTerm has no list of Copilot session ids, so resume is not offered.
//! - Qwen Code: `qwen` starts an interactive session (qwenlm.github.io/qwen-code-docs). Its JSONL history under
//!   `~/.qwen/projects/<cwd>/chats` is documented only as a path, not as a format.
//! - Aider: `cd <project>` then `aider` (aider.chat/docs/install.html); its chat history is a markdown log, not a
//!   session store.
//! - Ollama is a model runtime: `ollama run` needs a model name AgentTerm cannot choose, so it stays detection only.
//!
//! Authentication and providers are whatever each tool already has configured; AgentTerm adds no keys.
use crate::manifest::{ArgsSpec, DirPolicy, Manifest, SCHEMA};

fn launch_only(id: &str, display: &str, executable: &str) -> Manifest {
    Manifest {
        schema: SCHEMA,
        id: id.into(),
        display_name: display.into(),
        executable: executable.into(),
        version_args: vec!["--version".into()],
        working_directory: DirPolicy::Required,
        new_session: ArgsSpec::default(),
        resume: None,
        history: None,
    }
}

pub fn launch_only_manifests() -> Vec<Manifest> {
    vec![
        launch_only("copilot", "GitHub Copilot CLI", "copilot"),
        launch_only("qwen", "Qwen Code", "qwen"),
        launch_only("aider", "Aider", "aider"),
    ]
}
