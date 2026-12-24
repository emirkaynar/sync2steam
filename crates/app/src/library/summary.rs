use gpui_kit::assets::IconName;
use gpui_kit::base::StyledExt;
use gpui_kit::component::Icon;
use gpui_kit::{
    AnyElement, App, AppContext, Context, Div, InteractiveElement, IntoElement, MouseButton,
    ObjectFit, ParentElement, Render, Role, Stateful, StatefulInteractiveElement, Styled,
    StyledImage, WeakEntity, Window, div, img, px,
};
use sync2steam_core::{Product, StoreProductId};
use sync2steam_steam::ArtworkSlot;

use crate::desktop::{
    design::{CONTROL, GAP, ICON_RADIUS, Tokens},
    shell::{Desktop, Palette},
};

use super::model::{Filter, management_status};

impl Desktop {
    pub(crate) fn game_summary(&self, id: &StoreProductId, cx: &mut Context<Self>) -> AnyElement {
        self.render_game_summary(id, cx).into_any_element()
    }

    fn render_game_summary(&self, id: &StoreProductId, cx: &App) -> Div {
        let colors = Palette::read(cx);
        let Some(game) = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.products.iter().find(|game| &game.id == id))
        else {
            return div().text_color(colors.text).child("Game unavailable");
        };
        let installation = Filter::from_installation(self.library.installation(game)).name();
        let management = management_status(self.added_to_steam(id));

        div()
            .text_color(colors.text)
            .flex()
            .items_center()
            .gap(px(GAP))
            .child(self.game_icon(game, cx))
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_semibold()
                            .truncate()
                            .child(self.library.display_title(game).to_owned()),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(colors.muted)
                            .child(format!("{installation} · {management}")),
                    ),
            )
    }

    pub(super) fn game_icon(&self, game: &Product, cx: &App) -> Div {
        let colors = Palette::read(cx);
        let tile = div()
            .size(px(32.))
            .flex_shrink_0()
            .rounded(px(ICON_RADIUS))
            .overflow_hidden()
            .bg(colors.raised)
            .flex()
            .items_center()
            .justify_center();

        if let Some(image) = self.library_image(&game.id, ArtworkSlot::Icon) {
            return tile.child(img(image).size_full().object_fit(ObjectFit::Contain));
        }

        if self.game_icon_pending(&game.id) {
            return tile.child(
                div()
                    .size(px(20.))
                    .rounded(px(5.))
                    .bg(Tokens::read(cx).border),
            );
        }
        let initials: String = self
            .library
            .display_title(game)
            .split_whitespace()
            .filter_map(|word| word.chars().find(|character| character.is_alphanumeric()))
            .take(2)
            .map(|character| character.to_uppercase().next().unwrap_or(character))
            .collect();

        if initials.is_empty() {
            tile.child(
                Icon::new(IconName::Gamepad2)
                    .size(px(16.))
                    .text_color(colors.muted),
            )
        } else {
            tile.text_size(px(12.))
                .font_semibold()
                .text_color(colors.muted)
                .child(initials)
        }
    }
}

pub(super) fn game_context_target(
    target: Stateful<Div>,
    id: &StoreProductId,
    menu_open: bool,
    tooltip_align: gpui_kit::base::Align,
    cx: &Context<Desktop>,
) -> Stateful<Div> {
    let game_id = id.clone();
    let target = target.on_mouse_down(
        MouseButton::Right,
        cx.listener(move |this, event: &gpui_kit::MouseDownEvent, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
            this.open_game_menu(&game_id, event.position, window, cx);
        }),
    );

    if menu_open {
        return target;
    }

    let desktop = cx.entity().downgrade();
    let id = id.clone();
    use crate::desktop::tooltips::{TooltipGroup, hover_tooltip};
    hover_tooltip(target, tooltip_align, TooltipGroup::Games, move |_, cx| {
        cx.new(|_| GameSummaryTooltip {
            desktop: desktop.clone(),
            id: id.clone(),
        })
        .into()
    })
}

struct GameSummaryTooltip {
    desktop: WeakEntity<Desktop>,
    id: StoreProductId,
}

impl Render for GameSummaryTooltip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(desktop) = self.desktop.upgrade() else {
            return div().into_any_element();
        };
        let desktop = desktop.read(cx);
        if desktop.game_menu.is_some() {
            return div().into_any_element();
        }
        let tokens = Tokens::read(cx);
        div()
            .id("game-summary-tooltip")
            .role(Role::Tooltip)
            .max_w(px(320.))
            .p(px(8.))
            .rounded(px(CONTROL))
            .border_1()
            .border_color(tokens.border)
            .bg(crate::desktop::design::Surface::Popover.fill(cx, desktop.material_active))
            .child(desktop.render_game_summary(&self.id, cx))
            .into_any_element()
    }
}
