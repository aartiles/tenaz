//! The flags that name each agent's executable, shared by `init` and
//! `run`.

use std::path::{Path, PathBuf};

use tenaz_core::ledger::HarnessKind;

/// `--fx-bin`, `--pi-bin`, `--opencode-bin`, `--qwen-bin`, `--dsh-bin`,
/// `--acp-bin` and `--codex-bin`. `run` uses
/// the one pinned at `init` when its flag is not given.
#[derive(clap::Args, Clone, Debug, Default)]
pub(crate) struct HarnessBins {
    /// The fx executable (default: fx on PATH); init pins it, and run uses
    /// the pinned one unless this is given.
    #[arg(long = "fx-bin", value_name = "FX_BIN")]
    pub(crate) fx: Option<PathBuf>,
    /// The pi executable (default: pi on PATH); init pins it, and run uses
    /// the pinned one unless this is given.
    #[arg(long = "pi-bin", value_name = "PI_BIN")]
    pub(crate) pi: Option<PathBuf>,
    /// The opencode executable (default: opencode on PATH); init pins it, and run uses
    /// the pinned one unless this is given.
    #[arg(long = "opencode-bin", value_name = "OPENCODE_BIN")]
    pub(crate) opencode: Option<PathBuf>,
    /// The qwen executable (default: qwen on PATH); init pins it, and run uses
    /// the pinned one unless this is given.
    #[arg(long = "qwen-bin", value_name = "QWEN_BIN")]
    pub(crate) qwen: Option<PathBuf>,
    /// The dsh executable (default: dsh on PATH); init pins it, and run uses
    /// the pinned one unless this is given.
    #[arg(long = "dsh-bin", value_name = "DSH_BIN")]
    pub(crate) dsh: Option<PathBuf>,
    /// The command of a generic ACP agent (--harness acp); init pins it, and
    /// run uses the pinned one unless this is given.
    #[arg(long = "acp-bin", value_name = "ACP_BIN")]
    pub(crate) acp: Option<PathBuf>,
    /// Codex CLI's ACP adapter, for a role run in Codex (default:
    /// codex-acp on PATH); init pins it, and run uses the pinned one
    /// unless this is given (ADR 0054).
    #[arg(long = "codex-bin", value_name = "CODEX_BIN")]
    pub(crate) codex: Option<PathBuf>,
}

/// The program started for `kind` when no executable is given: its own
/// name, but Codex's ACP adapter for Codex, since Codex CLI itself speaks
/// no ACP.
pub(crate) fn default_program(kind: HarnessKind) -> &'static str {
    match kind {
        HarnessKind::Codex => "codex-acp",
        HarnessKind::Fx
        | HarnessKind::Pi
        | HarnessKind::OpenCode
        | HarnessKind::Qwen
        | HarnessKind::Dsh
        | HarnessKind::Acp
        | HarnessKind::Fake => kind.as_str(),
    }
}

impl HarnessBins {
    /// The executable given for `harness`; the fake harness has none.
    pub(crate) fn get(&self, harness: HarnessKind) -> Option<&Path> {
        match harness {
            HarnessKind::Fx => self.fx.as_deref(),
            HarnessKind::Pi => self.pi.as_deref(),
            HarnessKind::OpenCode => self.opencode.as_deref(),
            HarnessKind::Qwen => self.qwen.as_deref(),
            HarnessKind::Dsh => self.dsh.as_deref(),
            HarnessKind::Acp => self.acp.as_deref(),
            HarnessKind::Codex => self.codex.as_deref(),
            HarnessKind::Fake => None,
        }
    }

    /// Each flag's name and the path it was given, for a command line.
    pub(crate) fn flags(&self) -> [(&'static str, Option<String>); 7] {
        let path = |p: &Option<PathBuf>| p.as_ref().map(|p| p.display().to_string());
        [
            ("fx-bin", path(&self.fx)),
            ("pi-bin", path(&self.pi)),
            ("opencode-bin", path(&self.opencode)),
            ("qwen-bin", path(&self.qwen)),
            ("dsh-bin", path(&self.dsh)),
            ("acp-bin", path(&self.acp)),
            ("codex-bin", path(&self.codex)),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without an executable given, each kind starts its own name, but
    /// Codex its ACP adapter.
    #[test]
    fn codex_starts_its_adapter_by_default() {
        assert_eq!(default_program(HarnessKind::Codex), "codex-acp");
        assert_eq!(default_program(HarnessKind::OpenCode), "opencode");
    }
}
