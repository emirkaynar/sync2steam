use super::*;
use crate::{
    artwork::cues::SlotCues,
    desktop::{appearance::Palette, controls::switch_control},
};
use gpui_kit::Toggled;

#[derive(Clone, Copy)]
struct Badge {
    hero: bool,
    store: bool,
}

impl Badge {
    fn update(
        self,
        view: &mut Desktop,
        change: impl FnOnce(&mut SlotCues),
        cx: &mut Context<Desktop>,
    ) {
        let cues = &mut view.settings_draft.visual_cues;
        change(if self.hero {
            &mut cues.hero
        } else {
            &mut cues.portrait
        });
        view.refresh_cue_preview(cx);
        cx.notify();
    }

    fn row(self, cues: &SlotCues, disabled: bool, cx: &Context<Desktop>) -> Div {
        let (name, enabled, position) = if self.store {
            ("Store badges", cues.stores, cues.store_corner)
        } else {
            (
                if self.hero {
                    "Not installed badge"
                } else {
                    "Download badge"
                },
                cues.status,
                cues.status_corner,
            )
        };
        let index = self.hero as usize * 2 + self.store as usize;
        let label = format!("{} {name}", if self.hero { "Hero" } else { "Portrait" });
        let picker = self.picker(index, &label, position, disabled || !enabled, cx);
        let toggle = switch_control(
            ("cue-toggle", index),
            label,
            enabled,
            disabled,
            cx.listener(move |view, value: &bool, _, cx| {
                self.update(
                    view,
                    |slot| {
                        if self.store {
                            slot.stores = *value
                        } else {
                            slot.status = *value
                        }
                    },
                    cx,
                );
            }),
            cx,
        );
        setting_row(
            name,
            div()
                .flex()
                .items_center()
                .gap(px(GAP))
                .child(picker)
                .child(toggle),
        )
    }

    fn picker(
        self,
        index: usize,
        label: &str,
        position: Corner,
        disabled: bool,
        cx: &Context<Desktop>,
    ) -> Div {
        let tokens = Tokens::read(cx);
        let muted = Palette::read(cx).muted;
        let corners = [
            [
                (Corner::TopLeft, "Top left"),
                (Corner::TopRight, "Top right"),
            ],
            [
                (Corner::BottomLeft, "Bottom left"),
                (Corner::BottomRight, "Bottom right"),
            ],
        ];
        let mut picker = div()
            .flex()
            .flex_col()
            .rounded(px(7.))
            .border_1()
            .border_color(tokens.border)
            .bg(tokens.island);
        for row in corners {
            let mut line = div().flex();
            for (corner, name) in row {
                if self.hero && matches!(corner, Corner::TopLeft | Corner::BottomLeft) {
                    line = line.child(div().w(px(23.)));
                    continue;
                }
                let selected = corner == position;
                let dot = div()
                    .rounded_full()
                    .size(px(if selected { 8. } else { 5. }))
                    .bg(if selected { tokens.primary } else { muted });
                let cell = div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(23.))
                    .h(px(19.))
                    .rounded(px(5.))
                    .child(dot);
                if disabled {
                    line = line.child(cell);
                    continue;
                }
                let cell = cell
                    .id(("cue-corner", index * 4 + corner as usize))
                    .role(Role::Button)
                    .aria_label(format!("{label}, {name}"))
                    .aria_toggled(if selected {
                        Toggled::True
                    } else {
                        Toggled::False
                    })
                    .cursor_pointer()
                    .hover(move |style| style.bg(tokens.hover))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        self.update(
                            view,
                            |slot| {
                                if self.store {
                                    slot.store_corner = corner
                                } else {
                                    slot.status_corner = corner
                                }
                            },
                            cx,
                        );
                    }));
                line = line.child(hint(ring(cell, 5., cx), name, cx));
            }
            picker = picker.child(line);
        }
        if disabled {
            picker.opacity(0.4)
        } else {
            picker
        }
    }
}

pub(super) fn panel(hero: bool, cues: &SlotCues, disabled: bool, cx: &Context<Desktop>) -> Div {
    setting_group(if hero { "Hero" } else { "Portrait" }, cx)
        .flex_1()
        .min_w(px(250.))
        .children([false, true].map(|store| Badge { hero, store }.row(cues, disabled, cx)))
}
