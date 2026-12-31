mod badges;

use std::{
    hash::{BuildHasher, RandomState},
    io::Cursor,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use gpui_kit::{AppContext, ObjectFit, RenderImage, StyledImage, Task, component::Selectable, img};
use image::{Frame, ImageReader, Limits, Rgba, RgbaImage};
use sync2steam_core::StoreProductId;
use sync2steam_steam::{
    ArtworkSlot,
    cues::{Corner, fallback, paint},
};

use super::*;
use crate::desktop::design::{CONTROL, GAP, Tokens, hint, ring};
use crate::{
    artwork::{ArtworkSelection, cues::preview_spec},
    settings::{Settings, dialog::Category},
    workspace::Workspace,
};
use gpui_kit::{Role, component::Icon, relative};

const SLOTS: [ArtworkSlot; 2] = [ArtworkSlot::Portrait, ArtworkSlot::Hero];

#[derive(Default)]
pub(super) struct CuePreview {
    installed: bool,
    sample: Option<Arc<Sample>>,
    images: Option<[Arc<RenderImage>; 2]>,
    warning: Option<String>,
    load: Option<Task<()>>,
    cancelled: Arc<AtomicBool>,
    render: Option<Task<()>>,
}

impl Drop for CuePreview {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

struct Sample {
    id: Option<StoreProductId>,
    title: String,
    store: String,
    bases: [Option<RgbaImage>; 2],
    fallback_base: Option<RgbaImage>,
}

impl Default for Sample {
    fn default() -> Self {
        Self {
            id: None,
            title: "Sample game".into(),
            store: "epic".into(),
            bases: [None, None],
            fallback_base: None,
        }
    }
}

impl Desktop {
    pub(crate) fn load_cue_preview(&mut self, cx: &mut Context<Self>) {
        if self.artwork_settings.cues.load.is_some() {
            return;
        }
        let previous = self
            .artwork_settings
            .cues
            .sample
            .as_ref()
            .and_then(|s| s.id.clone());
        let workspace = self.workspace();
        let settings = self.settings_draft.clone();
        let products: Vec<_> = self
            .snapshot
            .as_ref()
            .into_iter()
            .flat_map(|snapshot| &snapshot.products)
            .map(|product| {
                (
                    product.id.clone(),
                    crate::title::presentation(&product.id, &product.title),
                    crate::library::stores::badge_key(product).to_owned(),
                )
            })
            .collect();
        let cancelled = self.artwork_settings.cues.cancelled.clone();
        let task = cx.background_spawn(async move {
            let mut sample = workspace.map_or_else(Sample::default, |workspace| {
                select_sample(
                    &workspace,
                    &settings,
                    products,
                    previous.as_ref(),
                    &cancelled,
                )
            });
            if sample.bases[0].is_none() && !cancelled.load(Ordering::Relaxed) {
                sample.fallback_base = fallback(&sample.title)
                    .or_else(|_| fallback("Sample game"))
                    .ok()
                    .and_then(|bytes| decode(bytes, 768))
                    .map(|title| {
                        // Give transparent white lettering a Steam-like background
                        // in both preview sizes, including in the light theme.
                        let mut base = RgbaImage::from_pixel(
                            title.width(),
                            title.height(),
                            Rgba([34, 40, 49, 255]),
                        );
                        image::imageops::overlay(&mut base, &title, 0, 0);
                        base
                    });
            }
            Arc::new(sample)
        });
        self.artwork_settings.cues.load = Some(cx.spawn(async move |view, cx| {
            let sample = task.await;
            let _ = view.update(cx, |this, cx| {
                if this.page == Page::Settings && this.category == Category::VisualCues {
                    this.artwork_settings.cues.images = None;
                    this.artwork_settings.cues.sample = Some(sample);
                    this.refresh_cue_preview(cx);
                    cx.notify();
                }
            });
        }));
    }

    pub(crate) fn refresh_cue_preview(&mut self, cx: &mut Context<Self>) {
        let (settings, _) = self.settings_from_draft(cx);
        let preview = &mut self.artwork_settings.cues;
        let Some(sample) = preview.sample.clone() else {
            return;
        };
        let installed = preview.installed;
        let task = cx.background_spawn(async move {
            // Model a linked game so the actual linked-store preference drives both images.
            let other = if sample.store == "epic" {
                "gog"
            } else {
                "epic"
            };
            let stores = [sample.store.as_str(), other];
            let mut warning = None;
            let images = std::array::from_fn(|index| {
                let slot = SLOTS[index];
                let (mut image, generated) = preview_base(&sample, index);
                let mut spec = preview_spec(&settings, slot, installed, &stores);
                spec.grayscale &= !generated;
                if let Err(error) = paint(slot, &mut image, &spec) {
                    warning = Some(error.to_string());
                }
                for pixel in image.pixels_mut() {
                    pixel.0.swap(0, 2);
                }
                Arc::new(RenderImage::new([Frame::new(image)]))
            });
            (images, warning)
        });
        preview.render = Some(cx.spawn(async move |view, cx| {
            let (images, warning) = task.await;
            let _ = view.update(cx, |this, cx| {
                let preview = &mut this.artwork_settings.cues;
                preview.images = Some(images);
                preview.warning = warning;
                cx.notify();
            });
        }));
    }

    pub(crate) fn visual_cue_settings(&self, disabled: bool, cx: &Context<Self>) -> Div {
        let preview = &self.artwork_settings.cues;
        let settings = &self.settings_draft;
        let (_, destination_changed) = self.settings_from_draft(cx);
        div()
            .flex()
            .flex_col()
            .gap(px(GAP))
            .child(self.cue_profile(cx))
            .children(
                preview
                    .warning
                    .as_ref()
                    .map(|warning| quiet(warning.clone(), cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(GAP))
                    .child(badges::panel(
                        false,
                        &settings.visual_cues.portrait,
                        disabled,
                        cx,
                    ))
                    .child(badges::panel(
                        true,
                        &settings.visual_cues.hero,
                        disabled,
                        cx,
                    )),
            )
            .child(
                setting_group("Shared preferences", cx)
                    .child(menu(
                        "cue-store-mode",
                        "Store badges for linked games",
                        settings.visual_cues.all_linked_stores,
                        &[(false, "Launch store only"), (true, "All linked stores")],
                        disabled,
                        |view, value| view.settings_draft.visual_cues.all_linked_stores = value,
                        cx,
                    ))
                    .child(cue_switch(
                        "grayscale-uninstalled-steam",
                        "Grayscale uninstalled covers",
                        settings.grayscale_uninstalled_steam,
                        disabled,
                        |view, value| view.settings_draft.grayscale_uninstalled_steam = value,
                        cx,
                    ))
                    .child(quiet("Grayscale applies to Library and Steam covers.", cx)),
            )
            .child(quiet(
                self.valid_account()
                    .filter(|_| !destination_changed)
                    .map_or_else(
                        || {
                            "Choose a Steam profile to update its managed artwork when saving."
                                .into()
                        },
                        |_| {
                            format!(
                                "Saving immediately updates managed artwork for {}.",
                                self.target_label()
                            )
                        },
                    ),
                cx,
            ))
    }

    fn cue_profile(&self, cx: &Context<Self>) -> Div {
        let preview = &self.artwork_settings.cues;
        let name = preview
            .sample
            .as_ref()
            .map_or("Loading artwork…", |s| &s.title);
        let can_shuffle = preview.sample.as_ref().is_some_and(|s| s.id.is_some())
            && self.snapshot.as_ref().is_some_and(|s| s.products.len() > 1);
        let shuffle = div()
            .id("cue-shuffle")
            .role(Role::Button)
            .aria_label("Preview another game")
            .size(px(28.))
            .flex_shrink_0()
            .rounded(px(8.))
            .flex()
            .items_center()
            .justify_center()
            .child(Icon::new(gpui_kit::assets::IconName::Shuffle).size(px(16.)));
        let shuffle = if can_shuffle {
            let hover = Tokens::read(cx).hover;
            hint(
                ring(shuffle.cursor_pointer().hover(move |s| s.bg(hover)), 8., cx).on_click(
                    cx.listener(|view, _, _, cx| {
                        let preview = &mut view.artwork_settings.cues;
                        preview.load = None;
                        view.load_cue_preview(cx);
                    }),
                ),
                "Preview another game",
                cx,
            )
        } else {
            shuffle.opacity(0.4)
        };
        let compare = div().flex().gap_1().children(
            [(true, "Installed"), (false, "Not installed")]
                .into_iter()
                .map(|(installed, label)| {
                    let selected = installed == preview.installed;
                    button(label, cx)
                        .small()
                        .label(label)
                        .accessibility_label(format!("Preview as {label}"))
                        .selected(selected)
                        .toggled(selected)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if view.artwork_settings.cues.installed != installed {
                                view.artwork_settings.cues.installed = installed;
                                view.refresh_cue_preview(cx);
                                cx.notify();
                            }
                        }))
                }),
        );
        // The cover extends 35% below the banner. Leave the right edge free
        // for both hero corners and place the controls under the banner.
        div()
            .flex()
            .flex_col()
            .w_full()
            .flex_shrink_0()
            .child(
                div()
                    .relative()
                    .w_full()
                    .aspect_ratio(1920. / 620.)
                    .flex_shrink_0()
                    .child(preview.art(1, cx).size_full())
                    .child(
                        preview
                            .art(0, cx)
                            .absolute()
                            .top(relative(0.24))
                            .left(relative(0.08))
                            .w(relative(0.25))
                            .aspect_ratio(2. / 3.)
                            .shadow_lg(),
                    ),
            )
            .child(
                div()
                    .ml(relative(0.36))
                    .min_h(px(82.))
                    .min_w_0()
                    .pt_2()
                    .gap_1()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .text_lg()
                                    .font_semibold()
                                    .truncate()
                                    .child(name.to_owned()),
                            )
                            .child(shuffle),
                    )
                    .child(compare),
            )
    }
}

impl CuePreview {
    fn art(&self, index: usize, cx: &Context<Desktop>) -> Stateful<Div> {
        let tokens = Tokens::read(cx);
        let label = if index == 0 {
            "Enlarge portrait"
        } else {
            "Enlarge hero"
        };
        let frame = div()
            .id(("cue-image", index))
            .role(Role::Button)
            .aria_label(label)
            .rounded(px(CONTROL))
            .bg(tokens.pill)
            .overflow_hidden();
        let Some(images) = &self.images else {
            return frame;
        };
        let image = images[index].clone();
        // The cover overlaps the hero. A single click must open only the
        // topmost image, while wheel events still scroll the settings panel.
        ring(
            frame
                .block_mouse_except_scroll()
                .focusable()
                .tab_stop(true)
                .cursor_pointer(),
            CONTROL,
            cx,
        )
        .child(
            img(image.clone())
                .size_full()
                .object_fit(ObjectFit::Contain)
                .rounded(px(CONTROL)),
        )
        .on_click(cx.listener(move |view, _, window, cx| {
            cx.stop_propagation();
            let title = if index == 0 {
                "Portrait preview"
            } else {
                "Hero preview"
            };
            view.open_artwork_lightbox(Some((title, image.clone())), window, cx);
        }))
    }
}

fn cue_switch(
    id: &'static str,
    label: &'static str,
    value: bool,
    disabled: bool,
    apply: fn(&mut Desktop, bool),
    cx: &Context<Desktop>,
) -> Div {
    setting_row(
        label,
        crate::desktop::controls::switch_control(
            id,
            label,
            value,
            disabled,
            cx.listener(move |view, value, _, cx| {
                apply(view, *value);
                view.refresh_cue_preview(cx);
                cx.notify();
            }),
            cx,
        ),
    )
}

fn menu<T: Copy + PartialEq + 'static>(
    id: &'static str,
    label: &'static str,
    current: T,
    choices: &[(T, &'static str)],
    disabled: bool,
    apply: fn(&mut Desktop, T),
    cx: &Context<Desktop>,
) -> Div {
    let view = cx.entity().downgrade();
    let current_label = choices
        .iter()
        .find(|(value, _)| *value == current)
        .map_or("Choose", |(_, text)| *text);
    let choices = choices.to_vec();
    setting_row(
        label,
        button(id, cx)
            .label(current_label)
            .accessibility_label(format!("{label}, {current_label}"))
            .small()
            .icon(IconName::ChevronDown)
            .disabled(disabled)
            .dropdown_menu(move |menu, _, _| {
                choices.iter().fold(menu, |menu, &(value, text)| {
                    let view = view.clone();
                    menu.item(PopupMenuItem::new(text).checked(value == current).on_click(
                        move |_, _, cx| {
                            let _ = view.update(cx, |this, cx| {
                                apply(this, value);
                                this.refresh_cue_preview(cx);
                                cx.notify();
                            });
                        },
                    ))
                })
            }),
    )
}

fn select_sample(
    workspace: &Workspace,
    settings: &Settings,
    mut products: Vec<(StoreProductId, String, String)>,
    previous: Option<&StoreProductId>,
    cancelled: &AtomicBool,
) -> Sample {
    let random = RandomState::new();
    products.sort_by_cached_key(|(id, _, _)| random.hash_one(id));
    // Bound disk reads but keep the previous game as a last resort even
    // when it falls outside this shuffle's random sample.
    let last = previous.and_then(|id| {
        let index = products
            .iter()
            .position(|(candidate, _, _)| candidate == id)?;
        Some(products.swap_remove(index))
    });
    products.truncate(128);
    products.extend(last);
    let mut partial = None;
    for (id, title, store) in products {
        if cancelled.load(Ordering::Relaxed) {
            break;
        }
        let selections = SLOTS.map(|slot| {
            workspace
                .artwork_choice_for_preferences(settings, &id, slot)
                .ok()
                .flatten()
        });
        let count = selections.iter().flatten().count();
        if count == 0 || (count == 1 && partial.is_some()) {
            continue;
        }
        let [portrait, hero] = selections;
        let bases = [
            portrait.and_then(|choice| decode_selection(&choice, 768)),
            hero.and_then(|choice| decode_selection(&choice, 1600)),
        ];
        let sample = Sample {
            title,
            store,
            id: Some(id),
            bases,
            fallback_base: None,
        };
        match sample.bases.iter().flatten().count() {
            2 => return sample,
            1 if partial.is_none() => partial = Some(sample),
            _ => {}
        }
    }
    partial.unwrap_or_default()
}

fn decode_selection(choice: &ArtworkSelection, size: u32) -> Option<RgbaImage> {
    let bytes = choice.bytes().ok()?;
    decode(bytes, size)
}

fn decode(bytes: Vec<u8>, size: u32) -> Option<RgbaImage> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_alloc = Some(64 * 1024 * 1024);
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    reader.limits(limits);
    Some(reader.decode().ok()?.thumbnail(size, size).into_rgba8())
}

fn preview_base(sample: &Sample, index: usize) -> (RgbaImage, bool) {
    if let Some(base) = &sample.bases[index] {
        return (base.clone(), false);
    }
    if index == 0
        && let Some(image) = &sample.fallback_base
    {
        return (image.clone(), true);
    }
    let (width, height) = if index == 0 { (256, 384) } else { (960, 310) };
    (
        RgbaImage::from_pixel(width, height, Rgba([59, 67, 82, 255])),
        false,
    )
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use image::ImageFormat;

    #[test]
    fn shuffle_prefers_a_different_complete_cached_pair_and_keeps_sources_intact() {
        let directory = tempfile::tempdir().unwrap();
        let workspace = Workspace {
            root: directory.path().join("State"),
        };
        let settings = Settings::default();
        let games = (0..3)
            .map(|n| {
                let id = StoreProductId::new("epic", &format!("fixture:item:game{n}")).unwrap();
                for (i, slot) in SLOTS.into_iter().enumerate() {
                    if n == 2 && i == 1 {
                        continue;
                    }
                    let mut bytes = Cursor::new(Vec::new());
                    RgbaImage::from_pixel(48, 48, Rgba([n, i as u8, 100, 255]))
                        .write_to(&mut bytes, ImageFormat::Png)
                        .unwrap();
                    let source = directory.path().join("sample.png");
                    std::fs::write(&source, bytes.get_ref()).unwrap();
                    workspace.import_artwork(&id, slot, &source).unwrap();
                }
                (id, format!("Game {n}"), "epic".to_owned())
            })
            .collect::<Vec<_>>();
        let cancelled = AtomicBool::new(false);
        let first = select_sample(&workspace, &settings, games.clone(), None, &cancelled);
        let second = select_sample(&workspace, &settings, games, first.id.as_ref(), &cancelled);
        assert_ne!(first.id, second.id);
        for game in [first, second] {
            for (index, slot) in SLOTS.into_iter().enumerate() {
                let (base, generated) = preview_base(&game, index);
                assert!(!generated);
                assert_eq!(game.title, format!("Game {}", base.get_pixel(0, 0)[0]));
                assert_eq!(base.get_pixel(0, 0)[1], index as u8);
                workspace
                    .artwork_choice(game.id.as_ref().unwrap(), slot)
                    .unwrap()
                    .unwrap()
                    .bytes()
                    .unwrap();
            }
        }
    }
}
