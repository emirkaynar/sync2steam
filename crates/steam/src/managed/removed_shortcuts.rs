//! Steam's Remove Non-Steam Game leaves no record to remove through normal Apply.
//! Only a successfully parsed, present document can establish absence.
use std::io;

use super::{
    ApplyOutcome, ManagedProfile, Plan,
    ownership::{Ledger, Resolution, ShortcutIndex},
};
use crate::{
    conflict, files,
    shortcuts::Document,
    transaction::{self, Edit, Target},
};

impl Ledger {
    /// Project the current Steam list without claiming a moved or edited shortcut was deleted.
    pub(super) fn exclude_removed(&mut self, document: &Document) -> io::Result<bool> {
        Ok(self.exclude_removed_indexed(&ShortcutIndex::new(Some(document))?))
    }

    pub(super) fn exclude_removed_indexed(&mut self, index: &ShortcutIndex<'_>) -> bool {
        let preceding = self.entries.len();
        self.entries
            .retain(|_, binding| index.resolve(binding) != Resolution::Missing);
        preceding != self.entries.len()
    }

    pub(super) fn retire_removed(&mut self, index: &ShortcutIndex<'_>) -> io::Result<bool> {
        let missing: Vec<_> = self
            .entries
            .iter()
            .filter(|(_, binding)| index.resolve(binding) == Resolution::Missing)
            .map(|(source, _)| source.clone())
            .collect();
        for source in &missing {
            let binding = self
                .entries
                .remove(source)
                .expect("recorded missing binding");
            self.retire_artwork(source, &binding)?;
        }
        Ok(self.prune_artwork_receipts(&index.ids()) || !missing.is_empty())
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
        let index = ShortcutIndex::new(plan.shortcuts_before.as_ref().map(|_| &document))?;
        let removed = plan.shortcuts_before.is_some() && ledger.retire_removed(&index)?;
        if removed {
            plan.edits.push(Edit::new(
                Target::Ledger,
                plan.state_before.clone(),
                Some(transaction::encode(&ledger)?.into()),
            ));
            transaction::validate_edits(&plan.edits)?;
        } else {
            for binding in ledger.entries.values() {
                index.resolve(binding).position()?;
            }
        }
        Ok(plan)
    }
}
