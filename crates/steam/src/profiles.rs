use std::{collections::BTreeMap, fmt, path::Path};

use crate::files;

pub struct Profile {
    pub id: u32,
    pub persona: Option<String>,
}

impl fmt::Display for Profile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.persona {
            Some(name) => write!(formatter, "{name} ({})", self.id),
            None => self.id.fmt(formatter),
        }
    }
}

pub(super) fn read_names(root: &Path) -> Option<BTreeMap<u32, String>> {
    const MAX_BYTES: usize = 256 * 1024;
    let path = root.join("config").join("loginusers.vdf");
    let snapshot = files::read(&path, MAX_BYTES).ok()??;
    let text = str::from_utf8(&snapshot.bytes).ok()?;
    parse_names(text)
}

fn parse_names(text: &str) -> Option<BTreeMap<u32, String>> {
    const STEAM_ID64_BASE: u64 = 0x0110_0001_0000_0000;
    let document = keyvalues_parser::parse(text.trim_start_matches('\u{feff}')).ok()?;
    if !document.key.eq_ignore_ascii_case("users") {
        return None;
    }
    let users = document.value.get_obj()?;
    let mut names = BTreeMap::new();
    for (key, records) in &users.0 {
        let [record] = records.as_slice() else {
            continue;
        };
        let Some(id) = key
            .parse::<u64>()
            .ok()
            .and_then(|id| id.checked_sub(STEAM_ID64_BASE))
            .and_then(|id| u32::try_from(id).ok())
        else {
            continue;
        };
        if id == 0 || (STEAM_ID64_BASE + u64::from(id)).to_string() != key.as_ref() {
            continue;
        }
        let Some(record) = record.get_obj() else {
            continue;
        };
        let mut personae = record
            .0
            .iter()
            .filter(|(key, _)| key.eq_ignore_ascii_case("PersonaName"));
        let Some((_, values)) = personae.next() else {
            continue;
        };
        let [value] = values.as_slice() else { continue };
        if personae.next().is_some() {
            continue;
        }
        if let Some(name) = value.get_str().map(str::trim)
            && !name.is_empty()
            && !name.chars().any(char::is_control)
        {
            names.insert(id, name.to_owned());
        }
    }
    Some(names)
}
