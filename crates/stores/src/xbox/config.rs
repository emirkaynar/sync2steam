use std::path::PathBuf;

use super::valid_product_id;

pub(super) struct Config {
    pub store_id: String,
    pub name: String,
    pub publisher: String,
    pub app_ids: Vec<String>,
}

pub(super) fn valid_app_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
}

pub(super) fn config(data: &[u8]) -> Option<Config> {
    let xml = std::str::from_utf8(data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data)).ok()?;
    let tree = roxmltree::Document::parse_with_options(
        xml,
        roxmltree::ParsingOptions {
            nodes_limit: 8192,
            ..Default::default()
        },
    )
    .ok()?;
    let game = tree.root_element();
    if !game.has_tag_name("Game") {
        return None;
    }
    let child = |tag| {
        let mut matches = game.children().filter(|node| node.has_tag_name(tag));
        matches.next().filter(|_| matches.next().is_none())
    };
    let identity = child("Identity")?;
    let store_id = child("StoreId")?.text()?.trim();
    let name = identity.attribute("Name")?;
    let publisher = identity.attribute("Publisher")?;
    if !valid_product_id(store_id)
        || !(3..=50).contains(&name.len())
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        || publisher.is_empty()
        || publisher.len() > 8192
        || publisher.chars().any(char::is_control)
    {
        return None;
    }
    let list = child("ExecutableList")?;
    let app_ids = list
        .children()
        .filter(|node| node.has_tag_name("Executable"))
        .map(|exe| {
            exe.attribute("Id")
                .filter(|id| valid_app_id(id))
                .map(str::to_ascii_lowercase)
        })
        .collect::<Option<Vec<_>>>()?;
    (!app_ids.is_empty() && app_ids.len() <= 32).then(|| Config {
        store_id: store_id.to_owned(),
        name: name.to_ascii_lowercase(),
        publisher: publisher.to_owned(),
        app_ids,
    })
}

pub(super) fn gaming_roots(data: &[u8]) -> Option<Vec<PathBuf>> {
    let count = u32::from_le_bytes(data.get(4..8)?.try_into().ok()?);
    if !data.starts_with(b"RGBX")
        || !(1..=16).contains(&count)
        || !data.len().is_multiple_of(2)
        || !data.ends_with(&[0, 0])
    {
        return None;
    }
    let words: Vec<_> = data[8..]
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(u16::from_le_bytes)
        .collect();
    let mut paths = words.split(|word| *word == 0);
    let mut roots = Vec::new();
    for _ in 0..count {
        let path = String::from_utf16(paths.next()?).ok()?;
        let path = path.strip_prefix('\\').unwrap_or(&path);
        let mut root = PathBuf::new();
        for component in path.split('\\') {
            if component.is_empty()
                || matches!(component, "." | "..")
                || component.ends_with(['.', ' '])
                || component.contains(['/', ':', '<', '>', '"', '|', '?', '*'])
                || component.chars().any(char::is_control)
            {
                return None;
            }
            root.push(component);
        }
        roots.push(root);
    }
    paths.all(|remaining| remaining.is_empty()).then_some(roots)
}
