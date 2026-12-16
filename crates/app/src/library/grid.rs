use gpui_kit::assets::IconName;
use gpui_kit::base::StyledExt;
use gpui_kit::component::{Icon, skeleton::Skeleton};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, Context, InteractiveElement, IntoElement, ObjectFit, ParentElement, Pixels, Styled,
    StyledImage, Window, black, div, img, px, white,
};
use sync2steam_core::{InstallationState, Product};

use crate::{
    artwork::ui::CoverState,
    desktop::shell::{Desktop, Palette},
};

use super::view::installed_check;

pub(super) const CARD_GAP: f32 = 12.;
pub(super) const MIN_CARD_WIDTH: f32 = 148.;
const CARD_CAPTION_HEIGHT: f32 = 20.;

#[derive(Clone, Copy)]
pub(super) struct GridLayout {
    pub(super) columns: usize,
    pub(super) width: f32,
}

pub(super) fn grid_metrics(width: f32) -> (usize, f32) {
    let columns = (((width + CARD_GAP) / (MIN_CARD_WIDTH + CARD_GAP)) as usize).max(1);
    let card_width = (width - (columns - 1) as f32 * CARD_GAP) / columns as f32;
    (columns, card_width)
}

impl Desktop {
    pub(super) fn grid_row_height(&self, card_width: f32) -> Pixels {
        let caption = if self.settings.show_grid_titles {
            4. + CARD_CAPTION_HEIGHT
        } else {
            0.
        };
        px(card_width * 1.5 + caption + CARD_GAP)
    }

    pub(super) fn game_card(
        &self,
        product: &Product,
        layout: GridLayout,
        tab_stop: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let GridLayout { columns, width } = layout;
        let colors = Palette::read(cx);
        let id = product.id.clone();
        let selected = self.library.checked(&id);
        let focus = &self.game_focus[&id].details;
        let navigate = id.clone();
        let cover = self.cover_state(&id);
        let grayscale = self.settings.grayscale_uninstalled_steam
            && self.library.installation(product) == InstallationState::NotInstalled;
        let has_cover = matches!(&cover, CoverState::Ready(..));
        let title = product.title.clone();
        let height = width * 1.5;
        let keyboard_focus = focus.is_focused(window) && window.last_input_was_keyboard();
        let border = if selected {
            colors.accent
        } else if self.library.focused.as_ref() == Some(&id) {
            colors.text.opacity(0.52)
        } else {
            colors.line
        };
        let card = div()
            .id(id.to_string())
            .relative()
            .w(px(width))
            .h(px(height))
            .flex_shrink_0()
            .rounded(px(10.))
            .overflow_hidden()
            .border_1()
            .border_color(border)
            .bg(colors.raised)
            .on_key_down(cx.listener(move |this, event, window, cx| {
                this.move_game_focus(&navigate, columns, event, window, cx)
            }))
            .child(
                div()
                    .absolute()
                    .inset(px(1.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(match cover {
                        CoverState::Ready(image, arrival) => {
                            let progress =
                                arrival.filter(|_| !cx.reduce_motion()).map_or(1., |time| {
                                    (time.elapsed().as_secs_f32() / 0.18).clamp(0., 1.)
                                });
                            if progress < 1. {
                                window.request_animation_frame();
                            }
                            img(image)
                                .size_full()
                                .object_fit(ObjectFit::Cover)
                                .grayscale(grayscale)
                                .rounded(px(9.))
                                .opacity(progress * (2. - progress))
                                .into_any_element()
                        }
                        CoverState::Loading => {
                            if cx.reduce_motion() {
                                div()
                                    .size_full()
                                    .rounded(px(9.))
                                    .bg(colors.active)
                                    .into_any_element()
                            } else {
                                Skeleton::new()
                                    .size_full()
                                    .rounded(px(9.))
                                    .into_any_element()
                            }
                        }
                        CoverState::Unavailable => div()
                            .w_full()
                            .px_4()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap_2()
                            .text_sm()
                            .text_color(colors.muted)
                            .child(Icon::new(IconName::ImageOff).size(px(22.)))
                            .child(
                                div()
                                    .w_full()
                                    .text_center()
                                    .whitespace_normal()
                                    .line_clamp(3)
                                    .child(if self.settings.show_grid_titles {
                                        "No cover".into()
                                    } else {
                                        title.clone()
                                    }),
                            )
                            .into_any_element(),
                    }),
            )
            .children(keyboard_focus.then(|| {
                div()
                    .absolute()
                    .inset(px(3.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(black())
                    .child(
                        div()
                            .absolute()
                            .inset(px(1.))
                            .rounded(px(7.))
                            .border_1()
                            .border_color(white()),
                    )
            }))
            .child(
                div().absolute().inset_0().child(
                    self.inspect_button(product, tab_stop, cx)
                        .cursor_pointer()
                        .size_full(),
                ),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(1.))
                    .left(px(1.))
                    .right(px(1.))
                    .rounded_b(px(9.))
                    .px_2()
                    .pt_3()
                    .pb_2()
                    .when(has_cover, |overlay| {
                        overlay
                            .bg(gpui_kit::linear_gradient(
                                180.,
                                gpui_kit::linear_color_stop(black().opacity(0.), 0.),
                                gpui_kit::linear_color_stop(black().opacity(0.78), 1.),
                            ))
                            .text_color(white())
                    })
                    .when(!has_cover, |overlay| overlay.text_color(colors.muted))
                    .child(
                        self.store_label(product, cx).gap_2().children(
                            (self.library.installation(product) == InstallationState::Installed)
                                .then(installed_check),
                        ),
                    ),
            )
            .child(
                div().absolute().top(px(6.)).right(px(6.)).child(
                    self.game_checkbox(product, true, tab_stop, cx)
                        .block_mouse_except_scroll(),
                ),
            );
        div()
            .w(px(width))
            .flex()
            .flex_col()
            .gap_1()
            .child(card)
            .children(self.settings.show_grid_titles.then(|| {
                div()
                    .truncate()
                    .text_sm()
                    .line_height(px(CARD_CAPTION_HEIGHT))
                    .font_medium()
                    .child(title)
            }))
            .into_any_element()
    }
}
