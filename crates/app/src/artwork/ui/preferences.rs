#[cfg(windows)]
use std::{collections::BTreeMap, path::PathBuf};

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    Disableable, Icon, Selectable, Sizable,
    menu::{DropdownMenu, PopupMenuItem},
};
use gpui_kit::{Context, IntoElement, ParentElement, Styled, div, px};
#[cfg(windows)]
use sync2steam_core::StoreProductId;
use sync2steam_steam::ArtworkSlot;

use crate::desktop::controls::{button, switch_control};
use crate::{
    artwork::SLOTS,
    desktop::Desktop,
    settings::dialog::{setting_divider, setting_group, setting_row, setting_switch},
};
#[cfg(windows)]
use crate::{settings::Settings, workspace::Workspace};

use super::slot_label;

impl Desktop {
    pub fn artwork_preferences(&self, disabled: bool, cx: &Context<Self>) -> impl IntoElement {
        let preferences = &self.settings_draft.artwork_preferences;
        let slot = self.preferences_slot;
        let styles: &[(&str, &str)] = match slot {
            ArtworkSlot::Portrait | ArtworkSlot::Landscape => &[
                ("", "Any"),
                ("alternate", "Alternate"),
                ("blurred", "Blurred"),
                ("white_logo", "White logo"),
                ("material", "Material"),
                ("no_logo", "No logo"),
            ],
            ArtworkSlot::Hero => &[
                ("", "Any"),
                ("alternate", "Alternate"),
                ("blurred", "Blurred"),
                ("material", "Material"),
            ],
            ArtworkSlot::Logo => &[
                ("", "Any"),
                ("official", "Official"),
                ("white", "White"),
                ("black", "Black"),
                ("custom", "Custom"),
            ],
            ArtworkSlot::Icon => &[("", "Any"), ("official", "Official"), ("custom", "Custom")],
        };
        let sizes: &[&str] = match slot {
            ArtworkSlot::Portrait => &["", "600x900", "342x482", "660x930"],
            ArtworkSlot::Landscape => &["", "920x430", "460x215"],
            ArtworkSlot::Hero => &["", "1920x620", "3840x1240", "1600x650"],
            ArtworkSlot::Logo => &[""],
            ArtworkSlot::Icon => &["", "32x32", "64x64", "128x128", "256x256"],
        };
        let slot_preferences = preferences.slot(slot);
        let style = styles
            .iter()
            .find(|(value, _)| *value == slot_preferences.style)
            .copied()
            .unwrap_or(styles[0]);
        let dimensions: Vec<_> = sizes
            .iter()
            .map(|&value| (value, if value.is_empty() { "Any" } else { value }))
            .collect();
        let size = dimensions
            .iter()
            .find(|(value, _)| *value == slot_preferences.dimensions)
            .copied()
            .unwrap_or(dimensions[0]);
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                setting_group("Artwork preferences", cx)
                    .child(setting_switch(
                        "auto-artwork",
                        "Pick artwork automatically",
                        self.settings_draft.automatic_artwork,
                        disabled,
                        |view, value| view.settings_draft.automatic_artwork = value,
                        cx,
                    ))
                    .child(setting_divider(cx))
                    .child(
                        div().flex().flex_wrap().gap_2().py_1().children(
                            SLOTS
                                .into_iter()
                                .zip(["Portrait", "Landscape", "Hero", "Logo", "Icon"])
                                .map(|(choice, label)| {
                                    button(label, cx)
                                        .small()
                                        .label(label)
                                        .accessibility_label(slot_label(choice))
                                        .selected(choice == slot)
                                        .toggled(choice == slot)
                                        .disabled(disabled)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.preferences_slot = choice;
                                            cx.notify();
                                        }))
                                }),
                        ),
                    )
                    .child(setting_row(
                        "Style",
                        self.artwork_preference_menu(
                            "artwork-style",
                            style.0,
                            style.1,
                            styles.to_vec(),
                            move |this, value| {
                                this.settings_draft.artwork_preferences.slot_mut(slot).style =
                                    value.into()
                            },
                            cx,
                        ),
                    ))
                    .children((sizes.len() > 1).then(|| setting_divider(cx)))
                    .children((sizes.len() > 1).then(|| {
                        setting_row(
                            "Dimensions",
                            self.artwork_preference_menu(
                                "artwork-dimensions",
                                size.0,
                                size.1,
                                dimensions,
                                move |this, value| {
                                    this.settings_draft
                                        .artwork_preferences
                                        .slot_mut(slot)
                                        .dimensions = value.into()
                                },
                                cx,
                            ),
                        )
                    })),
            )
            .child(
                setting_group("Content filters", cx)
                    .child(content_switch(
                        "artwork-content-adult",
                        "Include adult content",
                        preferences.adult,
                        disabled,
                        |this, checked| this.settings_draft.artwork_preferences.adult = checked,
                        cx,
                    ))
                    .child(setting_divider(cx))
                    .child(content_switch(
                        "artwork-content-humor",
                        "Include humorous artwork",
                        preferences.humor,
                        disabled,
                        |this, checked| this.settings_draft.artwork_preferences.humor = checked,
                        cx,
                    ))
                    .child(setting_divider(cx))
                    .child(content_switch(
                        "artwork-content-flashing",
                        "Include flashing or epilepsy-tagged art",
                        preferences.flashing,
                        disabled,
                        |this, checked| this.settings_draft.artwork_preferences.flashing = checked,
                        cx,
                    )),
            )
    }

    fn artwork_preference_menu<T: Copy + PartialEq + 'static>(
        &self,
        id: &'static str,
        selected: T,
        label: &'static str,
        choices: Vec<(T, &'static str)>,
        apply: impl Fn(&mut Self, T) + Copy + 'static,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let view = cx.entity().downgrade();
        button(id, cx)
            .label(label)
            .small()
            .child(Icon::new(IconName::ChevronDown).size(px(12.)))
            .disabled(self.is_busy())
            .dropdown_menu(move |menu, _, cx| {
                let Some(view) = view.upgrade() else {
                    return menu;
                };
                view.update(cx, |_, cx| {
                    choices.iter().fold(menu, |menu, &(value, label)| {
                        menu.item(
                            PopupMenuItem::new(label)
                                .checked(value == selected)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !this.is_busy() {
                                        apply(this, value);
                                        cx.notify();
                                    }
                                })),
                        )
                    })
                })
            })
    }
}

fn content_switch(
    id: &'static str,
    label: &'static str,
    value: bool,
    disabled: bool,
    apply: fn(&mut Desktop, bool),
    cx: &Context<Desktop>,
) -> impl IntoElement {
    setting_row(
        label,
        switch_control(
            id,
            label,
            value,
            disabled,
            cx.listener(move |this, value, _, cx| {
                apply(this, *value);
                this.artwork_settings.reset_preview();
                this.load_cue_preview(cx);
                cx.notify();
            }),
            cx,
        ),
    )
}

#[cfg(windows)]
pub(crate) fn prepare_preference_artwork(
    workspace: &Workspace,
    settings: &Settings,
    products: &[(StoreProductId, String)],
    slots: &[ArtworkSlot],
    mut progress: impl FnMut(usize, usize),
) -> (
    BTreeMap<(StoreProductId, ArtworkSlot), PathBuf>,
    Vec<String>,
) {
    let mut targets = BTreeMap::new();
    let mut failed = Vec::new();
    if slots.is_empty() {
        return (targets, failed);
    }
    for (index, (id, title)) in products.iter().enumerate() {
        progress(index, products.len());
        for &slot in slots {
            match prepare_preference_slot(workspace, settings, id, title, slot) {
                Ok(Some(choice)) => {
                    targets.insert((id.clone(), slot), choice);
                }
                Ok(None) => {}
                Err(error) => failed.push(format!("{title} · {slot:?} — {error}")),
            }
        }
    }
    progress(products.len(), products.len());
    (targets, failed)
}

#[cfg(windows)]
fn prepare_preference_slot(
    workspace: &Workspace,
    settings: &Settings,
    id: &StoreProductId,
    title: &str,
    slot: ArtworkSlot,
) -> Result<Option<PathBuf>, String> {
    if workspace
        .artwork_choice(id, slot)?
        .is_none_or(|choice| !choice.automatic)
    {
        return Ok(None);
    }
    if !settings.offline_artwork {
        workspace.select_automatic_artwork(settings, id, title, &[slot], false)?;
    }
    let selection = workspace
        .automatic_artwork_for_preferences(settings, id, slot)?
        .ok_or("No saved automatic artwork matches the current preferences.")?;
    Ok(Some(selection.path))
}
