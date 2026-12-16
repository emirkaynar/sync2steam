use gpui_kit::assets::IconName;
use gpui_kit::base::StyledExt;
use gpui_kit::component::Icon;
use gpui_kit::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ObjectFit, ParentElement, Pixels,
    Styled, StyledImage, div, img, px,
};
use sync2steam_core::{InstallationState, Product};
use sync2steam_steam::ArtworkSlot;

use crate::desktop::shell::{Desktop, Palette};

use super::view::installed_check;

pub(super) const LIST_ROW_HEIGHT: f32 = 44.;
const STORE_COLUMN: f32 = 80.;
const INSTALL_COLUMN: f32 = 88.;
const DETAILS_COLUMN: f32 = 18.;

fn list_columns() -> Div {
    div().flex().items_center().gap_3().px_3()
}

impl Desktop {
    pub(super) fn library_row(
        &self,
        product: &Product,
        width: Pixels,
        tab_stop: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = Palette::read(cx);
        let id = product.id.clone();
        let selected = self.library.checked(&id);
        let inspected = self.library.focused.as_ref() == Some(&id);
        list_columns()
            .id(id.to_string())
            .w(width)
            .h(px(LIST_ROW_HEIGHT))
            .border_b_1()
            .border_color(colors.line)
            .bg(if selected {
                colors.active
            } else if inspected {
                colors.surface
            } else {
                colors.background
            })
            .hover(|style| style.bg(colors.accent.opacity(if selected { 0.15 } else { 0.06 })))
            .on_key_down(cx.listener(move |this, event, window, cx| {
                this.move_game_focus(&id, 1, event, window, cx)
            }))
            .child(self.game_checkbox(product, false, tab_stop, cx))
            .child(
                self.inspect_button(product, tab_stop, cx)
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .items_center()
                    .justify_start()
                    .gap_3()
                    .rounded(px(4.))
                    .focus_visible(|style| style.border_1().border_color(colors.ring))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .size(px(28.))
                                    .flex_shrink_0()
                                    .rounded_md()
                                    .bg(colors.raised)
                                    .children(
                                        self.library_image(&product.id, ArtworkSlot::Icon).map(
                                            |image| {
                                                img(image)
                                                    .size_full()
                                                    .object_fit(ObjectFit::Contain)
                                                    .rounded_md()
                                            },
                                        ),
                                    ),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_medium()
                                    .child(product.title.clone()),
                            ),
                    )
                    .child(
                        self.store_label(product, cx)
                            .w(px(STORE_COLUMN))
                            .flex_shrink_0(),
                    )
                    .child(
                        div().w(px(INSTALL_COLUMN)).flex_shrink_0().children(
                            (self.library.installation(product) == InstallationState::Installed)
                                .then(installed_check),
                        ),
                    )
                    .child(
                        div()
                            .w(px(DETAILS_COLUMN))
                            .flex_shrink_0()
                            .flex()
                            .justify_center()
                            .child(
                                Icon::new(IconName::ChevronRight)
                                    .size(px(14.))
                                    .text_color(colors.text.opacity(0.52)),
                            ),
                    ),
            )
            .into_any_element()
    }
}
