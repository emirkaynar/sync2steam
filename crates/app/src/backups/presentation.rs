use sync2steam_steam::BackupSummary;

pub(super) fn backup_date(timestamp: Option<u64>) -> Option<String> {
    let time = chrono::DateTime::from_timestamp(i64::try_from(timestamp?).ok()?, 0)?;
    #[cfg(windows)]
    let time = time.with_timezone(&chrono::Local);
    Some(time.format("%-d %B %Y at %H:%M:%S %Z").to_string())
}

pub(super) fn update_description(summary: Option<BackupSummary>) -> String {
    let Some(summary) = summary else {
        return "Steam files updated".into();
    };
    let mut parts = Vec::new();
    for (count, one, many) in [
        (summary.games_added, "game added", "games added"),
        (summary.games_removed, "game removed", "games removed"),
        (
            summary.artwork_added,
            "artwork file added",
            "artwork files added",
        ),
        (
            summary.artwork_removed,
            "artwork file removed",
            "artwork files removed",
        ),
        (
            summary.artwork_replaced,
            "artwork file replaced",
            "artwork files replaced",
        ),
        (
            summary.collections_changed,
            "collection changed",
            "collections changed",
        ),
    ] {
        if count > 0 {
            parts.push(format!("{count} {}", if count == 1 { one } else { many }));
        }
    }
    if parts.is_empty() {
        "Steam files updated".into()
    } else {
        parts.join(" · ")
    }
}

pub(super) fn file_groups(files: &[String]) -> Vec<String> {
    let mut paths = Vec::new();
    let mut grid = 0;
    let mut app = 0;
    for file in files {
        if file.starts_with("config/grid/") {
            grid += 1;
        } else if file.starts_with("Application state/") {
            app += 1;
        } else {
            paths.push(file.clone());
        }
    }
    for (count, folder) in [(grid, "config/grid/"), (app, "Application state/")] {
        if count > 0 {
            paths.push(format!(
                "{count} {} in {folder}",
                if count == 1 { "file" } else { "files" }
            ));
        }
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_details_group_art_and_state_without_hiding_steam_config_paths() {
        assert_eq!(
            file_groups(&[
                "config/grid/1.png".into(),
                "config/grid/2.png".into(),
                "config/cloudstorage/cloud-storage-namespace-1.json".into(),
                "Application state/ownership.json".into(),
            ]),
            [
                "config/cloudstorage/cloud-storage-namespace-1.json",
                "2 files in config/grid/",
                "1 file in Application state/",
            ]
        );
    }
}
