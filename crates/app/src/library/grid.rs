use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::base::StyledExt;
use gpui_kit::component::{Icon, skeleton::Skeleton};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Animation, AnimationExt, Context, Div, InteractiveElement, ObjectFit, ParentElement, Pixels,
    Role, Stateful, StatefulInteractiveElement, Styled, StyledImage, Window, div, img, px,
};
use sync2steam_core::Product;

use crate::artwork::ui::CoverState;
use crate::desktop::{
    design::{CONTROL, GAP, PILL, RADIUS, Tokens, keyboard, ring_style},
    shell::{Desktop, Palette},
};

use super::{summary::game_context_target, view::ResultItem};

const COVER_HOVER: &str = "library-cover";
const CAPTION_GAP: f32 = 6.;
const CAPTION_HEIGHT: f32 = CAPTION_GAP + 22.;
const BADGE_INSET: f32 = 8.;
const COVER_FADE: Duration = Duration::from_millis(180);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct GridLayout {
    pub columns: usize,
    pub row_height: Pixels,
    cover_width: Pixels,
}

impl GridLayout {
    pub(super) fn new(width: Pixels, preferred_width: f32, captions: bool, gap: Pixels) -> Self {
        let columns = (((width + px(GAP)).to_f64() / f64::from(preferred_width + GAP)).round()
            as u16)
            .max(1) as usize;
        let cover_width = (width - gap * (columns - 1)) / columns as f32;
        Self {
            columns,
            row_height: cover_width * 1.5 + px(if captions { CAPTION_HEIGHT } else { 0. } + GAP),
            cover_width,
        }
    }

    fn cover_height(self) -> Pixels {
        self.cover_width * 1.5
    }
}

impl Desktop {
    pub(super) fn game_card(
        &self,
        item: &ResultItem<'_>,
        layout: GridLayout,
        window: &Window,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let tokens = Tokens::read(cx);
        let colors = Palette::read(cx);
        let game = item.product;
        let inspected = self.library.focused.as_ref() == Some(&game.id);
        let active = keyboard(cx)
            && self.is_active_result(&game.id)
            && self.library_results_focus.is_focused(window);
        let caption = self.settings.show_grid_titles;
        let title = self.library.display_title(game).to_owned();
        let cover_radius = px(RADIUS);
        let hover_border = colors.muted;

        let cover = div()
            .relative()
            .w_full()
            .h(layout.cover_height())
            .rounded(cover_radius)
            .overflow_hidden()
            .bg(colors.raised)
            .child(self.cover_image(game, cover_radius, cx))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .rounded(cover_radius)
                    .border_2()
                    .border_color(if inspected {
                        tokens.primary
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .when(!inspected, |outline| {
                        outline
                            .group_hover(COVER_HOVER, move |style| style.border_color(hover_border))
                    }),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(BADGE_INSET))
                    .left(px(BADGE_INSET))
                    .right(px(BADGE_INSET))
                    .child(self.store_label(game, cx)),
            );

        let cover = cover.when(active, |cover| ring_style(cover, RADIUS, cx));
        let target = game_context_target(
            self.result_target(item, window, cx),
            &game.id,
            self.game_menu.is_some(),
            gpui_kit::base::Align::Center,
            cx,
        )
        .group(COVER_HOVER)
        .flex()
        .flex_col()
        .min_w_0()
        .w_full()
        .child(cover)
        .when(caption, |target| {
            target.child(
                div()
                    .w_full()
                    .h(px(CAPTION_HEIGHT))
                    .pt(px(CAPTION_GAP))
                    .truncate()
                    .text_size(px(13.))
                    .font_semibold()
                    .child(title.clone()),
            )
        });

        div()
            .id(format!("cover:{}", game.id.as_str()))
            .role(Role::GridCell)
            .aria_column_index(
                (if item.index >= self.library.visible_count {
                    item.index - self.library.visible_count
                } else {
                    item.index
                }) % layout.columns,
            )
            .aria_label(title)
            .aria_selected(inspected)
            .relative()
            .min_w_0()
            .child(target)
            .children(self.pending_result_icon(&game.id).map(|marker| {
                div()
                    .absolute()
                    .left(px(8.))
                    .top(px(8.))
                    .size(px(28.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(CONTROL))
                    .bg(tokens.island)
                    .child(marker)
            }))
            .child(
                div()
                    .absolute()
                    .right(px(8.))
                    .top(px(8.))
                    .child(self.result_checkbox(item, true, cx)),
            )
    }

    fn cover_image(&self, game: &Product, radius: Pixels, cx: &Context<Self>) -> Div {
        let colors = Palette::read(cx);
        let frame = div().size_full();
        match self.cover_state(&game.id) {
            CoverState::Loading if cx.reduce_motion() => frame.child(cover_skeleton(&colors)),
            CoverState::Loading => frame
                .relative()
                .child(Skeleton::new().size_full())
                .child(div().absolute().size_full().child(cover_skeleton(&colors))),
            CoverState::Ready(image, arrived) => {
                let picture = img(image)
                    .size_full()
                    .rounded(radius)
                    .object_fit(ObjectFit::Cover);
                let fade =
                    arrived.filter(|arrived| !cx.reduce_motion() && arrived.elapsed() < COVER_FADE);
                if let Some(arrived) = fade {
                    frame.child(picture.with_animation(
                        format!("cover-arrival:{}", game.id.as_str()),
                        Animation::new(COVER_FADE),
                        move |picture, _| {
                            let progress =
                                arrived.elapsed().as_secs_f32() / COVER_FADE.as_secs_f32();
                            picture.opacity(progress.min(1.))
                        },
                    ))
                } else {
                    frame.child(picture)
                }
            }
            CoverState::Unavailable => frame.child(
                div()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .items_center()
                    .size_full()
                    .px(px(12.))
                    .gap(px(8.))
                    .text_center()
                    .child(
                        Icon::new(IconName::ImageOff)
                            .size(px(24.))
                            .text_color(colors.muted),
                    )
                    .child(
                        div()
                            .line_clamp(3)
                            .text_size(px(13.))
                            .font_medium()
                            .child(self.library.display_title(game).to_owned()),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(colors.muted)
                            .child("No cover"),
                    ),
            ),
        }
    }
}

fn cover_skeleton(colors: &Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .justify_center()
        .items_center()
        .size_full()
        .gap(px(8.))
        .child(
            div()
                .w(px(30.))
                .h(px(30.))
                .rounded(px(crate::desktop::design::ICON_RADIUS))
                .bg(colors.line),
        )
        .child(div().w(px(52.)).h(px(5.)).rounded(px(PILL)).bg(colors.line))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portraits_fill_equal_tracks_at_the_minimum_and_large_client_sizes() {
        // Fixed details island, spacing, borders, library insets and scrollbar gutter.
        let chrome = 364. + 12. + 24. + 2. + 24. + 12.;
        for (viewport, expected) in [
            (1040., [5, 4, 4, 3, 3]),
            (2560., [17, 15, 13, 11, 9]),
            (3840., [28, 24, 21, 18, 15]),
        ] {
            let width = px(viewport - chrome);
            for (preferred, columns) in [112., 132., 152., 180., 216.].into_iter().zip(expected) {
                let layout = GridLayout::new(width, preferred, false, px(GAP));
                assert_eq!(layout.columns, columns);
                let track = layout.cover_width * columns + px(GAP) * (columns - 1);
                assert!((track - width).abs() < px(0.001));
                assert_eq!(layout.cover_height(), layout.cover_width * 1.5);
                assert_eq!(layout.row_height, layout.cover_height() + px(GAP));
                let with_title = GridLayout::new(width, preferred, true, px(GAP));
                assert_eq!(with_title.cover_width, layout.cover_width);
                assert!(
                    (with_title.row_height - layout.row_height - px(CAPTION_HEIGHT)).abs()
                        < px(0.001)
                );
            }
        }
    }

    #[test]
    fn compact_and_extra_large_covers_leave_room_for_the_linked_badge_group() {
        let width = px(602.);
        for preferred in [112., 216.] {
            let layout = GridLayout::new(width, preferred, false, px(GAP));
            let available = layout.cover_width - px(2. * BADGE_INSET);
            assert!(available >= px(super::super::store_badges::STORE_BADGES_COLUMN));
        }
    }

    #[test]
    fn column_count_rounds_to_nearest_and_has_at_least_one_track() {
        assert_eq!(GridLayout::new(px(397.), 152., false, px(GAP)).columns, 2);
        assert_eq!(GridLayout::new(px(398.), 152., false, px(GAP)).columns, 3);
        let single = GridLayout::new(px(40.), 152., false, px(GAP));
        assert_eq!(single.columns, 1);
        assert_eq!(single.cover_width, px(40.));
    }
}
