//! Steam's Remove Non-Steam Game leaves no record to remove through normal Apply.
//! Only a successfully parsed, present document can establish absence.
use std::{collections::BTreeSet, io};

use super::{ApplyOutcome, ManagedProfile, Plan, ownership::Ledger};
use crate::{
    conflict, files,
    shortcuts::{self, Document},
    transaction::{self, Edit, Target},
};

impl Ledger {
    /// Project the current Steam list without claiming a moved or edited shortcut was deleted.
    pub(super) fn exclude_removed(&mut self, document: &Document) -> io::Result<bool> {
        let ids = document
            .records
            .iter()
            .map(|record| shortcuts::app_id(record.fields()?))
            .collect::<io::Result<BTreeSet<_>>>()?;
        let missing: Vec<_> = self
            .entries
            .values()
            .filter(|binding| !ids.contains(&binding.app_id))
            .collect();
        if missing.is_empty() {
            return Ok(false);
        }
        let tokens: BTreeSet<_> = missing
            .iter()
            .map(|binding| binding.token.as_str())
            .collect();
        let titles: BTreeSet<_> = missing
            .iter()
            .map(|binding| binding.title.to_ascii_lowercase())
            .collect();
        for record in &document.records {
            let fields = record.fields()?;
            let options = shortcuts::text(fields, "LaunchOptions")?.unwrap_or_default();
            if options
                .split_ascii_whitespace()
                .any(|arg| tokens.contains(arg.trim_matches('"')))
            {
                return Err(conflict(
                    "managed shortcut launch marker appears on another record",
                ));
            }
            if titles.contains(&shortcuts::title(fields)?.to_ascii_lowercase()) {
                return Err(conflict(
                    "a previously managed shortcut has a different Steam ID",
                ));
            }
        }
        self.entries
            .retain(|_, binding| ids.contains(&binding.app_id));
        Ok(true)
    }
}

impl ManagedProfile {
    /// Persist only the local ledger change. Foreground callers hold the artwork cache lock.
    pub fn reconcile_removed(&self) -> io::Result<ApplyOutcome> {
        self.reconcile_removed_with(&files::steam_closed)
    }

    pub(super) fn reconcile_removed_with(
        &self,
        fence: &dyn Fn() -> io::Result<()>,
    ) -> io::Result<ApplyOutcome> {
        let plan = self.removed_plan()?;
        self.apply_reviewed(&plan, fence, || self.removed_plan(), || Ok(()))
    }

    fn removed_plan(&self) -> io::Result<Plan> {
        if self.pending_recovery()? {
            return Err(conflict("recover the interrupted Steam transaction first"));
        }
        let (mut plan, mut ledger, document) = self.prepare_inputs(&[], false)?;
        if plan.shortcuts_before.is_none() && !ledger.entries.is_empty() {
            return Err(conflict("Steam's shortcuts file is missing"));
        }
        let removed = ledger.exclude_removed(&document)?;
        for binding in ledger.entries.values() {
            self.verify_binding(&document, binding)?;
        }
        if removed {
            plan.edits.push(Edit::new(
                Target::Ledger,
                plan.state_before.clone(),
                Some(transaction::encode(&ledger)?.into()),
            ));
            transaction::validate_edits(&plan.edits)?;
        }
        Ok(plan)
    }
}
