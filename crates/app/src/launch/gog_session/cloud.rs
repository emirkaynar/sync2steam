//! Positive post-exit evidence from one cold Galaxy client session.

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum Evidence {
    #[default]
    Waiting,
    Complete,
    Unsafe,
}

#[derive(Clone, Copy, Default, PartialEq, PartialOrd)]
enum Phase {
    #[default]
    BeforeGame,
    Running,
    Closed,
    SyncRequested,
    SyncStarted,
    SyncSucceeded,
    SyncRecorded,
}

const PARTIAL_PRELAUNCH_SUCCESS: &str = "succeeded but it was not full (push & pull). Will not change last cloud sync success or failure timestamps.";

pub(super) fn inspect(log: &str, product: u64, process: u32) -> Evidence {
    let product = product.to_string();
    let release = format!("gog_{product}");
    let pid = process.to_string();
    let stored =
        format!("Cloud sync for product {product} succeeded. Saving last success timestamp (");
    let cloud_prefix = format!("Cloud sync for product '{product}' ");
    let cloud_detail = format!("Cloud sync for product {product} ");
    let requested = format!("Requesting cloud sync for product '{product}' ");
    let mut phase = Phase::BeforeGame;
    let mut prelaunch_success = false;
    let mut no_game_playing = false;
    let mut pending_product_checks = 0_u32;

    for line in log.lines() {
        let Some((_, event)) = line.split_once("][galaxy_client]: ") else {
            continue;
        };
        if let Some((id, started)) = line_value(event, "The game ", " has started with PID ") {
            if phase != Phase::BeforeGame
                || (id != product && id != release)
                || !started
                    .split_once(" and is ")
                    .is_some_and(|(actual, elevated)| {
                        actual == pid && matches!(elevated, "not elevated." | "elevated.")
                    })
            {
                return Evidence::Unsafe;
            }
            phase = Phase::Running;
        } else if let Some(id) = quoted(event, "The game '", "' is closed.") {
            if id != release || phase != Phase::Running {
                return Evidence::Unsafe;
            }
            phase = Phase::Closed;
        } else if let Some(id) = quoted(
            event,
            "Scheduling presence update: currently played game changed to '",
            "'.",
        ) {
            if id == "none" {
                no_game_playing = phase >= Phase::Closed;
            } else if (id == release || id == product) && phase <= Phase::Running {
                no_game_playing = false;
            } else {
                return Evidence::Unsafe;
            }
        } else if let Some(id) = quoted(event, "Starting cloud sync after game '", "' ended.") {
            if id != release || phase != Phase::Closed {
                return Evidence::Unsafe;
            }
            phase = Phase::SyncRequested;
        } else if let Some(id) = quoted(event, "Started storage sync for product '", "'.") {
            if id != product {
                return Evidence::Unsafe;
            }
            // A pre-launch download can use the same status lines. It provides
            // no completion evidence for the game's later upload.
            if phase == Phase::SyncRequested {
                phase = Phase::SyncStarted;
            } else if phase >= Phase::Closed {
                return Evidence::Unsafe;
            }
            prelaunch_success = false;
        } else if let Some(result) = event.strip_prefix(&cloud_prefix) {
            if phase >= Phase::Closed {
                if result != "succeeded." || phase != Phase::SyncStarted {
                    return Evidence::Unsafe;
                }
                phase = Phase::SyncSucceeded;
            } else if result != "succeeded." {
                return Evidence::Unsafe;
            } else if phase == Phase::BeforeGame {
                prelaunch_success = true;
            }
        } else if event.starts_with(&stored) {
            if phase >= Phase::Closed {
                if phase != Phase::SyncSucceeded {
                    return Evidence::Unsafe;
                }
                phase = Phase::SyncRecorded;
            }
        } else if phase == Phase::BeforeGame
            && prelaunch_success
            && event.strip_prefix(&cloud_detail) == Some(PARTIAL_PRELAUNCH_SUCCESS)
        {
            // This closes the pre-launch report for the same product. A later,
            // complete post-exit upload is still required.
            prelaunch_success = false;
        } else if event.starts_with("Cloud sync for product ")
            || event.starts_with("Requesting cloud sync for product '")
                && !event.starts_with(&requested)
        {
            return Evidence::Unsafe;
        } else if let Some(task) = event.strip_prefix("Starting ClientTask: ") {
            if task == "SingleProductCheckTask" {
                pending_product_checks = pending_product_checks.saturating_add(1);
            } else if competing_task(task) {
                return Evidence::Unsafe;
            }
        } else if event == "ClientTask finished: SingleProductCheckTask" {
            let Some(remaining) = pending_product_checks.checked_sub(1) else {
                return Evidence::Unsafe;
            };
            pending_product_checks = remaining;
        }
    }

    if phase == Phase::SyncRecorded && no_game_playing && pending_product_checks == 0 {
        Evidence::Complete
    } else {
        Evidence::Waiting
    }
}

fn competing_task(task: &str) -> bool {
    let task = task.to_ascii_lowercase();
    ["install", "update", "repair", "verify", "download"]
        .iter()
        .any(|operation| task.contains(operation))
}

fn line_value<'a>(line: &'a str, prefix: &str, separator: &str) -> Option<(&'a str, &'a str)> {
    line.strip_prefix(prefix)?.split_once(separator)
}

fn quoted<'a>(line: &'a str, prefix: &str, suffix: &str) -> Option<&'a str> {
    line.strip_prefix(prefix)?.strip_suffix(suffix)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SUCCESS: &[&str] = &[
        "The game 11 has started with PID 42 and is not elevated.",
        "The game 'gog_11' is closed.",
        "Scheduling presence update: currently played game changed to 'none'.",
        "Starting cloud sync after game 'gog_11' ended.",
        "Starting ClientTask: SingleProductCheckTask",
        "Started storage sync for product '11'.",
        "ClientTask finished: SingleProductCheckTask",
        "Cloud sync for product '11' succeeded.",
        "Cloud sync for product 11 succeeded. Saving last success timestamp (fixture).",
    ];

    fn log(events: &[&str]) -> String {
        events
            .iter()
            .map(|event| {
                format!(
                    "2026-10-10 12:00:00.000 [Information][ (0)] [TID 12][galaxy_client]: {event}\n"
                )
            })
            .collect()
    }

    #[test]
    fn only_a_complete_positive_post_exit_sequence_can_finish() {
        assert_eq!(inspect(&log(SUCCESS), 11, 42), Evidence::Complete);
        for end in 0..SUCCESS.len() {
            assert_ne!(inspect(&log(&SUCCESS[..end]), 11, 42), Evidence::Complete);
        }
        assert_eq!(inspect(&log(SUCCESS), 11, 43), Evidence::Unsafe);
        assert_eq!(inspect(&log(SUCCESS), 111, 42), Evidence::Unsafe);
        let mut events = vec![
            "Started storage sync for product '11'.",
            "Cloud sync for product '11' succeeded.",
        ];
        events.extend_from_slice(&SUCCESS[..3]);
        assert_eq!(inspect(&log(&events), 11, 42), Evidence::Waiting);
        events.extend_from_slice(&SUCCESS[3..]);
        assert_eq!(inspect(&log(&events), 11, 42), Evidence::Complete);
    }

    #[test]
    fn galaxy_prelaunch_partial_success_does_not_override_the_post_exit_result() {
        const PARTIAL: &str = "Cloud sync for product 11 succeeded but it was not full (push & pull). Will not change last cloud sync success or failure timestamps.";
        let before = [
            "Started storage sync for product '11'.",
            "Cloud sync for product '11' succeeded.",
            PARTIAL,
        ];
        let with_prelaunch = [&before[..], SUCCESS].concat();
        assert_eq!(inspect(&log(&with_prelaunch), 11, 42), Evidence::Complete);
        assert_eq!(
            inspect(&log(&with_prelaunch[..with_prelaunch.len() - 1]), 11, 42),
            Evidence::Waiting
        );
        assert_eq!(
            inspect(&log(&[&[PARTIAL][..], SUCCESS].concat()), 11, 42),
            Evidence::Unsafe
        );
        let mut after_exit = with_prelaunch;
        after_exit.insert(after_exit.len() - 1, PARTIAL);
        assert_eq!(inspect(&log(&after_exit), 11, 42), Evidence::Unsafe);
    }

    #[test]
    fn competing_play_work_and_incomplete_sync_never_succeed() {
        for event in [
            "The game 12 has started with PID 73 and is not elevated.",
            "The game 11 has started with PID 47 and is not elevated.",
            "Scheduling presence update: currently played game changed to 'gog_12'.",
            "Starting ClientTask: InstallProductTask",
            "Starting ClientTask: UninstallProductTask",
            "Requesting cloud sync for product '12' with installation ID 345.",
            "Cloud sync for product 11 succeeded but it was not full.",
            "Cloud sync for product '11' failed with reason: UndefinedFailure.",
        ] {
            let mut events = SUCCESS[..7].to_vec();
            events.push(event);
            events.extend_from_slice(&SUCCESS[7..]);
            assert_eq!(inspect(&log(&events), 11, 42), Evidence::Unsafe, "{event}");
        }
        let mut events = SUCCESS.to_vec();
        events.remove(6);
        assert_eq!(inspect(&log(&events), 11, 42), Evidence::Waiting);
        events = SUCCESS.to_vec();
        events.remove(2);
        assert_eq!(inspect(&log(&events), 11, 42), Evidence::Waiting);
    }
}
