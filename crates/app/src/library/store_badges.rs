use std::collections::BTreeMap;

use gpui_kit::base::StyledExt;
use gpui_kit::{
    AppContext, Context, Div, Entity, ParentElement, Rgba, Styled, Window,
    component::{
        Disableable, Sizable,
        button::ButtonVariants,
        color_picker::{ColorPicker, ColorPickerState},
    },
    div, px, rgb,
};
use sync2steam_core::Product;

use crate::{
    desktop::{
        Desktop,
        appearance::{Palette, contrasting_text, mix},
    },
    settings::dialog::{setting_group, setting_row},
};
use gpui_kit::component::ActiveTheme;

use super::{
    model::LibraryState,
    stores::{badge_key, badge_stores},
    view::store_name,
};

pub(super) const STORE_BADGES_COLUMN: f32 = 92.;

pub(crate) struct BadgeSettings {
    colors: BTreeMap<&'static str, Entity<ColorPickerState>>,
}

impl BadgeSettings {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Desktop>) -> Self {
        let colors = badge_stores()
            .map(|store| {
                (
                    store.key,
                    cx.new(|cx| ColorPickerState::new(window, cx).default_value(rgb(store.badge))),
                )
            })
            .collect();
        Self { colors }
    }

    pub(crate) fn reset(
        &self,
        saved: &BTreeMap<String, u32>,
        window: &mut Window,
        cx: &mut Context<Desktop>,
    ) {
        for store in badge_stores() {
            self.colors[store.key].update(cx, |state, cx| {
                state.set_value(
                    rgb(saved.get(store.key).copied().unwrap_or(store.badge) & 0xffffff),
                    window,
                    cx,
                );
            });
        }
    }

    pub(crate) fn value(
        &self,
        saved: &BTreeMap<String, u32>,
        cx: &Context<Desktop>,
    ) -> BTreeMap<String, u32> {
        let mut values = saved.clone();
        for store in badge_stores() {
            let color = self.colors[store.key].read(cx).value().map(|color| {
                let Rgba { r, g, b, .. } = Rgba::from(color);
                let channel = |value: f32| (value.clamp(0., 1.) * 255.).round() as u32;
                channel(r) << 16 | channel(g) << 8 | channel(b)
            });
            if let Some(color) = color.filter(|&color| color != store.badge) {
                values.insert(store.key.to_owned(), color);
            } else {
                values.remove(store.key);
            }
        }
        values
    }
}

impl Desktop {
    pub(crate) fn store_badge_settings(&self, disabled: bool, cx: &Context<Self>) -> Div {
        setting_group("Store badges", cx)
            .children(
                badge_stores()
                    .filter(|store| match store.key {
                        "xbox" => self.settings_draft.xbox_enabled,
                        "xbox-game-pass" => self.settings_draft.include_game_pass(),
                        _ => true,
                    })
                    .map(|store| {
                        let row = if disabled {
                            self.store_badge(store.key, cx)
                        } else {
                            div().child(
                                ColorPicker::new(&self.badge_settings.colors[store.key])
                                    .accessibility_label(format!("{} badge color", store.name))
                                    .small(),
                            )
                        };
                        setting_row(store.name, row)
                    }),
            )
            .child(
                div().self_end().child(
                    crate::desktop::controls::button("reset-store-badges", cx)
                        .label("Reset to defaults")
                        .ghost()
                        .small()
                        .disabled(disabled)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.badge_settings.reset(&BTreeMap::new(), window, cx);
                            cx.notify();
                        })),
                ),
            )
    }

    pub(crate) fn store_badge(&self, store: &str, cx: &Context<Self>) -> Div {
        let colors = Palette::read(cx);
        let base = self
            .settings
            .store_badge_colors
            .get(store)
            .copied()
            .or_else(|| {
                badge_stores()
                    .find(|entry| entry.key == store)
                    .map(|entry| entry.badge)
            });
        let (fill, ink, border) = if let Some(base) = base.filter(|_| !self.high_contrast) {
            let fill = if cx.theme().mode.is_dark() {
                mix(0x1e2026, base, 45)
            } else {
                mix(0xffffff, base, 15)
            };
            (
                rgb(fill).into(),
                rgb(contrasting_text(fill)).into(),
                rgb(mix(fill, base, 45)).into(),
            )
        } else {
            (colors.raised, colors.text, colors.line)
        };
        div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .h(px(20.))
            .px(px(5.))
            .rounded(px(crate::desktop::design::PILL))
            .border_1()
            .border_color(border)
            .bg(fill)
            .text_color(ink)
            .text_size(px(11.))
            .font_medium()
            .whitespace_nowrap()
            .child(store_name(store).to_owned())
    }

    pub(crate) fn store_label(&self, product: &Product, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(2.))
            .whitespace_nowrap()
            .children(
                self.library
                    .displayed_stores(product)
                    .into_iter()
                    .map(|store| self.store_badge(store, cx)),
            )
    }
}

impl LibraryState {
    pub(super) fn displayed_stores<'a>(&'a self, product: &'a Product) -> Vec<&'a str> {
        let mut stores = std::iter::once(badge_key(product))
            .chain(self.linked_badges(&product.id).iter().map(String::as_str))
            .collect::<Vec<_>>();
        stores.sort_unstable();
        stores.dedup();
        stores
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sync2steam_core::{
        AccessEvidence, InstallationEvidence, InstallationState, ProductEvidence, StoreProductId,
    };

    #[test]
    fn badge_groups_use_store_order_and_follow_the_displayed_link() {
        let [gog, epic] =
            [("gog", "1200000001"), ("epic", "store:item:release")].map(|(store, key)| Product {
                id: StoreProductId::new(store, key).unwrap(),
                title: "Fixture".into(),
                installation: InstallationState::Unknown,
                installation_evidence: InstallationEvidence::NoMatchingManifest,
                evidence: ProductEvidence::LauncherCache,
                access: AccessEvidence::Unknown,
            });
        let mut library = LibraryState::default();

        assert_eq!(library.displayed_stores(&gog), ["gog"]);
        library.copies.link(&gog.id, &epic.id).unwrap();
        library.project(std::slice::from_ref(&gog));
        assert_eq!(library.displayed_stores(&gog), ["gog"]);

        let products = [gog, epic];
        library.project(&products);
        assert_eq!(library.displayed_stores(&products[0]), ["epic", "gog"]);
    }

    #[test]
    fn catalog_badge_uses_the_visible_products_evidence() {
        let mut product = Product {
            id: StoreProductId::new("xbox", "ABCD12345678").unwrap(),
            title: "Fixture".into(),
            installation: InstallationState::Unknown,
            installation_evidence: InstallationEvidence::NoMatchingManifest,
            evidence: ProductEvidence::GamePassCatalog,
            access: AccessEvidence::Unknown,
        };
        let library = LibraryState::default();
        assert_eq!(
            library.displayed_stores(&product),
            [super::super::stores::GAME_PASS.key]
        );
        product.evidence = ProductEvidence::LauncherCache;
        assert_eq!(library.displayed_stores(&product), ["xbox"]);
    }
}
