use std::collections::BTreeMap;

use gpui_kit::base::StyledExt;
use gpui_kit::{
    AppContext, Context, Div, Entity, ParentElement, Rgba, Styled, Window,
    component::{
        Disableable, Sizable,
        button::{Button, ButtonVariants},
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

use super::{stores::STORES, view::store_name};

pub(crate) struct BadgeSettings {
    colors: BTreeMap<&'static str, Entity<ColorPickerState>>,
}

impl BadgeSettings {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Desktop>) -> Self {
        let colors = STORES
            .iter()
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
        for store in STORES {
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
        for store in STORES {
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
            .children(STORES.iter().map(|store| {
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
            }))
            .child(
                div().self_end().child(
                    Button::new("reset-store-badges")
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
                STORES
                    .iter()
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
            .rounded(px(4.))
            .border_1()
            .border_color(border)
            .bg(fill)
            .text_color(ink)
            .text_size(px(11.))
            .font_medium()
            .whitespace_nowrap()
            .child(store_name(store).to_owned())
    }

    pub(crate) fn displayed_stores<'a>(&'a self, product: &'a Product) -> [Option<&'a str>; 2] {
        let first = product.id.store();
        let second = self
            .library
            .has_displayed_link(&product.id)
            .then(|| self.library.copies.link_for(product.id.as_str()))
            .flatten()
            .and_then(|(anchor, link)| {
                let other = if anchor == product.id.as_str() {
                    &link.other
                } else {
                    anchor
                };
                let (other, _) = other.split_once(':')?;
                (other != first).then_some(other)
            });
        let mut stores = [Some(first), second];
        if second.is_some_and(|other| other < first) {
            stores.swap(0, 1);
        }
        stores
    }

    pub(crate) fn store_label(&self, product: &Product, cx: &Context<Self>) -> Div {
        div().flex().items_center().gap_1().children(
            self.displayed_stores(product)
                .into_iter()
                .flatten()
                .map(|store| self.store_badge(store, cx)),
        )
    }
}
