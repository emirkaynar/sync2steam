//! Preview's per-process log and release-scoped exit events.
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::SystemTime,
};

use chrono::{DateTime, NaiveDateTime, Utc};
use serde::{Deserialize, de::IgnoredAny};

use super::{cloud::Evidence, state};

const WINDOWS_EPOCH: u64 = 116_444_736_000_000_000;
const TICKS_PER_SECOND: u64 = 10_000_000;
const MAX_LOG_FILES: usize = 256;
const MAX_RETRY_QUEUE_BYTES: u64 = 4096;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RetryQueue {
    accounts: BTreeMap<String, IgnoredAny>,
}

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
        let mut packed_chunks = None;
        let mut saw_retry = false;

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
                "CloudSaves.BuildPacked"
                    if stage == Stage::Exited
                        && stamp >= self.exited
                        && target.ends_with(" eglv2_lib::cloud_saves::packer")
                        && (matches_release()
                            || !fields
                                .split_ascii_whitespace()
                                .any(|field| field.starts_with("app_id=")))
                        && packed_chunks.is_none() =>
                {
                    let Some(chunks) =
                        field(fields, "new_chunks").and_then(|n| n.parse::<u64>().ok())
                    else {
                        return Evidence::Unsafe;
                    };
                    // Preview omits the release from this event. Require the same
                    // chunk count on the tracked release's subsequent upload.
                    packed_chunks = Some(chunks);
                }
                "CloudSaves.Uploaded"
                    if stage == Stage::Exited && matches_release() && stamp >= self.exited =>
                {
                    if packed_chunks.take().is_some_and(|chunks| {
                        field(fields, "chunk_count").and_then(|n| n.parse().ok()) != Some(chunks)
                    }) {
                        return Evidence::Unsafe;
                    }
                }
                "CloudSaves.UploadAttempted" | "CloudSaves.CleanedUp"
                    if stage == Stage::Exited && matches_release() && stamp >= self.exited => {}
                "CloudSaves.UploadFinished"
                    if stage == Stage::Exited
                        && matches_release()
                        && stamp >= self.exited
                        && packed_chunks.is_none()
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
                "CloudSaves.OwedRetryStarted"
                    if stamp < self.exited
                        && target.ends_with(" eglv2_lib::cloud_saves")
                        && !fields
                            .split_ascii_whitespace()
                            .any(|field| field.starts_with("app_id="))
                        && field(fields, "count")
                            .and_then(|n| n.parse::<u32>().ok())
                            .is_some_and(|count| count > 0) =>
                {
                    saw_retry = true;
                }
                "Launch.Requested"
                | "Launch.GameSpawning"
                | "Launch.Spawned"
                | "Launch.SessionEnded"
                | "CloudSaves.PullBeforeLaunch"
                | "CloudSaves.BuildPacked"
                | "CloudSaves.Uploaded"
                | "CloudSaves.UploadAttempted"
                | "CloudSaves.CleanedUp"
                | "CloudSaves.OwedRetryStarted"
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
                "Download.ConcurrencyInit" | "Install.PreauthClaimNoRequest"
                    if stage == Stage::Opening => {}
                "Download.PlayGateStartupPass" | "Download.LaunchReconcileFinished" => {
                    if field(fields, "count") != Some("0") {
                        return Evidence::Unsafe;
                    }
                }
                "Download.ChunkSubdirDerived"
                | "Download.ComputedBuildIdUsed"
                | "Download.ManifestChunkListParsing"
                | "Download.ManifestCustomFieldsParsed"
                | "Download.ManifestFileListParsing"
                | "Download.ManifestParsed"
                    if target.ends_with(" eglv2_lib::download::manifest") => {}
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
            if saw_retry {
                Evidence::CompleteAfterRetry
            } else {
                Evidence::Complete
            }
        } else {
            Evidence::Waiting
        }
    }

    pub(super) fn retry_queue_idle(&self, root: &Path) -> bool {
        let path = root.join("cloud-saves/pending.json");
        let Some(file) = super::open_log(&path) else {
            return false;
        };
        let (Some(identity), Ok(before)) = (super::file_identity(&file), file.metadata()) else {
            return false;
        };
        let Ok(modified) = before.modified() else {
            return false;
        };
        // The queue must have been rewritten after the game exited. A snapshot
        // from before the exit cannot clear a retry seen earlier in the log.
        if modified < SystemTime::from(self.exited)
            || modified > SystemTime::now()
            || before.len() > MAX_RETRY_QUEUE_BYTES
        {
            return false;
        }
        let mut bytes = Vec::with_capacity(before.len() as usize);
        if file
            .take(MAX_RETRY_QUEUE_BYTES + 1)
            .read_to_end(&mut bytes)
            .ok()
            != Some(before.len() as usize)
            || !serde_json::from_slice::<RetryQueue>(&bytes)
                .is_ok_and(|queue| queue.accounts.is_empty())
        {
            return false;
        }
        // Preview replaces this file. Check the current path as well as the
        // snapshot read above so a replacement cannot inherit its result.
        super::open_log(&path).is_some_and(|current| {
            super::file_identity(&current) == Some(identity)
                && current.metadata().is_ok_and(|after| {
                    after.len() == before.len() && after.modified().ok() == Some(modified)
                })
        })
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
    fn preview_139_metadata_and_packing_still_require_a_confirmed_idle_exit() {
        let metadata = concat!(
            "2026-12-09T22:37:53.100000Z INFO eglv2_lib::download::adaptive: Initialized category=Download.ConcurrencyInit mode=adaptive concurrency=24\n",
            "2026-12-09T22:37:53.200000Z INFO eglv2_lib::preauth_install: No request category=Install.PreauthClaimNoRequest\n",
            "2026-12-09T22:37:53.300000Z DEBUG eglv2_lib::download::manifest: Parsed category=Download.ManifestParsed app_id=ns:item:Game file_count=2\n",
        );
        let packed = "2026-12-09T22:38:12.250000Z DEBUG eglv2_lib::cloud_saves::packer: Packed category=CloudSaves.BuildPacked new_chunks=2\n";
        let uploaded = "2026-12-09T22:38:12.251000Z INFO eglv2_lib::cloud_saves::upload: Uploaded category=CloudSaves.Uploaded app_id=ns:item:Game chunk_count=2\n";
        let cleaned = "2026-12-09T22:38:12.252000Z INFO eglv2_lib::cloud_saves::upload: Cleaned category=CloudSaves.CleanedUp app_id=ns:item:Game\n";
        let cloud = CLOUD.replace("result=not_supported", "result=uploaded");
        let prefix = format!("{metadata}{START}{EXIT}{packed}");
        let complete = format!("{prefix}{uploaded}{cleaned}{cloud}");
        assert_eq!(session().inspect(&complete), Evidence::Complete);
        assert_eq!(
            session().inspect(&format!("{prefix}{uploaded}{cleaned}")),
            Evidence::Waiting
        );
        assert_eq!(
            session().inspect(&format!("{prefix}{cloud}")),
            Evidence::Unsafe
        );
        assert_eq!(
            session().inspect(&complete.replace("chunk_count=2", "chunk_count=3")),
            Evidence::Unsafe
        );
        assert_eq!(
            session()
                .inspect(&complete.replace("new_chunks=2", "new_chunks=2 app_id=ns:item:Other")),
            Evidence::Unsafe
        );
        assert_eq!(
            session().inspect(
                &complete.replace(cleaned, &cleaned.replace("ns:item:Game", "ns:item:Other"))
            ),
            Evidence::Unsafe
        );
        let busy = [
            "Download.RowsServed count=1",
            "Download.ChunkStarted",
            "CloudSaves.OwedRetryStarted count=1",
            "CloudSaves.OwedRetryStarted app_id=ns:item:Game count=1",
            "CloudSaves.OwedRetryStarted",
        ];
        for event in busy {
            let line = format!("2026-12-09T22:38:11Z INFO eglv2_lib: Activity category={event}\n");
            let log = format!("{metadata}{START}{line}{EXIT}{packed}{uploaded}{cleaned}{cloud}");
            assert_eq!(session().inspect(&log), Evidence::Unsafe, "{event}");
        }
    }

    #[test]
    fn historical_retry_requires_a_fresh_empty_queue_and_a_matching_post_exit_result() {
        let session = session();
        let root = tempfile::tempdir().unwrap();
        let queue = root.path().join("cloud-saves/pending.json");
        fs::create_dir(queue.parent().unwrap()).unwrap();
        let retry = "2026-12-09T22:38:09Z DEBUG eglv2_lib::cloud_saves: Retrying owed uploads category=CloudSaves.OwedRetryStarted count=1\n";
        let cloud = CLOUD.replace("result=not_supported", "result=uploaded");
        let completed = format!("{START}{retry}{EXIT}{cloud}");
        let evidence = session.inspect(&completed);
        let ready = || evidence.ready(|| session.retry_queue_idle(root.path()));
        assert_eq!(evidence, Evidence::CompleteAfterRetry);
        assert!(!ready());
        assert_eq!(
            session.inspect(&format!("{START}{retry}{EXIT}")),
            Evidence::Waiting
        );

        let write = |contents, modified| {
            fs::write(&queue, contents).unwrap();
            fs::OpenOptions::new()
                .write(true)
                .open(&queue)
                .unwrap()
                .set_times(fs::FileTimes::new().set_modified(modified))
                .unwrap();
        };
        let after_exit = SystemTime::from(session.exited) + std::time::Duration::from_secs(1);
        write(r#"{"accounts":{}}"#, SystemTime::from(session.opened));
        assert!(!ready());
        for unsafe_queue in [
            r#"{"accounts":{"fixture":[]}}"#,
            r#"{"accounts":[]}"#,
            r#"{"accounts":{},"unknown":true}"#,
            r#"{"accounts":{},"accounts":{}}"#,
            "{",
        ] {
            write(unsafe_queue, after_exit);
            assert!(!ready());
        }
        write(r#"{"accounts":{}}"#, after_exit);
        assert!(ready());

        let late = retry.replace("22:38:09Z", "22:38:13Z");
        assert_eq!(
            session.inspect(&format!("{completed}{late}")),
            Evidence::Unsafe
        );
        let active_download = "2026-12-09T22:38:13Z INFO eglv2_lib: Download queue category=Download.RowsServed count=1\n";
        assert_eq!(
            session.inspect(&format!("{completed}{active_download}")),
            Evidence::Unsafe
        );
        write(r#"{"accounts":{"fixture":[]}}"#, after_exit);
        assert!(!ready());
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
