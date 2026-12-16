//! Preview's per-process log and release-scoped exit events.
use std::{
    fs,
    path::{Path, PathBuf},
};

use chrono::{DateTime, NaiveDateTime, Utc};

use super::{cloud::Evidence, state};

const WINDOWS_EPOCH: u64 = 116_444_736_000_000_000;
const TICKS_PER_SECOND: u64 = 10_000_000;
const MAX_LOG_FILES: usize = 256;

fn utc(ticks: u64) -> Option<DateTime<Utc>> {
    let ticks = ticks.checked_sub(WINDOWS_EPOCH)?;
    DateTime::from_timestamp(
        (ticks / TICKS_PER_SECOND).try_into().ok()?,
        ((ticks % TICKS_PER_SECOND) * 100) as u32,
    )
}

pub(super) fn log_path(root: &Path, launcher_started: u64, game_started: u64) -> Option<PathBuf> {
    let first = utc(launcher_started)?.timestamp();
    let last = utc(game_started)?.timestamp();
    let directory = root.join("logs");
    state::safe_path(&directory).ok()?;
    let mut matching = None;
    for (index, entry) in fs::read_dir(directory).ok()?.enumerate() {
        if index >= MAX_LOG_FILES {
            return None;
        }
        let entry = entry.ok()?;
        let name = entry.file_name();
        let Some(stamp) = name.to_str().and_then(|name| {
            name.strip_prefix("EpicGamesLauncher_")?
                .strip_suffix(".log")
        }) else {
            continue;
        };
        let Ok(stamp) = NaiveDateTime::parse_from_str(stamp, "%Y-%m-%d_%H-%M-%S") else {
            continue;
        };
        if (first..=last).contains(&stamp.and_utc().timestamp()) {
            if matching.is_some() || !entry.file_type().ok()?.is_file() {
                return None;
            }
            let path = entry.path();
            state::safe_path(&path).ok()?;
            matching = Some(path);
        }
    }
    matching
}

pub(super) struct Session<'a> {
    release: &'a str,
    first_pid: u32,
    opened: DateTime<Utc>,
    exited: DateTime<Utc>,
}

impl<'a> Session<'a> {
    pub(super) fn new(release: &'a str, first_pid: u32, opened: u64, exited: u64) -> Option<Self> {
        Some(Self {
            release,
            first_pid,
            opened: utc(opened)?,
            exited: utc(exited)?,
        })
    }

    pub(super) fn inspect(&self, log: &str) -> Evidence {
        let mut stage = Stage::Opening;
        let mut update_check = false;
        let mut self_update_check = false;
        let mut self_update_initializing = false;
        let mut queue_empty = false;

        for line in log
            .split_inclusive('\n')
            .filter(|line| line.ends_with('\n'))
        {
            let Some((stamp, rest)) = line.split_once(' ') else {
                continue;
            };
            let Ok(stamp) = DateTime::parse_from_rfc3339(stamp) else {
                continue;
            };
            if stamp < self.opened {
                continue;
            }
            let Some((target, fields)) = rest.trim_start().split_once(": ") else {
                continue;
            };
            // The spawn request prints an unescaped command after the release and file path.
            // Read the structured prefix so quotes in that command cannot hide the event.
            let fields = if target.ends_with("eglv2_lib::commands::games") {
                fields
                    .split_once(" file_path=")
                    .map_or(fields, |(prefix, _)| prefix)
            } else {
                fields
            };
            let Some(category) = field(fields, "category") else {
                continue;
            };
            let matches_release = || field(fields, "app_id") == Some(self.release);

            match category {
                "Launch.Requested" if stage == Stage::Opening && matches_release() => {
                    stage = Stage::Requested
                }
                "Launch.GameSpawning" if stage == Stage::Requested && matches_release() => {
                    stage = Stage::Spawning
                }
                "Launch.Spawned"
                    if stage == Stage::Spawning
                        && field(fields, "pid").and_then(|pid| pid.parse().ok())
                            == Some(self.first_pid) =>
                {
                    stage = Stage::Running;
                }
                "Launch.SessionEnded"
                    if stage == Stage::Running
                        && matches_release()
                        && stamp >= self.exited
                        && field(fields, "result") == Some("exited") =>
                {
                    stage = Stage::Exited
                }
                "CloudSaves.PullBeforeLaunch"
                    if stage == Stage::Requested
                        && matches_release()
                        && matches!(
                            field(fields, "result"),
                            Some("up_to_date" | "pulled" | "not_supported" | "disabled")
                        ) => {}
                "CloudSaves.UploadAttempted" | "CloudSaves.Uploaded"
                    if stage == Stage::Exited && matches_release() && stamp >= self.exited => {}
                "CloudSaves.UploadFinished"
                    if stage == Stage::Exited
                        && matches_release()
                        && stamp >= self.exited
                        && matches!(
                            field(fields, "result"),
                            Some(
                                "uploaded"
                                    | "unchanged"
                                    | "nothing_to_upload"
                                    | "not_supported"
                                    | "disabled"
                            )
                        ) =>
                {
                    stage = Stage::Synced;
                }
                "Launch.Requested"
                | "Launch.GameSpawning"
                | "Launch.Spawned"
                | "Launch.SessionEnded"
                | "CloudSaves.PullBeforeLaunch"
                | "CloudSaves.UploadAttempted"
                | "CloudSaves.UploadFinished" => return Evidence::Unsafe,

                // Additional progress events for this release can precede the terminal result.
                category
                    if category.starts_with("CloudSaves.")
                        && matches_release()
                        && matches!(
                            stage,
                            Stage::Requested | Stage::Spawning | Stage::Running | Stage::Exited
                        )
                        && !matches!(
                            field(fields, "result"),
                            Some(
                                "cloud_moved"
                                    | "conflict"
                                    | "failed"
                                    | "account_changed"
                                    | "skipped_offline"
                                    | "over_size_cap"
                            )
                        ) => {}

                "Download.QueueJournalLoaded" | "Download.RowsServed" => {
                    if field(fields, "count") != Some("0") {
                        return Evidence::Unsafe;
                    }
                    queue_empty = true;
                }
                "Update.CheckStarted" => update_check = true,
                "Update.CheckScheduled" => update_check = false,
                "SelfUpdate.Startup.CheckStarted" => self_update_check = true,
                "SelfUpdate.Startup.NoBundleFound" => self_update_check = false,
                "SelfUpdate.Init.Started" => self_update_initializing = true,
                "SelfUpdate.Init.Completed" => self_update_initializing = false,
                "Download.PlayGateStartupPass" | "Download.LaunchReconcileFinished" => {
                    if field(fields, "count") != Some("0") {
                        return Evidence::Unsafe;
                    }
                }
                // These are read-only bookkeeping or metadata stages from a clean Preview launch.
                "Download.AutoUpdateActivityRead"
                | "Download.BatchAppInfoFetch"
                | "Download.FabUpdateNoInstalls"
                | "Download.RetryCanceledUpdatesSet"
                | "Download.TransportChosen"
                | "Download.UpdateCheckUpToDate"
                | "Install.Arp.EntriesCollected"
                | "Install.Arp.Reconciled"
                | "Install.DiskSizeCache.Loaded"
                | "Install.Records.ExecutableCheckCompleted"
                | "Install.Records.UnplayableSweepFinished"
                | "Update.AssetEnumerationRequested"
                | "Update.AssetEnumerationReturned"
                | "Update.CadenceResolved"
                | "Update.CheckWokenEarly"
                | "Update.ExitCheckScheduled"
                | "Update.InitialCheckDelayed"
                | "Update.RetryCanceledSettingPushed"
                | "SelfUpdate.StableTarget.Read"
                | "SelfUpdate.FlagsHeldForVersion"
                | "SelfUpdate.Init.VersionResolved"
                | "SelfUpdate.Init.DevOverrideRequested"
                | "SelfUpdate.DevOverrideRead"
                | "SelfUpdate.DisabledRead"
                | "SelfUpdate.FlagsHeldForInit"
                | "SelfUpdate.Init.DevOverrideResolved"
                | "SelfUpdate.FlagsForwarded"
                | "SelfUpdate.StaleDownloadCancelled"
                | "SelfUpdate.DecisionChanged"
                | "SelfUpdate.SessionBegun" => {}
                category
                    if [
                        "CloudSaves.",
                        "Download.",
                        "Install.",
                        "Update.",
                        "SelfUpdate.",
                        "App.SelfUpdate.",
                    ]
                    .iter()
                    .any(|prefix| category.starts_with(prefix)) =>
                {
                    return Evidence::Unsafe;
                }
                _ => {}
            }
        }
        if stage == Stage::Synced
            && queue_empty
            && !update_check
            && !self_update_check
            && !self_update_initializing
        {
            Evidence::Complete
        } else {
            Evidence::Waiting
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Stage {
    Opening,
    Requested,
    Spawning,
    Running,
    Exited,
    Synced,
}

/// Find a tracing field without interpreting text inside quoted values as fields.
fn field<'a>(fields: &'a str, key: &str) -> Option<&'a str> {
    let mut quoted = false;
    let mut escaped = false;
    let mut start = 0;
    let mut value = None;
    for (end, byte) in fields.bytes().chain(std::iter::once(b' ')).enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        match byte {
            b'\\' if quoted => escaped = true,
            b'"' => quoted = !quoted,
            byte if byte.is_ascii_whitespace() && !quoted => {
                if let Some((name, raw)) = fields[start..end].split_once('=')
                    && name == key
                {
                    if value.is_some() {
                        return None;
                    }
                    value = Some(
                        raw.strip_prefix('"')
                            .and_then(|v| v.strip_suffix('"'))
                            .unwrap_or(raw),
                    );
                }
                start = end + 1;
            }
            _ => {}
        }
    }
    if quoted { None } else { value }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Redacted event order and field shapes from two Windows Preview 0.132.0 runs.
    const START: &str = concat!(
        "2026-12-09T22:37:54.100000Z  INFO eglv2_lib::download::queue_journal: Queue journal loaded version=1 category=Download.QueueJournalLoaded count=0\n",
        "2026-12-09T22:37:54.297446Z  INFO eglv2_lib::commands::games: Launch requested category=Launch.Requested app_id=ns:item:Game count=0\n",
        "2026-12-09T22:37:54.565065Z  INFO eglv2_lib::cloud_saves::gate: Pull before launch outcome=NotSupported category=CloudSaves.PullBeforeLaunch app_id=ns:item:Game result=not_supported\n",
        "2026-12-09T22:37:55.003341Z  INFO eglv2_lib::commands::games: Spawning game process category=Launch.GameSpawning app_id=ns:item:Game file_path=C:\\Fixture Game\\game.exe count=1 command_line=\"category=other app_id=bad\n",
        "2026-12-09T22:37:55.059752Z DEBUG eglv2_lib::child_launch: Spawned pid=1234 args=[] current_dir=\"C:\\\\Fixture Game\" category=Launch.Spawned mode=direct file_path=\"game.exe\"\n",
    );
    const EXIT: &str = "2026-12-09T22:38:12.249108Z  INFO eglv2_lib::child_launch::session_outcome: Game session ended exit_code_hex=0 category=Launch.SessionEnded app_id=ns:item:Game result=exited exit_code=0 duration_ms=17000\n";
    const CLOUD: &str = concat!(
        "2026-12-09T22:38:12.254592Z DEBUG eglv2_lib::cloud_saves: Cloud upload attempted outcome=NotSupported category=CloudSaves.UploadAttempted app_id=ns:item:Game attempt=0 result=not_supported\n",
        "2026-12-09T22:38:12.254621Z DEBUG eglv2_lib::cloud_saves: Cloud upload finished outcome=NotSupported category=CloudSaves.UploadFinished app_id=ns:item:Game attempt=0 result=not_supported\n",
    );

    fn ticks_at(date: &str) -> u64 {
        let date = DateTime::parse_from_rfc3339(date).unwrap();
        WINDOWS_EPOCH
            + date.timestamp() as u64 * TICKS_PER_SECOND
            + u64::from(date.timestamp_subsec_nanos() / 100)
    }

    fn session() -> Session<'static> {
        Session::new(
            "ns:item:Game",
            1234,
            ticks_at("2026-12-09T22:37:53Z"),
            ticks_at("2026-12-09T22:38:12.240000Z"),
        )
        .unwrap()
    }

    #[test]
    fn preview_accepts_a_terminal_result_after_the_matching_game_exits() {
        let session = session();
        for result in [
            "not_supported",
            "uploaded",
            "unchanged",
            "nothing_to_upload",
            "disabled",
        ] {
            let log = format!(
                "{START}{EXIT}{}",
                CLOUD.replace("result=not_supported", &format!("result={result}"))
            );
            assert_eq!(session.inspect(&log), Evidence::Complete, "{result}");
        }
        assert_eq!(
            session.inspect(&format!("{START}{EXIT}")),
            Evidence::Waiting
        );
        let log = format!("{START}{EXIT}{}", CLOUD.trim_end());
        assert_eq!(session.inspect(&log), Evidence::Waiting);
    }

    #[test]
    fn preview_refuses_stale_ambiguous_or_failed_exit_evidence() {
        let session = session();
        let log = format!("{START}{EXIT}{CLOUD}");
        for wrong in [
            log.replace("pid=1234", "pid=4321"),
            log.replace("22:38:12.249108", "22:38:12.239999"),
            format!(
                "{START}{EXIT}{}",
                CLOUD.replace("app_id=ns:item:Game", "app_id=ns:item:Other")
            ),
            format!(
                "{START}{EXIT}{}",
                CLOUD.replace("result=not_supported", "result=failed")
            ),
            format!(
                "{log}2026-12-09T22:38:13Z INFO eglv2_lib::commands::games: Request category=Launch.Requested app_id=ns:item:Game\n"
            ),
        ] {
            assert_eq!(session.inspect(&wrong), Evidence::Unsafe);
        }
    }

    #[test]
    fn preview_waits_for_update_checks_and_skips_launchers_with_download_activity() {
        let session = session();
        let log = format!("{START}{EXIT}{CLOUD}");
        let busy = format!(
            "{log}2026-12-09T22:38:13Z INFO eglv2_lib: Check started category=Update.CheckStarted count=5\n"
        );
        assert_eq!(session.inspect(&busy), Evidence::Waiting);
        assert_eq!(session.inspect(&format!("{busy}2026-12-09T22:38:14Z INFO eglv2_lib: Scheduled category=Update.CheckScheduled\n")), Evidence::Complete);
        assert_eq!(
            session
                .inspect(&log.replace("QueueJournalLoaded count=0", "QueueJournalLoaded count=1")),
            Evidence::Unsafe
        );
        assert_eq!(
            session.inspect(&format!(
                "{log}2026-12-09T22:38:13Z INFO eglv2_lib: Write category=Download.ChunkStarted\n"
            )),
            Evidence::Unsafe
        );
    }

    #[test]
    fn cloud_progress_must_belong_to_this_release_and_still_needs_a_terminal_result() {
        let session = session();
        let progress = "2026-12-09T22:38:12.250000Z DEBUG eglv2_lib::cloud_saves: Packing saves category=CloudSaves.Packing app_id=ns:item:Game\n";
        assert_eq!(
            session.inspect(&format!("{START}{EXIT}{progress}")),
            Evidence::Waiting
        );
        assert_eq!(
            session.inspect(&format!("{START}{EXIT}{progress}{CLOUD}")),
            Evidence::Complete
        );
        let other = progress.replace("ns:item:Game", "ns:item:Other");
        assert_eq!(
            session.inspect(&format!("{START}{EXIT}{other}{CLOUD}")),
            Evidence::Unsafe
        );
        assert_eq!(
            session.inspect(&format!("{START}{EXIT}{CLOUD}{progress}")),
            Evidence::Unsafe
        );
    }

    #[test]
    fn log_selection_matches_only_a_unique_file_in_this_launch_window() {
        let root = tempfile::tempdir().unwrap();
        let logs = root.path().join("logs");
        fs::create_dir(&logs).unwrap();
        let log = logs.join("EpicGamesLauncher_2026-12-09_22-37-53.log");
        fs::write(logs.join("EpicGamesLauncher_2026-12-09_22-32-43.log"), "").unwrap();
        fs::write(&log, "").unwrap();
        let started = ticks_at("2026-12-09T22:37:53.123456Z");
        let game = ticks_at("2026-12-09T22:37:55.123456Z");
        assert_eq!(log_path(root.path(), started, game), Some(log));
        fs::write(logs.join("EpicGamesLauncher_2026-12-09_22-37-54.log"), "").unwrap();
        assert_eq!(log_path(root.path(), started, game), None);
    }
}
