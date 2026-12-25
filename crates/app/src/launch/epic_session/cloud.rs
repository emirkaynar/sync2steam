use std::path::{Component, Path};

#[derive(Debug, Eq, PartialEq)]
pub(super) enum Evidence {
    Waiting,
    Complete,
    CompleteAfterRetry,
    Unsafe,
}

impl Evidence {
    pub(super) fn ready(&self, retry_queue_idle: impl FnOnce() -> bool) -> bool {
        match self {
            Self::Complete => true,
            Self::CompleteAfterRetry => retry_queue_idle(),
            Self::Waiting | Self::Unsafe => false,
        }
    }
}

const PATCH: &str = "LogBuildPatchServices:";

pub(super) fn inspect_launch(
    log: &str,
    launched_at: &str,
    release: &str,
    pid: u32,
    install_directory: &Path,
) -> Evidence {
    let Some(directory) = install_directory.to_str().map(log_path) else {
        return Evidence::Unsafe;
    };
    let mut offset = 0;
    let mut fresh_offset = None;
    for line in log
        .split_inclusive('\n')
        .take_while(|line| line.ends_with('\n'))
    {
        if let Some(timestamp) = log_timestamp(line)
            && timestamp >= launched_at
        {
            let start = *fresh_offset.get_or_insert(offset);
            let launched_game = line
                .trim_end()
                .split_once("LogRunningAppService:")
                .and_then(|(_, event)| {
                    event
                        .trim_start()
                        .trim_start_matches("Display: ")
                        .strip_prefix("New foreground process [")
                })
                .and_then(process_record)
                .is_some_and(|(id, record)| id == pid && game_image(record, &directory).is_some());
            if launched_game {
                return inspect_session(
                    &log[start..offset],
                    &log[offset..],
                    release,
                    pid,
                    install_directory,
                );
            }
        }
        offset += line.len();
    }
    Evidence::Waiting
}

fn log_timestamp(line: &str) -> Option<&str> {
    let (stamp, _) = line.strip_prefix('[')?.split_once(']')?;
    (stamp.len() == 23
        && stamp.bytes().enumerate().all(|(index, byte)| match index {
            4 | 7 | 13 | 16 => byte == b'.',
            10 => byte == b'-',
            19 => byte == b':',
            _ => byte.is_ascii_digit(),
        }))
    .then_some(stamp)
}

fn patch_activity(startup: &str, session: &str) -> bool {
    if unfinished_startup_patch(startup) || session.contains(PATCH) {
        return true;
    }
    startup.lines().chain(session.lines()).any(|line| {
        ["LogChunkDownloader:", "LogInstallBundleManager:"]
            .iter()
            .any(|category| line.contains(category))
    })
}

fn unfinished_startup_patch(log: &str) -> bool {
    let mut seen = false;
    let mut started = false;
    let mut success = false;
    for event in log
        .lines()
        .filter_map(|line| line.split_once(PATCH).map(|(_, event)| event.trim()))
    {
        seen = true;
        if event == "Starting Installation" {
            if started {
                return true;
            }
            started = true;
        } else if let Some(result) = event.strip_prefix("Build Stat: ProcessSuccess: ") {
            if !started || success || result != "TRUE" {
                return true;
            }
            success = true;
        } else if event.starts_with("Error:") || (success && !event.starts_with("Build Stat: ")) {
            return true;
        }
    }
    seen && !success
}

fn inspect_session(
    startup: &str,
    session: &str,
    release: &str,
    pid: u32,
    install_directory: &Path,
) -> Evidence {
    if patch_activity(startup, session) {
        return Evidence::Unsafe;
    }
    let directory = install_directory.to_str().map(log_path);
    let mut observed_exit = false;
    let mut active_reporter = None;
    let mut pending = false;
    let mut complete = false;
    let startup_lines = startup.lines().map(|line| (line, false));
    let session_lines = session
        .split_inclusive('\n')
        .take_while(|line| line.ends_with('\n'))
        .map(|line| (line, true));
    for (line, after_startup) in startup_lines.chain(session_lines) {
        let line = line.trim_end();
        if let Some(event) = line
            .split_once("LogRunningAppService:")
            .map(|(_, event)| event.trim_start().trim_start_matches("Display: "))
        {
            if let Some(start) = event.strip_prefix("New foreground process [") {
                let Some((id, image)) = process_record(start) else {
                    return Evidence::Unsafe;
                };
                if id == pid && !observed_exit {
                    continue;
                }
                if complete
                    || active_reporter.is_some()
                    || !is_game_reporter(image, directory.as_deref())
                {
                    return Evidence::Unsafe;
                }
                active_reporter = Some(id);
            } else if let Some((id, image)) = event
                .strip_prefix("Dead foreground process [")
                .and_then(process_record)
            {
                if id == pid && after_startup {
                    observed_exit = true;
                } else if active_reporter == Some(id) {
                    if !is_game_reporter(image, directory.as_deref()) {
                        return Evidence::Unsafe;
                    }
                    active_reporter = None;
                }
            }
        }
        let Some((_, event)) = line.split_once("LogCloudSync: Cloud Sync: ") else {
            continue;
        };
        if let Some(app) = event.strip_prefix("Sync Started for ") {
            if app != release {
                return Evidence::Unsafe;
            }
            if !after_startup {
                continue;
            }
            if !observed_exit || pending {
                return Evidence::Unsafe;
            }
            pending = true;
            complete = false;
        } else if let Some((result, app)) = event
            .strip_prefix("Exiting Cloud Sync - ")
            .and_then(|event| event.split_once(" - AppName: "))
        {
            if app != release {
                return Evidence::Unsafe;
            }
            if !after_startup {
                continue;
            }
            if !pending || result != "SUCCESS" {
                return Evidence::Unsafe;
            }
            pending = false;
            complete = true;
        }
    }
    if complete && !pending && active_reporter.is_none() {
        Evidence::Complete
    } else {
        Evidence::Waiting
    }
}

fn process_record(event: &str) -> Option<(u32, &str)> {
    let (id, image) = event.split_once("] ")?;
    Some((id.parse().ok()?, image))
}

fn log_path(path: &str) -> String {
    path.strip_prefix(r"\\?\")
        .unwrap_or(path)
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

fn is_game_reporter(record: &str, directory: Option<&str>) -> bool {
    directory
        .and_then(|directory| game_image(record, directory))
        .is_some_and(|image| {
            Path::new(&image)
                .file_name()
                .is_some_and(|name| name == "crs-handler.exe")
        })
}

fn game_image(record: &str, directory: &str) -> Option<String> {
    let (image, app) = record.rsplit_once(" for app ")?;
    if log_path(app) != directory {
        return None;
    }
    let image = log_path(image);
    let relative = image.strip_prefix(directory)?.strip_prefix('\\')?;
    let path = Path::new(relative);
    (path.extension().is_some_and(|ext| ext == "exe")
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_))))
    .then(|| relative.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const RELEASE: &str = "ns:catalog:Artifact";
    const EXIT: &str = "[date]LogRunningAppService: Display: Dead foreground process [4242] C:/Games/Test.exe for app C:/Games\n";
    const START: &str = "[date]LogCloudSync: Cloud Sync: Sync Started for ns:catalog:Artifact\n";
    const SUCCESS: &str = "[date]LogCloudSync: Cloud Sync: Exiting Cloud Sync - SUCCESS - AppName: ns:catalog:Artifact\n";

    #[test]
    fn launch_boundary_comes_from_the_matching_fresh_process_record() {
        let stale = "[2026.11.23-20.49.50:709][ 10]LogRunningAppService: Display: New foreground process [4242] C:/Games/Test.exe for app C:/Games\n";
        let fresh = stale.replace("20.49.50", "21.49.50");
        let cutoff = "2026.11.23-21.49.42:000";
        let directory = Path::new(r"\\?\C:\Games");
        let inspect = |tail: &str| inspect_launch(tail, cutoff, RELEASE, 4242, directory);
        assert_eq!(
            inspect(&format!("{stale}{EXIT}{START}{SUCCESS}")),
            Evidence::Waiting
        );
        assert_eq!(
            inspect(&format!("{stale}{fresh}{EXIT}{START}{SUCCESS}")),
            Evidence::Complete
        );
        assert_eq!(
            inspect(&format!(
                "{}{EXIT}{START}{SUCCESS}",
                fresh.replace("C:/Games", "C:/Games2")
            )),
            Evidence::Waiting
        );
    }

    fn inspect(log: &str, release: &str, pid: u32) -> Evidence {
        inspect_session("", log, release, pid, Path::new(r"C:\Games"))
    }

    fn other_activity(startup: &str, session: &str, release: &str, pid: u32) -> bool {
        inspect_session(startup, session, release, pid, Path::new(r"C:\Games")) == Evidence::Unsafe
    }

    #[test]
    fn god_of_war_reporter_finishes_before_the_post_game_sync() {
        let directory = Path::new(r"\\?\C:\Games");
        let reporter = "[date]LogRunningAppService: Display: New foreground process [8042] C:/Games/crs-handler.exe for app C:/Games\n";
        let reporter_exit = "[date]LogRunningAppService: Display: Dead foreground process [8042] C:/Games/crs-handler.exe for app C:/Games\n";
        let finished = format!("{reporter}{EXIT}{reporter_exit}{START}{SUCCESS}");
        assert_eq!(
            inspect_session("", &finished, RELEASE, 4242, directory),
            Evidence::Complete
        );
        assert_eq!(
            inspect_session(
                "",
                &format!("{reporter}{EXIT}{START}{SUCCESS}"),
                RELEASE,
                4242,
                directory
            ),
            Evidence::Waiting
        );
        assert_eq!(
            inspect_session(
                "",
                &finished.replace("C:/Games/crs-handler.exe", "C:/Games2/crs-handler.exe"),
                RELEASE,
                4242,
                directory
            ),
            Evidence::Unsafe
        );
        assert_eq!(
            inspect_session(
                "",
                &finished.replace("SUCCESS", "FAILED"),
                RELEASE,
                4242,
                directory
            ),
            Evidence::Unsafe
        );
    }

    #[test]
    fn requires_a_fresh_success_after_the_tracked_process_exits() {
        assert_eq!(
            inspect(&format!("{EXIT}{START}{SUCCESS}"), RELEASE, 4242),
            Evidence::Complete
        );
        assert_eq!(
            inspect(&format!("{EXIT}{START}"), RELEASE, 4242),
            Evidence::Waiting
        );
        assert_eq!(
            inspect(
                &format!("{EXIT}{START}{}", SUCCESS.trim_end()),
                RELEASE,
                4242
            ),
            Evidence::Waiting
        );
        assert_eq!(
            inspect(&format!("{START}{SUCCESS}{EXIT}"), RELEASE, 4242),
            Evidence::Unsafe
        );
        assert_eq!(
            inspect(&format!("{EXIT}{SUCCESS}"), RELEASE, 4242),
            Evidence::Unsafe
        );
        assert_eq!(
            inspect(&format!("{EXIT}{START}{SUCCESS}"), RELEASE, 99),
            Evidence::Unsafe
        );
    }

    #[test]
    fn a_failure_other_activity_or_a_second_sync_blocks_shutdown() {
        let sync = format!("{EXIT}{START}{SUCCESS}");
        assert_eq!(
            inspect(&sync.replace("SUCCESS", "FAILED"), RELEASE, 4242),
            Evidence::Unsafe
        );
        assert_eq!(
            inspect(&format!("{sync}{START}"), RELEASE, 4242),
            Evidence::Waiting
        );
        assert_eq!(
            inspect(
                &format!(
                    "{sync}LogRunningAppService: Display: New foreground process [999] Other.exe\n"
                ),
                RELEASE,
                4242
            ),
            Evidence::Unsafe
        );
        assert_eq!(
            inspect(&sync.replace("ns:catalog", "other:catalog"), RELEASE, 4242),
            Evidence::Unsafe
        );
    }

    #[test]
    fn possible_launcher_work_before_game_detection_still_blocks_shutdown() {
        assert!(other_activity(
            "LogBuildPatchServices: Downloading\n",
            "",
            RELEASE,
            4242
        ));
        assert!(other_activity(
            "LogRunningAppService: Display: New foreground process [999] Other.exe\n",
            "",
            RELEASE,
            4242
        ));
        assert!(other_activity(
            "LogCloudSync: Cloud Sync: Sync Started for ns:catalog:OtherGame\n",
            "",
            RELEASE,
            4242
        ));
        assert!(!other_activity(
            &format!("{START}{SUCCESS}"),
            "",
            RELEASE,
            4242
        ));
    }

    #[test]
    fn one_proven_startup_verification_does_not_count_as_ongoing_work() {
        let patch = "LogBuildPatchServices: Starting Installation\nLogBuildPatchServices: Verifying install\nLogBuildPatchServices: Build Stat: ProcessSuccess: TRUE\nLogBuildPatchServices: Build Stat: ProcessExecuteTime: 1.0\n";
        assert!(!other_activity(patch, "", RELEASE, 4242));
        assert!(other_activity("", patch, RELEASE, 4242));
        assert!(other_activity(
            &format!("{patch}{patch}"),
            "",
            RELEASE,
            4242
        ));
        assert!(other_activity(
            &patch.replace("TRUE", "FALSE"),
            "",
            RELEASE,
            4242
        ));
        assert!(other_activity(
            "LogBuildPatchServices: Build Stat: ProcessSuccess: TRUE\n",
            "",
            RELEASE,
            4242
        ));
    }
}
