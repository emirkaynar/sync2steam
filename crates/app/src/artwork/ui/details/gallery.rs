use std::{collections::BTreeSet, time::Instant};

use gpui_kit::assets::IconName;
use gpui_kit::base::{Scrollbar, ScrollbarMode};
use gpui_kit::component::{Disableable, Icon, Sizable, button::ButtonVariants, skeleton::Skeleton};
use gpui_kit::{
    AnyElement, AppContext, Context, Div, InteractiveElement, IntoElement, ObjectFit,
    ParentElement, Role, StatefulInteractiveElement, Styled, Window, div, point,
    prelude::FluentBuilder as _, px, uniform_list,
};

use sync2steam_steam::ArtworkSlot;

use crate::artwork::{ArtworkCandidate, ArtworkPageCursor};
use crate::desktop::controls::button;
use crate::desktop::{
    Desktop,
    appearance::Palette,
    design::{CONTROL, GAP, INSET, Tokens, hint, ring},
    shell::{notice, quiet},
};

use super::super::image_preview::image_preview;
use super::{artwork_tile, artwork_tile_with_fit, detail_control, read_selected, slot_label};

impl Desktop {
    pub(super) fn load_candidates(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.artwork.reset_gallery();
        self.fetch_candidate_page(None, window, cx);
    }

    fn fetch_candidate_page(
        &mut self,
        cursor: Option<ArtworkPageCursor>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(workspace), Some((id, _))) = (self.workspace(), self.artwork.game.as_ref())
        else {
            return;
        };
        if !self.provider_available() || self.artwork.gallery_loading {
            return;
        }
        let (id, slot) = (*id, self.artwork.slot);
        let generation = self.artwork.gallery_generation;
        self.artwork.gallery_loading = true;
        self.artwork.gallery_error = None;
        let settings = self.settings.clone();
        cx.spawn_in(window, async move |view, cx| {
            let result = cx
                .background_spawn(async move {
                    workspace.artwork_candidate_page(&settings, id, slot, cursor)
                })
                .await;
            let _ = view.update_in(cx, |this, _, cx| {
                if this.artwork.gallery_generation == generation {
                    this.artwork.gallery_loading = false;
                    match result {
                        Ok(page) => {
                            let mut seen: BTreeSet<_> = this
                                .artwork
                                .candidates
                                .iter()
                                .map(|asset| asset.id)
                                .collect();
                            let prior_count = seen.len();
                            let had_results = !page.items.is_empty();
                            this.artwork.candidates.extend(
                                page.items.into_iter().filter(|asset| seen.insert(asset.id)),
                            );
                            this.artwork.gallery_next = if had_results && seen.len() == prior_count
                            {
                                None
                            } else {
                                page.next
                            };
                        }
                        Err(error) => this.artwork.gallery_error = Some(error),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn queue_visible_candidates(
        &mut self,
        first: usize,
        end: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.workspace() else {
            return;
        };
        if !self.artwork.editing {
            return;
        }
        let generation = self.artwork.gallery_generation;
        let capacity = 3usize.saturating_sub(self.artwork.thumbnail_inflight.len());
        let candidates = self
            .artwork
            .candidates
            .get(first..end)
            .unwrap_or_default()
            .iter()
            .filter(|asset| {
                !self.artwork.thumbnails.contains_key(&asset.id)
                    && !self
                        .artwork
                        .thumbnail_inflight
                        .contains(&(generation, asset.id))
                    && !self.artwork.thumbnail_failed.contains(&asset.id)
            })
            .take(capacity)
            .cloned()
            .collect::<Vec<_>>();
        for candidate in candidates {
            let id = candidate.id;
            self.artwork.thumbnail_inflight.insert((generation, id));
            let workspace = workspace.clone();
            let settings = self.settings.clone();
            cx.spawn_in(window, async move |view, cx| {
                let result = cx
                    .background_spawn(async move {
                        image_preview(&workspace.thumbnail_artwork(&settings, &candidate)?)
                    })
                    .await;
                let _ = view.update_in(cx, |this, _, cx| {
                    this.artwork.thumbnail_inflight.remove(&(generation, id));
                    if this.artwork.gallery_generation == generation {
                        match result {
                            Ok(image) => {
                                this.artwork.thumbnails.insert(id, (image, Instant::now()));
                                if this.artwork.thumbnails.len() > 120
                                    && let Some((&oldest, _)) = this
                                        .artwork
                                        .thumbnails
                                        .iter()
                                        .min_by_key(|(_, (_, timestamp))| *timestamp)
                                {
                                    this.artwork.thumbnails.remove(&oldest);
                                }
                            }
                            Err(_) => {
                                this.artwork.thumbnail_failed.insert(id);
                            }
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        }
    }

    fn save_picked_candidate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(workspace), Some(product), Some(id)) = (
            self.workspace(),
            self.artwork.product.clone(),
            self.artwork.picked_candidate,
        ) else {
            return;
        };
        let Some(asset) = self
            .artwork
            .candidates
            .iter()
            .find(|asset| asset.id == id)
            .cloned()
        else {
            return;
        };
        let settings = self.settings.clone();
        self.library_job(
            "Saving artwork…",
            "Couldn’t save artwork",
            move || {
                workspace.pin_artwork(&settings, &product, &asset)?;
                read_selected(workspace.display_artwork_status(&settings, &product)?)
            },
            |this, result, window, cx| {
                let saved = result.is_ok();
                this.update_artwork(result, window, cx);
                if saved {
                    this.artwork.picked_candidate = None;
                    #[cfg(windows)]
                    if this.artwork_product_managed() {
                        this.publish_selected_artwork(window, cx);
                    }
                }
            },
            window,
            cx,
        );
    }

    pub(super) fn picker_current_artwork(&self, cx: &Context<Self>) -> Div {
        let selected = self.artwork.selected.get(&self.artwork.slot);
        let image = selected.and_then(|asset| asset.preview.clone());
        let label = selected.map_or("No image selected", |asset| {
            if asset.selection.automatic {
                "Automatic choice"
            } else {
                "Manual choice"
            }
        });
        div()
            .flex()
            .items_center()
            .gap(px(GAP))
            .rounded(px(CONTROL))
            .p_2()
            .bg(Tokens::read(cx).pill)
            .child(artwork_tile(image, cx, 92., 54.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(quiet("Current artwork", cx))
                    .child(label),
            )
    }

    pub(super) fn picker_footer(&self, cx: &Context<Self>) -> Div {
        let selected = self.artwork.picked_candidate.is_some();
        let manual =
            self.artwork.unpublished_slot && self.artwork.selected.contains_key(&self.artwork.slot);
        let managed = self.artwork_product_managed();
        let label = if managed && self.artwork.slot == ArtworkSlot::Icon {
            "Save for next Apply"
        } else if managed {
            "Use in Steam"
        } else {
            "Save artwork"
        };
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .gap_2()
            .px(px(INSET))
            .py_2()
            .child(quiet(
                if selected {
                    "Image selected"
                } else {
                    "Choose an image"
                },
                cx,
            ))
            .child(
                button("commit artwork", cx)
                    .min_h(px(28.))
                    .label(label)
                    .primary()
                    .track_focus(&self.artwork.publish_focus)
                    .disabled(
                        self.is_busy()
                            || (!selected && !manual)
                            || (managed && self.pending_recovery),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if selected {
                            this.save_picked_candidate(window, cx);
                        } else {
                            #[cfg(windows)]
                            this.publish_selected_artwork(window, cx);
                        }
                    })),
            )
    }

    pub(super) fn picker_gallery(&self, width: f32, cx: &Context<Self>) -> Div {
        let mut result = div().flex().flex_col().flex_1().min_h_0().gap_2().child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .child("Available artwork"),
                )
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .child(
                            button("automatic-art", cx)
                                .min_h(px(28.))
                                .label("Use automatic")
                                .ghost()
                                .small()
                                .disabled(
                                    self.is_busy()
                                        || !self.provider_available()
                                        || self.artwork.game.is_none(),
                                )
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.clear_slot(window, cx)),
                                ),
                        )
                        .child(
                            button("import-art", cx)
                                .min_h(px(28.))
                                .label("Import file…")
                                .small()
                                .disabled(self.is_busy() || self.workspace.is_none())
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.image_file(window, cx)),
                                ),
                        ),
                ),
        );
        if !self.provider_available() || self.artwork.game.is_none() {
            return result.child(quiet(
                if self.provider_available() {
                    "Find the game match in the artwork overview."
                } else {
                    "Connect SteamGridDB to browse online images."
                },
                cx,
            ));
        }
        let count = self.artwork.candidates.len();
        let more = self.artwork.gallery_next.map(|next| {
            button("load-more-artwork", cx)
                .min_h(px(28.))
                .label(if self.artwork.gallery_loading {
                    "Loading more artwork…"
                } else if self.artwork.gallery_error.is_some() {
                    "Retry loading more"
                } else {
                    "Load more artwork"
                })
                .small()
                .disabled(self.artwork.gallery_loading)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.fetch_candidate_page(Some(next), window, cx)
                }))
        });
        if count == 0 {
            if more.is_some() {
                return result
                    .children(
                        self.artwork
                            .gallery_error
                            .as_ref()
                            .map(|error| notice(error.clone(), true, cx)),
                    )
                    .children(more);
            }
            if let Some(error) = &self.artwork.gallery_error {
                return result.child(notice(error.clone(), true, cx)).child(
                    button("retry-artwork-gallery", cx)
                        .min_h(px(28.))
                        .label("Retry")
                        .small()
                        .on_click(
                            cx.listener(|this, _, window, cx| this.load_candidates(window, cx)),
                        ),
                );
            }
            return result.child(
                if self.artwork.gallery_loading || self.artwork.details_loading {
                    div()
                        .h(px(118.))
                        .child(Skeleton::new().size_full().rounded(px(CONTROL)))
                } else {
                    div().child(quiet("No available artwork for this slot.", cx))
                },
            );
        }
        let columns = match self.artwork.slot {
            ArtworkSlot::Icon => 4,
            _ if width < 340. => 2,
            _ => 3,
        };
        const SCROLLBAR_WIDTH: f32 = 12.;
        let tile_width =
            (width - SCROLLBAR_WIDTH - 2. - 7. * (columns - 1) as f32) / columns as f32;
        let ratio = match self.artwork.slot {
            ArtworkSlot::Portrait => 1.5,
            ArtworkSlot::Landscape => 0.48,
            ArtworkSlot::Hero | ArtworkSlot::Logo => 0.40,
            ArtworkSlot::Icon => 1.,
        };
        let height = (tile_width * ratio).max(48.);
        let entity = cx.entity();
        let list = uniform_list(
            "candidate-gallery",
            count.div_ceil(columns),
            move |range, window, cx| {
                entity.update(cx, |this, cx| {
                    let needed =
                        visible_artwork(range.clone(), columns, this.artwork.candidates.len());
                    let view = cx.entity().downgrade();
                    let generation = this.artwork.gallery_generation;
                    window.defer(cx, move |window, cx| {
                        let _ = view.update(cx, |this, cx| {
                            if this.artwork.gallery_generation == generation {
                                this.queue_visible_candidates(needed.start, needed.end, window, cx);
                            }
                        });
                    });
                    range
                        .map(|row| {
                            div()
                                .flex()
                                .gap(px(7.))
                                .pt(px(3.))
                                .pb(px(4.))
                                .children(
                                    this.artwork
                                        .candidates
                                        .iter()
                                        .skip(row * columns)
                                        .take(columns)
                                        .map(|asset| {
                                            this.candidate_tile(
                                                asset, tile_width, height, window, cx,
                                            )
                                        }),
                                )
                                .into_any_element()
                        })
                        .collect::<Vec<AnyElement>>()
                })
            },
        )
        .track_scroll(&self.artwork.gallery_scroll)
        .size_full();
        let keyboard_scroll = self.artwork.gallery_scroll.0.borrow().base_handle.clone();

        result = result.child(
            ring(div().id("artwork-gallery-viewport"), CONTROL, cx)
                .role(Role::Group)
                .aria_label("Available artwork. Use arrow keys or Page Up and Page Down to scroll.")
                .focusable()
                .tab_stop(true)
                .border_1()
                .border_color(gpui_kit::transparent_black())
                .flex()
                .flex_1()
                .min_h_0()
                .on_key_down(move |event, window, cx| {
                    let offset = keyboard_scroll.offset();
                    let end = -keyboard_scroll.max_offset().y;
                    let page = keyboard_scroll.bounds().size.height;
                    let y = match event.keystroke.key.as_str() {
                        "up" => offset.y + px(height + 7.),
                        "down" => offset.y - px(height + 7.),
                        "pageup" => offset.y + page,
                        "pagedown" => offset.y - page,
                        "home" => px(0.),
                        "end" => end,
                        _ => return,
                    }
                    .clamp(end, px(0.));
                    if y != offset.y {
                        keyboard_scroll.set_offset(point(offset.x, y));
                        cx.stop_propagation();
                        window.refresh();
                    }
                })
                .child(div().flex_1().min_w_0().h_full().child(list))
                .child(
                    div()
                        .relative()
                        .w(px(SCROLLBAR_WIDTH))
                        .h_full()
                        .flex_shrink_0()
                        .child(
                            Scrollbar::vertical(&self.artwork.gallery_scroll)
                                .viewport_from_layout()
                                .mode(ScrollbarMode::Always),
                        ),
                ),
        );
        result
            .children(
                self.artwork
                    .gallery_error
                    .as_ref()
                    .map(|error| notice(error.clone(), true, cx)),
            )
            .children(more)
    }

    fn candidate_tile(
        &self,
        asset: &ArtworkCandidate,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &Context<Self>,
    ) -> Div {
        let colors = Palette::read(cx);
        let id = asset.id;
        let current = self.artwork.picked_candidate == Some(id);
        let zoom = asset.clone();
        let ready = self.artwork.thumbnails.get(&id).cloned();
        let failed = self.artwork.thumbnail_failed.contains(&id);
        let tile: AnyElement = if let Some((image, arrived)) = ready {
            let fade = if cx.reduce_motion() {
                1.
            } else {
                (arrived.elapsed().as_secs_f32() / 0.16).min(1.)
            };
            if fade < 1. {
                window.request_animation_frame();
            }
            artwork_tile_with_fit(Some(image), cx, width, height, ObjectFit::Contain)
                .opacity(fade)
                .into_any_element()
        } else if failed {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Icon::new(IconName::ImageOff)
                        .size(px(17.))
                        .text_color(colors.muted),
                )
                .into_any_element()
        } else {
            Skeleton::new()
                .size_full()
                .rounded(px(CONTROL))
                .into_any_element()
        };
        let tokens = Tokens::read(cx);
        let selection_label = format!(
            "Select {} image, {} by {} pixels",
            slot_label(asset.slot),
            asset.width,
            asset.height
        );
        let disabled = self.is_busy();
        let select = detail_control(
            ("candidate-image", id as usize),
            selection_label,
            disabled,
            cx,
        )
        .size_full()
        .px_0()
        .aria_selected(current)
        .border_color(if current {
            tokens.primary
        } else {
            tokens.border
        })
        .when(current, |control| control.border_2())
        .child(
            div()
                .size_full()
                .overflow_hidden()
                .rounded(px(CONTROL))
                .child(tile),
        )
        .when(!disabled, |control| {
            control.on_click(cx.listener(move |this, _, _, cx| {
                this.artwork.picked_candidate = Some(id);
                cx.notify();
            }))
        });
        let preview = detail_control(
            ("preview-candidate", id as usize),
            "Preview artwork",
            disabled,
            cx,
        )
        .w(px(28.))
        .px_0()
        .bg(tokens.pill)
        .child("↗")
        .when(!disabled, |control| {
            control.on_click(cx.listener(move |this, _, window, cx| {
                this.open_candidate_preview(zoom.clone(), window, cx);
            }))
        });
        div()
            .relative()
            .w(px(width))
            .h(px(height))
            .child(select)
            .child(
                div()
                    .absolute()
                    .top_1()
                    .right_1()
                    .child(hint(preview, "Preview artwork", cx)),
            )
    }
}

fn visible_artwork(
    rows: std::ops::Range<usize>,
    columns: usize,
    count: usize,
) -> std::ops::Range<usize> {
    (rows.start * columns).min(count)..((rows.end + 1) * columns).min(count)
}

#[cfg(test)]
mod tests {
    use super::visible_artwork;

    #[test]
    fn thumbnail_window_prefetches_a_row_and_can_reach_the_last_candidate() {
        assert_eq!(visible_artwork(0..2, 3, 23), 0..9);
        assert_eq!(visible_artwork(4..6, 3, 23), 12..21);
        assert_eq!(visible_artwork(6..8, 3, 23), 18..23);
    }
}
