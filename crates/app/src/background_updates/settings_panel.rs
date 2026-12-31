use gpui_kit::{
    Context, Div, ParentElement, Window,
    component::{
        Disableable,
        menu::{DropdownMenu, PopupMenuItem},
    },
};

use crate::{
    background_updates::{BackgroundCadence, BackgroundSchedule, BackgroundState},
    desktop::{
        controls::{button, switch_control},
        shell::{Desktop, quiet},
    },
    settings::dialog::{setting_group, setting_row},
};

#[cfg(windows)]
use crate::{
    background_updates::{BackgroundResult, BackgroundStatus},
    workspace::Workspace,
};

#[derive(Default)]
pub(crate) struct BackgroundUpdates {
    schedule: BackgroundSchedule,
    #[cfg(windows)]
    status: Option<BackgroundStatus>,
    #[cfg(target_arch = "wasm32")]
    fixture_enabled: Option<bool>,
}

impl Desktop {
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn load_background_status(&mut self, _: &Window, _: &mut Context<Self>) {}

    #[cfg(windows)]
    pub(crate) fn load_background_status(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.change_background("Checking scheduled updates…", |_| Ok(()), window, cx);
    }

    #[cfg(windows)]
    fn change_background(
        &mut self,
        label: &'static str,
        change: impl FnOnce(&Workspace) -> Result<(), String> + Send + 'static,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.workspace() else {
            return;
        };
        self.job(
            label,
            move || {
                let outcome = change(&workspace);
                Ok((outcome, workspace.background_status()))
            },
            |this, result, _, _| {
                if let Some((outcome, status)) = this.accept(result) {
                    if let Some(status) = this.accept(status) {
                        if let Some(schedule) = status.schedule {
                            this.background_updates.schedule = schedule;
                        }
                        this.background_updates.status = Some(status);
                    }
                    this.accept(outcome);
                }
            },
            window,
            cx,
        );
    }

    fn turn_background_on(&mut self, window: &Window, cx: &mut Context<Self>) {
        #[cfg(windows)]
        {
            let Some(profile) = self.valid_account() else {
                return;
            };
            let settings = self.settings.clone();
            let schedule = self.background_updates.schedule;
            self.change_background(
                "Enabling scheduled updates…",
                move |workspace| {
                    let review = workspace.background_review(&settings, profile, schedule)?;
                    workspace.enable_background(&review)
                },
                window,
                cx,
            );
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = window;
            self.background_updates.fixture_enabled = Some(true);
            cx.notify();
        }
    }

    fn turn_background_off(&mut self, window: &Window, cx: &mut Context<Self>) {
        #[cfg(windows)]
        self.change_background(
            "Turning off scheduled updates…",
            Workspace::disable_background,
            window,
            cx,
        );
        #[cfg(target_arch = "wasm32")]
        {
            let _ = window;
            self.background_updates.fixture_enabled = Some(false);
            cx.notify();
        }
    }

    fn set_background_schedule(
        &mut self,
        schedule: BackgroundSchedule,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(windows)]
        if self
            .background_updates
            .status
            .as_ref()
            .is_some_and(|status| {
                matches!(
                    status.state,
                    BackgroundState::Enabled | BackgroundState::Paused
                )
            })
        {
            self.change_background(
                "Saving schedule…",
                move |workspace| workspace.update_background_schedule(schedule),
                window,
                cx,
            );
            return;
        }
        #[cfg(target_arch = "wasm32")]
        let _ = window;
        self.background_updates.schedule = schedule;
        cx.notify();
    }

    pub(crate) fn background_settings(&self, disabled: bool, cx: &Context<Self>) -> Div {
        const SWITCH_LABEL: &str = "Update Steam artwork automatically";
        let updates = &self.background_updates;
        #[cfg(windows)]
        let (state, last_checked, legacy_portrait_only, can_review, cues_enabled) = {
            let Some(status) = &updates.status else {
                return setting_group("Scheduled checks", cx);
            };
            (
                status.state,
                status
                    .summary
                    .as_ref()
                    .map(|summary| relative_time(summary.last_checked)),
                status.legacy_portrait_only,
                self.valid_account().is_some() && !self.artwork_refresh_has_unsaved_changes(cx),
                self.settings.grayscale_uninstalled_steam || self.settings.visual_cues.enabled(),
            )
        };
        #[cfg(target_arch = "wasm32")]
        let (state, last_checked, legacy_portrait_only, can_review, cues_enabled) = (
            if updates.fixture_enabled.unwrap_or(true) {
                BackgroundState::Enabled
            } else {
                BackgroundState::Off
            },
            Some("12 min ago".to_owned()),
            false,
            true,
            true,
        );
        let group = setting_group("Scheduled checks", cx).child(quiet(
            "Allow Sync2Steam to refresh visual cues on existing managed portraits and heroes for the selected Steam profile using local Epic, GOG and enabled Xbox installation data. Checks can run while Sync2Steam is closed.",
            cx,
        ));
        let has_schedule = matches!(
            state,
            BackgroundState::Enabled
                | BackgroundState::Paused
                | BackgroundState::NeedsConfirmation
                | BackgroundState::NeedsRepair
        );
        let confirm_schedule = legacy_portrait_only || state == BackgroundState::NeedsConfirmation;
        let opted_in = has_schedule && !confirm_schedule;
        let requires_action = matches!(
            state,
            BackgroundState::NeedsConfirmation
                | BackgroundState::NeedsRepair
                | BackgroundState::CleanupRequired
        );
        let can_enable = can_review && cues_enabled;
        let schedule = updates.schedule;
        let group = group
            .child(setting_row(
                SWITCH_LABEL,
                switch_control(
                    "enable-background",
                    SWITCH_LABEL,
                    opted_in,
                    disabled
                        || state == BackgroundState::CleanupRequired
                        || (!opted_in && !can_enable),
                    cx.listener(|this, turn_on, window, cx| {
                        if *turn_on {
                            this.turn_background_on(window, cx);
                        } else {
                            this.turn_background_off(window, cx);
                        }
                    }),
                    cx,
                ),
            ))
            .child(setting_row(
                "Frequency",
                button("background-frequency", cx)
                    .label(schedule.cadence.label())
                    .accessibility_label(format!("Frequency: {}", schedule.cadence.label()))
                    .disabled(disabled || requires_action)
                    .dropdown_menu({
                        let view = cx.weak_entity();
                        move |mut menu, _, _| {
                            for cadence in [
                                BackgroundCadence::FiveMinutes,
                                BackgroundCadence::FifteenMinutes,
                                BackgroundCadence::ThirtyMinutes,
                            ] {
                                let view = view.clone();
                                menu = menu.item(
                                    PopupMenuItem::new(cadence.label())
                                        .checked(schedule.cadence == cadence)
                                        .on_click(move |_, window, cx| {
                                            let _ = view.update(cx, |this, cx| {
                                                this.set_background_schedule(
                                                    BackgroundSchedule {
                                                        cadence,
                                                        ..schedule
                                                    },
                                                    window,
                                                    cx,
                                                );
                                            });
                                        }),
                                );
                            }
                            menu
                        }
                    }),
            ))
            .child(setting_row(
                "Check on battery",
                switch_control(
                    "check-on-battery",
                    "Check on battery",
                    schedule.on_battery,
                    disabled || requires_action,
                    cx.listener(move |this, value, window, cx| {
                        this.set_background_schedule(
                            BackgroundSchedule {
                                on_battery: *value,
                                ..schedule
                            },
                            window,
                            cx,
                        );
                    }),
                    cx,
                ),
            ))
            .child(setting_row(
                "Check while locked",
                switch_control(
                    "check-while-locked",
                    "Check while locked",
                    schedule.while_locked,
                    disabled || requires_action,
                    cx.listener(move |this, value, window, cx| {
                        this.set_background_schedule(
                            BackgroundSchedule {
                                while_locked: *value,
                                ..schedule
                            },
                            window,
                            cx,
                        );
                    }),
                    cx,
                ),
            ))
            .child(quiet(
                last_checked.map_or_else(
                    || "No checks yet.".into(),
                    |time| format!("Last checked {time}"),
                ),
                cx,
            ));
        if confirm_schedule {
            let message = match (legacy_portrait_only, state) {
                (_, BackgroundState::NeedsConfirmation) => {
                    "Turn on automatic updates to confirm the selected Steam profile."
                }
                (true, BackgroundState::NeedsRepair) => {
                    "Turn on automatic updates to repair this schedule and include all enabled cues."
                }
                (true, BackgroundState::Paused) => {
                    "The existing grayscale portrait schedule is paused. Turn on automatic updates to include all enabled cues."
                }
                _ => {
                    "The existing schedule covers grayscale portraits. Turn on automatic updates to include all enabled cues."
                }
            };
            return group.child(quiet(message, cx)).child(
                button("remove-unconfirmed-schedule", cx)
                    .label("Turn off scheduled checks")
                    .disabled(disabled)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.turn_background_off(window, cx);
                    })),
            );
        }
        let action = match state {
            BackgroundState::Paused => {
                return group.child(quiet("Paused while visual cues are off.", cx));
            }
            BackgroundState::NeedsRepair => "Repair schedule",
            BackgroundState::CleanupRequired => "Retry turning off",
            BackgroundState::Enabled
            | BackgroundState::Off
            | BackgroundState::NeedsConfirmation => {
                #[cfg(windows)]
                if !cues_enabled {
                    return group.child(quiet(
                        "Turn on a visual cue to enable scheduled updates.",
                        cx,
                    ));
                }
                #[cfg(windows)]
                if self.valid_account().is_none() {
                    return group.child(quiet(
                        "Select a Steam profile to enable scheduled updates.",
                        cx,
                    ));
                }
                return group;
            }
        };
        let cleanup = state == BackgroundState::CleanupRequired;
        group.child(
            button("fix-background-schedule", cx)
                .label(action)
                .disabled(disabled || (!cleanup && !can_enable))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if cleanup {
                        this.turn_background_off(window, cx);
                    } else {
                        this.turn_background_on(window, cx);
                    }
                })),
        )
    }

    pub(crate) fn background_pending(&self) -> Option<String> {
        #[cfg(windows)]
        if let Some(status) = &self.background_updates.status
            && status.state == BackgroundState::Enabled
            && let Some(summary) = &status.summary
            && summary.result == BackgroundResult::ClientUnverified
            && summary.pending > 0
        {
            return Some(
                "Scheduled artwork updates are waiting for the selected Steam profile.".into(),
            );
        }
        None
    }
}

pub(crate) fn relative_time(timestamp: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let elapsed = now.as_secs().saturating_sub(timestamp);
    match elapsed {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", elapsed / 60),
        3600..86400 => format!("{} h ago", elapsed / 3600),
        86400..172800 => "1 day ago".into(),
        _ => format!("{} days ago", elapsed / 86400),
    }
}
