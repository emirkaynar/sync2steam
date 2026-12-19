use super::dialog::{Category, setting_field};
use crate::desktop::controls::button;
use crate::desktop::shell::{Desktop, Page, notice, quiet};
use gpui_kit::component::{
    Disableable, IconName,
    button::ButtonVariants,
    input::{Input, InputContentType},
};
use gpui_kit::{Context, Div, ParentElement, Styled, Window, div};

impl Desktop {
    fn update_key(&mut self, clear: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy() || (!clear && self.revealing_saved_artwork_key) {
            return;
        }
        let Some(workspace) = self.workspace() else {
            return;
        };
        let value = (!clear).then(|| self.key_input.read(cx).value().trim().to_owned());
        if value.as_ref().is_some_and(String::is_empty) {
            self.error = Some("Paste a new SteamGridDB API key first.".into());
            cx.notify();
            return;
        }
        self.reset_artwork_key_input(window, cx);
        self.job(
            "Updating protected credentials…",
            move || {
                workspace.set_artwork_key(value.as_deref())?;
                workspace.key_present()
            },
            move |this, result, _, _| {
                if let Some(present) = this.accept(result) {
                    this.key_present = Ok(present);
                    this.reset_library_art();
                    this.artwork.reset_provider();
                    this.status = Some(
                        if clear {
                            "SteamGridDB key cleared."
                        } else {
                            "SteamGridDB key saved."
                        }
                        .into(),
                    );
                }
            },
            window,
            cx,
        );
    }

    pub fn reset_artwork_key_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.revealing_saved_artwork_key = false;
        self.key_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.set_masked(true, window, cx);
        });
    }

    fn toggle_artwork_key_visibility(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.revealing_saved_artwork_key {
            self.reset_artwork_key_input(window, cx);
            cx.notify();
            return;
        }
        let input = self.key_input.read(cx);
        let masked = input.presentation().is_masked();
        if !masked || input.text().len() != 0 || !matches!(self.key_present, Ok(true)) {
            self.key_input.update(cx, |input, cx| {
                input.set_masked(!masked, window, cx);
            });
            cx.notify();
            return;
        }
        let Some(workspace) = self.workspace() else {
            return;
        };
        self.job(
            "Reading saved artwork key…",
            move || workspace.artwork_key(),
            |this, result, window, cx| {
                if this.page != Page::Settings || this.category != Category::Artwork {
                    return;
                }
                if let Some(key) = this.accept(result) {
                    if let Some(key) = key {
                        this.revealing_saved_artwork_key = true;
                        this.key_input.update(cx, |input, cx| {
                            input.set_value(key, window, cx);
                            input.set_masked(false, window, cx);
                        });
                    } else {
                        this.key_present = Ok(false);
                    }
                }
            },
            window,
            cx,
        );
    }

    pub(super) fn artwork_key_field(&self, disabled: bool, cx: &Context<Self>) -> Div {
        let is_masked = self.key_input.read(cx).presentation().is_masked();
        let eye_action = if is_masked {
            "Show API key"
        } else {
            "Hide API key"
        };
        let disabled_save = disabled || self.revealing_saved_artwork_key;
        let state = match &self.key_present {
            Ok(true) if self.settings.offline_artwork => {
                Some("Key saved. Offline artwork mode is on in Advanced.")
            }
            Ok(true) => Some("API key saved."),
            Ok(false) => Some("Add an API key to download SteamGridDB artwork."),
            Err(_) => None,
        };
        div()
            .flex()
            .flex_col()
            .child(setting_field(
                "SteamGridDB",
                Input::new(&self.key_input)
                    .aria_label(if self.revealing_saved_artwork_key {
                        "Saved SteamGridDB API key"
                    } else {
                        "New SteamGridDB API key"
                    })
                    .content_type(InputContentType::Password)
                    .readonly(self.revealing_saved_artwork_key)
                    .disabled(disabled)
                    .suffix(
                        button("show-artwork-key", cx)
                            .icon(if is_masked {
                                IconName::Eye
                            } else {
                                IconName::EyeOff
                            })
                            .ghost()
                            .tooltip(eye_action)
                            .accessibility_label(eye_action)
                            .disabled(disabled)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_artwork_key_visibility(window, cx)
                            })),
                    ),
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .pb_2()
                    .children(state.map(|label| quiet(label, cx)))
                    .children(
                        self.key_present
                            .as_ref()
                            .err()
                            .map(|error| notice(error.clone(), true, cx)),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                button("clear-key", cx)
                                    .label("Clear key")
                                    .ghost()
                                    .disabled(disabled || !matches!(self.key_present, Ok(true)))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.update_key(true, window, cx)
                                    })),
                            )
                            .child(
                                button("save-key", cx)
                                    .label("Save key")
                                    .disabled(disabled_save)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.update_key(false, window, cx)
                                    })),
                            ),
                    ),
            )
    }
}
