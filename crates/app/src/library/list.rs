use gpui_kit::assets::IconName;
use gpui_kit::base::StyledExt;
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Context, Div, InteractiveElement, ObjectFit, ParentElement, Role, Stateful,
    StatefulInteractiveElement, Styled, StyledImage, Window, div, img, px,
};
use sync2steam_steam::ArtworkSlot;

use crate::desktop::{
    design::{CONTROL, GAP, Tokens, keyboard, ring_style},
    shell::{Desktop, Palette},
};

use super::{store_badges::STORE_BADGES_COLUMN, view::ResultItem};

pub(super) const ROW_HEIGHT: f32 = 52.;

impl Desktop {
    pub(super) fn library_row(
        &self,
        item: &ResultItem<'_>,
        window: &Window,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let game = item.product;
        let colors = Palette::read(cx);
        let tokens = Tokens::read(cx);
        let active = keyboard(cx)
            && self.is_active_result(&game.id)
            && self.library_results_focus.is_focused(window);
        let inspected = self.library.focused.as_ref() == Some(&game.id);
        let marked = self.library.selected.contains_key(&game.id);
        let steam = self.result_steam_status(&game.id);

        let icon = div()
            .size(px(32.))
            .flex_shrink_0()
            .rounded(px(crate::desktop::design::ICON_RADIUS))
            .overflow_hidden()
            .bg(colors.raised)
            .flex()
            .items_center()
            .justify_center()
            .map(
                |tile| match self.library_image(&game.id, ArtworkSlot::Icon) {
                    Some(image) => tile.child(
                        img(image)
                            .size_full()
                            .rounded(px(crate::desktop::design::ICON_RADIUS))
                            .object_fit(ObjectFit::Contain),
                    ),
                    None => tile.child(
                        Icon::new(IconName::Gamepad2)
                            .size(px(16.))
                            .text_color(colors.muted),
                    ),
                },
            );

        div()
            .when(active, |row| ring_style(row, CONTROL, cx))
            .id(format!("list:{}", game.id.as_str()))
            .role(Role::ListItem)
            .aria_label(self.library.display_title(game).to_owned())
            .aria_position_in_set(item.index)
            .aria_size_of_set(self.library.rows.len())
            .aria_selected(inspected)
            .flex()
            .items_center()
            .w_full()
            .gap(px(8.))
            .h(px(ROW_HEIGHT - 8.))
            .px(px(8.))
            .rounded(px(CONTROL))
            .border_1()
            .border_color(if inspected {
                tokens.primary
            } else {
                tokens.border
            })
            .bg(if inspected {
                tokens.selected
            } else {
                tokens.island
            })
            .when(!inspected, |row| {
                let hover_border = colors.muted;
                row.hover(move |style| style.bg(tokens.hover).border_color(hover_border))
            })
            .child(self.result_checkbox(item, false, cx))
            .child(
                self.result_target(item, false, window, cx)
                    .min_w_0()
                    .flex_1()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap(px(GAP))
                    .rounded(px(CONTROL))
                    .child(icon)
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(px(13.))
                            .font_semibold()
                            .child(self.library.display_title(game).to_owned()),
                    )
                    .child(
                        div()
                            .w(px(STORE_BADGES_COLUMN))
                            .flex_shrink_0()
                            .child(self.store_label(game, cx)),
                    )
                    .child(
                        div()
                            .w(px(108.))
                            .flex_shrink_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(if marked { colors.text } else { colors.muted })
                            .child(steam),
                    )
                    .child(
                        div()
                            .w(px(16.))
                            .flex_shrink_0()
                            .children(self.pending_result_icon(&game.id)),
                    )
                    .child(
                        Icon::new(IconName::ChevronRight)
                            .size(px(14.))
                            .text_color(colors.muted),
                    ),
            )
    }
}
