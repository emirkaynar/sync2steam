use super::*;
use crate::{artwork::ArtworkSlot, shortcuts::Document};

impl ManagedProfile {
    /// Validate the shortcut anchor from an older launch portrait backup.
    pub(crate) fn verify_backed_up_portrait_anchor(
        &self,
        shortcuts: &Option<Snapshot>,
        ledger_data: &[u8],
        app_id: u32,
    ) -> io::Result<()> {
        let ledger = self.parse_ledger(ledger_data)?;
        let binding = ledger
            .entries
            .values()
            .find(|binding| {
                binding.app_id == app_id && binding.art.contains_key(&ArtworkSlot::Portrait)
            })
            .ok_or_else(|| conflict("the backed up portrait has no managed binding"))?;
        let document = Document::read(shortcuts.as_ref().map(|file| file.bytes.as_ref()))?;
        let row = self.verify_binding(&document, binding)?;
        self.verify_remove_fields(document.records[row].fields()?, binding)?;
        Ok(())
    }
}
