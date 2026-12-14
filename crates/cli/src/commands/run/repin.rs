//! `tenaz run --harness-for/--model-for/--context-window-for` on a
//! started run (ADR 0057): the move is checked as `init` checks its pins,
//! before any agent is asked its version, then saved with its
//! `roles-changed` record under the run lock.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use tenaz_core::agent_host::AgentHost;
use tenaz_core::ledger::{HarnessKind, JournalRecord, Ledger, ModelConfig};
use tenaz_core::project::{Project, RunLock};
use tenaz_core::role::Role;
use tenaz_core::role_repin::{self, Move, RepinFlags, Repinned};

use super::RunArgs;
use crate::commands::init;
use crate::wiring;

impl RunArgs {
    /// `ledger`'s config with the roles these flags move, checked as
    /// `init` checks its pins, or `None` when they move none. No agent is
    /// asked anything here: a harness the run has not pinned is left in
    /// `new_kinds`, for [`RunArgs::pin_versions`] once every check passed.
    pub(super) fn repin(&self, ledger: &Ledger) -> anyhow::Result<Option<Repinned>> {
        let flags = RepinFlags {
            harnesses: &self.harnesses_for,
            models: &self.models_for,
            windows: &self.context_windows_for,
        };
        if flags.is_empty() {
            return Ok(None);
        }
        let config = &ledger.config;
        let picks = role_repin::picks(flags, config)?;
        for (role, _) in picks
            .iter()
            .filter(|(_, to)| to.harness == Some(HarnessKind::Acp))
        {
            let bin = self.bin_for(ledger, HarnessKind::Acp);
            init::needs_acp_bin(
                HarnessKind::Acp,
                bin.as_deref(),
                &format!("--harness-for {role}=acp"),
            )?;
        }
        let listed = models_listed(config, &picks)?;
        // As at init without --vision: what models.json says a model reads.
        let mut repinned = role_repin::plan(config, &picks, |id| listed.known(id, false))?;
        if repinned.changes.is_empty() {
            return Ok(None);
        }
        repinned.check_output_limit(&ledger.params)?;
        let agents = AgentHost::for_run(&repinned.config, &wiring::user_home());
        init::check_agent_state(&ledger.params, &agents)?;
        Ok(Some(repinned))
    }

    /// The executable of `kind`: its flag here, else the one the run pinned.
    fn bin_for(&self, ledger: &Ledger, kind: HarnessKind) -> Option<PathBuf> {
        self.bins.get(kind).map(Path::to_path_buf).or_else(|| {
            let pinned = ledger.launch.harness_bins.get(&kind)?;
            Some(PathBuf::from(pinned))
        })
    }

    /// Pins each harness `repinned` moves a role to that the run has not
    /// pinned, at the version its binary answers, as `init` pins it.
    fn pin_versions(&self, ledger: &Ledger, repinned: &mut Repinned) -> anyhow::Result<()> {
        let provider = ledger.config.provider.clone().unwrap_or_default();
        let mut versions = BTreeMap::new();
        for kind in &repinned.new_kinds {
            let bin = self.bin_for(ledger, *kind);
            let (version, _) = init::pin_harness(*kind, bin.as_deref(), &provider)?;
            versions.insert(*kind, version);
        }
        Ok(repinned.pin(&versions)?)
    }
}

/// What Pi's models.json says of a moved role's model, as at init: read
/// when the run, or a role once moved, is on Pi.
fn models_listed(
    config: &ModelConfig,
    picks: &BTreeMap<Role, Move>,
) -> anyhow::Result<init::Listed> {
    if !on_pi_after(config, picks) {
        return Ok(init::Listed::default());
    }
    init::Listed::read(
        tenaz_pi::models::default_models_path().as_deref(),
        config.provider.as_deref().unwrap_or_default(),
    )
}

/// Whether the run, or one of its roles once `picks` moved them, is on Pi.
fn on_pi_after(config: &ModelConfig, picks: &BTreeMap<Role, Move>) -> bool {
    let stays = config
        .role_harnesses
        .iter()
        .any(|(role, pinned)| pinned.kind == HarnessKind::Pi && !picks.contains_key(role));
    let moves = picks.values().any(|to| to.harness == Some(HarnessKind::Pi));
    config.harness == HarnessKind::Pi || stays || moves
}

/// Prints each move once it is saved, what `init` would warn of, and
/// where the moved roles' agents keep their state.
fn report_moves(repinned: &Repinned) {
    for warning in &repinned.warnings {
        eprintln!("warning: {warning}");
    }
    for change in &repinned.changes {
        eprintln!("moved {change}");
    }
    let agents = AgentHost::for_run(&repinned.config, &wiring::user_home());
    if let Some(note) = init::agent_state_note(&agents) {
        eprintln!("{note}");
    }
}

/// `run.json` as `tenaz run` read it, and as it will save it.
pub(super) struct RunJson<'a> {
    pub(super) loaded: &'a Ledger,
    pub(super) ledger: &'a mut Ledger,
}

impl RunArgs {
    /// Saves the move `repinned` makes on `ledger` and journals it, all
    /// under the run lock and in this order: refused while another run works
    /// on the project or after `run.json` changed since `loaded` was read;
    /// then a new agent is asked its version, `run.json` saved and the
    /// `roles-changed` record written; `loaded` is put back when the record
    /// cannot be. The lock is let go here; the run checks, once it takes it,
    /// that `run.json` is still what it read.
    pub(super) fn save_move(
        &self,
        project: &Project,
        run_json: RunJson<'_>,
        mut repinned: Repinned,
    ) -> anyhow::Result<()> {
        let RunJson { loaded, ledger } = run_json;
        let _lock = lock_unchanged(project, loaded)?;
        self.pin_versions(loaded, &mut repinned)?;
        ledger.config.clone_from(&repinned.config);
        project.save_ledger(ledger)?;
        let at = tenaz_core::ports::Clock::now_rfc3339(&tenaz_adapters::clock::SystemClock::new());
        let record = JournalRecord::RolesChanged {
            roles: repinned.changes.clone(),
        };
        if let Err(error) = project.append_journal(at, record) {
            let error = anyhow::Error::from(error);
            return Err(match project.save_ledger(loaded) {
                Ok(()) => error.context("cannot journal the move; run.json is as it was"),
                Err(undo) => error.context(format!(
                    "cannot journal the move, nor put run.json back ({undo}): run.json keeps \
                 the move and the journal has no record of it"
                )),
            });
        }
        tracing::info!("saved the moved roles in .tenaz/run.json");
        report_moves(&repinned);
        Ok(())
    }
}

/// The run lock, taken before `tenaz run` saves `run.json`: refused while
/// another run works on the project, or when `run.json` changed since
/// `loaded` was read, so that a save never undoes another's.
pub(super) fn lock_unchanged(project: &Project, loaded: &Ledger) -> anyhow::Result<RunLock> {
    let lock = tenaz_core::orchestrator::take_run_lock(project)?;
    if project.load_ledger()? != *loaded {
        anyhow::bail!("run.json changed while tenaz run read it; run the command again");
    }
    Ok(lock)
}

#[cfg(test)]
mod tests;
