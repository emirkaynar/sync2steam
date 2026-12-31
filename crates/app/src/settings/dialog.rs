use std::path::PathBuf;

use gpui_kit::base::StyledExt;
use gpui_kit::component::{
    Disableable, Icon, IconName, Sizable,
    button::ButtonVariants,
    input::Input,
    menu::{DropdownMenu, PopupMenuItem},
    spinner::Spinner,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Context, Div, InteractiveElement, IntoElement, ParentElement, PathPromptOptions, Role,
    StatefulInteractiveElement, Styled, Toggled, Window, div, img, point, px,
};

use super::{Appearance, Settings, WindowMaterial, cover_size::CoverSizeSlider};
use crate::library::session::{Scan, clear_destination};

use crate::desktop::{
    BRAND_ASSET,
    appearance::Palette,
    controls::{button, switch_control},
    design::{CONTROL, GAP, INSET, PILL, RADIUS, Tokens, ring},
    shell::{Desktop, Page, notice, quiet},
};

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum Category {
    Appearance,
    Steam,
    Artwork,
    VisualCues,
    Stores,
    Background,
    Advanced,
    About,
}

impl Category {
    const ALL: [Self; 8] = [
        Self::Appearance,
        Self::Steam,
        Self::Stores,
        Self::Artwork,
        Self::VisualCues,
        Self::Background,
        Self::Advanced,
        Self::About,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Steam => "Steam",
            Self::Artwork => "Artwork",
            Self::VisualCues => "Visual cues",
            Self::Stores => "Stores",
            Self::Background => "Background updates",
            Self::Advanced => "Advanced",
            Self::About => "About",
        }
    }

    fn icon(self) -> gpui_kit::assets::IconName {
        use gpui_kit::assets::IconName;
        match self {
            Self::Appearance => IconName::Palette,
            Self::Steam => IconName::HardDrive,
            Self::Artwork => IconName::GalleryVerticalEnd,
            Self::VisualCues => IconName::Tags,
            Self::Stores => IconName::Inbox,
            Self::Background => IconName::RefreshCw,
            Self::Advanced => IconName::FolderOpen,
            Self::About => IconName::Info,
        }
    }
}

impl Desktop {
    fn render_about(&self, cx: &Context<Self>) -> Div {
        let link = |id: &'static str, label: &'static str, url: &'static str| {
            button(id, cx)
                .label(label)
                .disabled(self.is_busy())
                .on_click(move |_, _, cx| cx.open_url(url))
        };
        let open_logs = button("about-open-logs", cx)
            .label("Open logs folder")
            .disabled(self.is_busy() || self.workspace.is_none() || !cfg!(windows));
        #[cfg(windows)]
        let open_logs = open_logs.on_click(cx.listener(|this, _, window, cx| {
            let Some(workspace) = this.workspace() else {
                return;
            };
            this.job(
                "Opening logs folder…",
                move || crate::platform::open_directory(&workspace.diagnostics_directory()?),
                |this, result, _, _| {
                    this.accept(result);
                },
                window,
                cx,
            );
        }));
        div()
            .flex()
            .flex_col()
            .gap(px(GAP))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(GAP))
                    .child(img(BRAND_ASSET).size(px(64.)).flex_shrink_0())
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().text_xl().font_semibold().child("Sync2Steam"))
                            .child(quiet(concat!("Version ", env!("CARGO_PKG_VERSION")), cx)),
                    ),
            )
            .child(
                setting_group("Project", cx)
                    .child(setting_row(
                        "Developer · Emir Kaynar",
                        link(
                            "about-developer",
                            "emirkaynar.com",
                            "https://emirkaynar.com",
                        ),
                    ))
                    .child(setting_row(
                        "Source code",
                        link(
                            "about-repository",
                            "GitHub repository",
                            "https://github.com/emirkaynar/sync2steam",
                        ),
                    ))
                    .child(setting_row(
                        "Issues",
                        link(
                            "about-issues",
                            "GitHub issues",
                            "https://github.com/emirkaynar/sync2steam/issues",
                        ),
                    ))
                    .child(setting_row(
                        "License",
                        link(
                            "about-license",
                            concat!(env!("CARGO_PKG_LICENSE"), " license"),
                            "https://github.com/emirkaynar/sync2steam/blob/master/LICENSE",
                        ),
                    )),
            )
            .child(
                setting_group("Diagnostics", cx).child(setting_row("Application logs", open_logs)),
            )
    }

    pub(crate) fn leave_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.switch_page(Page::Library, window, cx);
    }

    pub fn reset_settings_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.collections.reset(window, cx);
        self.badge_settings
            .reset(&self.settings.store_badge_colors, window, cx);
        for (input, path) in [
            (&self.epic_path, &self.settings.epic_manifests),
            (&self.steam_path, &self.settings.steam_root),
        ] {
            input.update(cx, |input, cx| {
                input.set_value(path.to_string_lossy().into_owned(), window, cx)
            });
        }
    }

    pub(super) fn settings_from_draft(&self, cx: &Context<Self>) -> (Settings, bool) {
        let mut settings = self.settings_draft.clone();
        settings.store_badge_colors = self.badge_settings.value(&settings.store_badge_colors, cx);
        settings.steam_profile = self.settings.steam_profile;
        settings.epic_manifests = normalize_settings_path(&self.epic_path.read(cx).value());
        let steam_root = normalize_settings_path(&self.steam_path.read(cx).value());
        let destination_changed = self.steam_path_changed(&steam_root);
        if destination_changed {
            settings.steam_profile = None;
        }
        settings.steam_root = steam_root;
        (settings, destination_changed)
    }

    fn steam_path_changed(&self, candidate: &std::path::Path) -> bool {
        normalize_settings_path(&self.settings.steam_root.to_string_lossy()) != candidate
    }

    pub(crate) fn artwork_refresh_has_unsaved_changes(&self, cx: &Context<Self>) -> bool {
        let (draft, _) = self.settings_from_draft(cx);
        let mut current = self.settings.clone();
        current.epic_manifests = normalize_settings_path(&current.epic_manifests.to_string_lossy());
        current.steam_root = normalize_settings_path(&current.steam_root.to_string_lossy());
        draft != current
    }

    fn save_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(target_arch = "wasm32")]
        if self.workspace.is_none() {
            self.settings = self.settings_draft.clone();
            self.settings.store_badge_colors = self
                .badge_settings
                .value(&self.settings.store_badge_colors, cx);
            self.library.copies = self.copy_editor.settings_draft.clone();
            if let Some(account) = self.valid_account() {
                let preferences = self.collections.value(cx);
                if self.collections.saved.as_ref() != Ok(&preferences) {
                    self.collections
                        .fixture_preferences
                        .insert(account, preferences.clone());
                    self.collections.saved = Ok(preferences);
                }
            }
            self.apply_appearance(window, cx);
            self.switch_page(Page::Library, window, cx);
            return;
        }
        if crate::desktop::fixture_enabled() && self.workspace.is_none() {
            self.settings.window_material = self.settings_draft.window_material;
            self.settings.cover_size = self.settings_draft.cover_size;
            self.apply_appearance(window, cx);
            self.leave_settings(window, cx);
            return;
        }
        let Some(workspace) = self.workspace() else {
            return;
        };
        let (settings, destination_changed) = self.settings_from_draft(cx);
        let previous = self.settings.clone();
        let copy_current = self.library.copies.clone();
        let copy_draft = self.copy_editor.settings_draft.clone();
        let copies_changed = !destination_changed
            && self.copy_editor.load_error.is_none()
            && copy_current != copy_draft;
        let preferences = self.collections.value(cx);
        let collections_changed = !destination_changed
            && self
                .collections
                .saved
                .as_ref()
                .is_ok_and(|saved| *saved != preferences);
        self.job(
            "Saving and checking paths…",
            move || {
                if previous.artwork_preferences != settings.artwork_preferences {
                    workspace.remember_artwork_content_policy(&previous)?;
                }
                if let Some(profile) = settings.steam_profile
                    && copies_changed
                {
                    workspace.save_copy_preferences(
                        &settings,
                        profile,
                        &copy_current,
                        copy_draft,
                    )?;
                }
                if let Some(profile) = settings.steam_profile
                    && collections_changed
                {
                    workspace.save_collection_preferences(&settings, profile, &preferences)?;
                }
                workspace.save_settings(&settings)?;
                let scan = Scan::load(&workspace, &settings);
                Ok((previous, settings, scan))
            },
            move |this, result, window, cx| {
                if let Some((previous, settings, scan)) = this.accept(result) {
                    this.invalidate_preview();
                    if destination_changed {
                        clear_destination(this);
                    }
                    this.settings = settings;
                    if !this.settings.xbox_enabled {
                        this.library.stores.remove("xbox");
                    }
                    if !this.settings.include_game_pass() {
                        this.library
                            .stores
                            .remove(crate::library::stores::GAME_PASS.key);
                    }
                    this.apply_appearance(window, cx);
                    this.reset_library_art();
                    this.reset_settings_inputs(window, cx);
                    this.artwork.reset_provider();
                    this.accept_scan(scan, window, cx);
                    this.leave_settings(window, cx);
                    this.on_artwork_settings_saved(&previous, copies_changed, window, cx);
                }
            },
            window,
            cx,
        );
    }

    fn pick_folder(&mut self, steam: bool, window: &Window, cx: &mut Context<Self>) {
        self.pick_path(
            false,
            if steam {
                "Choose the Steam installation folder"
            } else {
                "Choose the Epic manifests folder"
            },
            move |this, path, window, cx| {
                let input = if steam {
                    &this.steam_path
                } else {
                    &this.epic_path
                };
                input.update(cx, |input, cx| {
                    input.set_value(path.to_string_lossy().into_owned(), window, cx)
                });
            },
            window,
            cx,
        );
    }

    pub fn pick_path(
        &mut self,
        file: bool,
        prompt: &'static str,
        picked: impl FnOnce(&mut Self, PathBuf, &mut Window, &mut Context<Self>) + 'static,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy() || cfg!(target_arch = "wasm32") {
            return;
        }
        let request = cx.prompt_for_paths(PathPromptOptions {
            files: file,
            directories: !file,
            multiple: false,
            prompt: Some(prompt.into()),
        });
        self.busy = Some("Waiting for file picker…");
        cx.notify();
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.busy = None;
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            picked(view, path, window, cx);
                        }
                    }
                    Ok(Err(error)) => {
                        view.error = Some(format!("File picker unavailable. {error}"))
                    }
                    Ok(Ok(None)) | Err(_) => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn path_field(&self, steam: bool, cx: &Context<Self>) -> Div {
        let (label, input, id) = if steam {
            ("Steam folder", &self.steam_path, "browse-steam-folder")
        } else {
            ("Manifests folder", &self.epic_path, "browse-epic-folder")
        };
        let disabled = self.is_busy() || self.workspace.is_none();
        setting_field(
            label,
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(input).aria_label(label).disabled(disabled)),
                )
                .child(
                    button(id, cx)
                        .label("Browse…")
                        .accessibility_label(format!("Browse for {label}"))
                        .rounded(px(CONTROL))
                        .min_h(px(28.))
                        .disabled(disabled)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.pick_folder(steam, window, cx)
                        })),
                ),
        )
    }

    fn theme_menu(&self, disabled: bool, cx: &Context<Self>) -> impl IntoElement {
        let appearance = self.settings_draft.appearance;
        let name = match appearance {
            Appearance::System => "System",
            Appearance::Light => "Light",
            Appearance::Dark => "Dark",
        };
        let view = cx.weak_entity();
        button("appearance-theme", cx)
            .label(name)
            .min_h(px(28.))
            .icon(IconName::ChevronsUpDown)
            .accessibility_label(format!("Theme: {name}"))
            .disabled(disabled)
            .dropdown_menu(move |menu, _, _| {
                [
                    (Appearance::System, "System"),
                    (Appearance::Light, "Light"),
                    (Appearance::Dark, "Dark"),
                ]
                .into_iter()
                .fold(menu, |menu, (mode, label)| {
                    let view = view.clone();
                    menu.item(
                        PopupMenuItem::new(label)
                            .checked(appearance == mode)
                            .on_click(move |_, _, cx| {
                                let _ = view.update(cx, |this, cx| {
                                    this.settings_draft.appearance = mode;
                                    cx.notify();
                                });
                            }),
                    )
                })
            })
    }

    fn material_choices(&self, disabled: bool, cx: &Context<Self>) -> Div {
        let colors = Palette::read(cx);
        let tokens = Tokens::read(cx);
        div()
            .flex()
            .items_center()
            .gap_1()
            .p_1()
            .rounded(px(PILL))
            .bg(tokens.island)
            .children(
                [
                    (WindowMaterial::Mica, "Mica"),
                    (WindowMaterial::MicaAlt, "Mica Alt"),
                    (WindowMaterial::Acrylic, "Acrylic"),
                ]
                .map(|(preference, name)| {
                    let selected = self.settings_draft.window_material == preference;
                    ring(
                        div()
                            .id(("window-material", preference as usize))
                            .role(Role::Button)
                            .when(!disabled, |choice| choice.focusable().tab_stop(true))
                            .flex()
                            .items_center()
                            .justify_center(),
                        PILL,
                        cx,
                    )
                    .aria_label(format!("Window material: {name}"))
                    .aria_toggled(toggled(selected))
                    .child(name)
                    .min_w(px(52.))
                    .min_h(px(24.))
                    .px_2()
                    .rounded(px(PILL))
                    .text_sm()
                    .border_1()
                    .border_color(if !selected && self.high_contrast {
                        tokens.border
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .bg(if selected {
                        tokens.primary
                    } else {
                        tokens.island
                    })
                    .text_color(if selected {
                        colors.accent_text
                    } else {
                        colors.text
                    })
                    .when(!disabled, |choice| {
                        choice
                            .cursor_pointer()
                            .hover(|style| {
                                if selected {
                                    style
                                } else {
                                    style.bg(tokens.hover)
                                }
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.is_busy() {
                                    this.settings_draft.window_material = preference;
                                    cx.notify();
                                }
                            }))
                    })
                }),
            )
    }

    fn open_settings_category(
        &mut self,
        category: Category,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.category == category {
            return;
        }
        if self.category == Category::VisualCues {
            self.artwork_settings.reset_preview();
        }
        if self.category == Category::Artwork {
            self.reset_artwork_key_input(window, cx);
        }
        if matches!(self.category, Category::Artwork | Category::Advanced) {
            self.reset_artwork_cache_confirmation();
        }
        self.category = category;
        self.settings_scroll.set_offset(point(px(0.), px(0.)));
        self.load_active_settings_category(window, cx);
        cx.notify();
    }

    fn settings_sidebar(&self, cx: &Context<Self>) -> impl IntoElement {
        let colors = Palette::read(cx);
        let tokens = Tokens::read(cx);

        div()
            .id("settings-navigation")
            .role(Role::Navigation)
            .aria_label("Settings categories")
            .w(px(200.))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap_1()
            .children(Category::ALL.map(|category| {
                let selected = self.category == category;
                let contrast_selection = selected && self.high_contrast;
                ring(
                    div()
                        .id(("settings-category", category as usize))
                        .role(Role::Button)
                        .focusable()
                        .tab_stop(!self.is_busy())
                        .flex()
                        .items_center()
                        .cursor_pointer(),
                    CONTROL,
                    cx,
                )
                .when(category == Category::Appearance, |entry| {
                    entry.track_focus(&self.settings_entry.clone().tab_stop(!self.is_busy()))
                })
                .aria_label(category.name())
                .aria_toggled(toggled(selected))
                .rounded(px(CONTROL))
                .min_h(px(36.))
                .p_2()
                .gap_2()
                .text_sm()
                .justify_start()
                .w_full()
                .border_2()
                .border_color(gpui_kit::transparent_black())
                .bg(if contrast_selection {
                    tokens.primary
                } else if selected {
                    tokens.selected
                } else {
                    gpui_kit::transparent_black()
                })
                .text_color(if contrast_selection {
                    colors.accent_text
                } else {
                    colors.text
                })
                .hover(|style| {
                    if selected {
                        style
                    } else {
                        style.bg(tokens.hover)
                    }
                })
                .child(Icon::new(category.icon()).size(px(16.)).flex_shrink_0())
                .child(div().whitespace_nowrap().child(category.name()))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if !this.is_busy() {
                        this.open_settings_category(category, window, cx);
                    }
                }))
            }))
    }

    pub(crate) fn load_active_settings_category(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        match self.category {
            Category::VisualCues => self.load_cue_preview(cx),
            Category::Advanced => self.load_backups(window, cx),
            Category::Background => self.load_background_status(window, cx),
            _ => {}
        }
    }

    pub fn render_settings(&self, cx: &Context<Self>) -> impl IntoElement {
        let colors = Palette::read(cx);
        let disabled = self.is_busy() || self.workspace.is_none();
        let appearance_disabled =
            self.is_busy() || (self.workspace.is_none() && !cfg!(target_arch = "wasm32"));
        let retry_workspace = appearance_disabled
            && self.workspace.is_none()
            && !cfg!(target_arch = "wasm32")
            && !crate::desktop::fixture_enabled();
        let native_preferences_disabled =
            self.is_busy() || (appearance_disabled && !crate::desktop::fixture_enabled());
        let dirty = self.artwork_refresh_has_unsaved_changes(cx)
            || self
                .collections
                .saved
                .as_ref()
                .is_ok_and(|saved| *saved != self.collections.value(cx));
        let draft = &self.settings_draft;
        let destination_changed =
            self.steam_path_changed(&normalize_settings_path(&self.steam_path.read(cx).value()));
        let panel = match self.category {
            Category::Appearance => div()
                .flex()
                .flex_col()
                .gap(px(GAP))
                .child(
                    setting_group("Window", cx)
                        .child(setting_row("Theme", self.theme_menu(appearance_disabled, cx)))
                        .child(setting_row(
                            "Window material",
                            self.material_choices(native_preferences_disabled, cx),
                        )),
                )
                .child(
                    setting_group("Library", cx)
                        .child(setting_row(
                            "Cover size",
                            CoverSizeSlider::new(draft.cover_size, native_preferences_disabled, cx),
                        ))
                        .child(setting_switch(
                            "show-grid-titles",
                            "Show titles under covers",
                            draft.show_grid_titles,
                            appearance_disabled,
                            |view, value| view.settings_draft.show_grid_titles = value,
                            cx,
                        ))
                        .child(setting_switch(
                            "reduce-motion",
                            "Reduce motion",
                            draft.reduce_motion,
                            appearance_disabled,
                            |view, value| view.settings_draft.reduce_motion = value,
                            cx,
                        )),
                )
                .child(self.store_badge_settings(appearance_disabled, cx)),
            Category::Steam => div()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    setting_group("Destination", cx)
                        .child(self.path_field(true, cx))
                        .child(setting_field("Steam profile", self.profile_select()))
                        .children(
                            self.profiles_error
                                .as_ref()
                                .map(|error| notice(error.clone(), true, cx)),
                        )
                        .children(
                            self.target_error
                                .as_ref()
                                .map(|error| notice(error.clone(), true, cx)),
                        ),
                )
                .child(
                    setting_group("When applying changes", cx).child(setting_switch(
                        "ask-before-steam-restart",
                        "Ask before restarting Steam",
                        draft.ask_before_steam_restart,
                        appearance_disabled,
                        |view, value| view.settings_draft.ask_before_steam_restart = value,
                        cx,
                    )),
                )
                .child(self.collection_settings(appearance_disabled || destination_changed, cx)),
            Category::Artwork => self.render_artwork_settings(native_preferences_disabled, disabled, cx),
            Category::VisualCues => self.visual_cue_settings(native_preferences_disabled, cx),
            Category::Stores => div()
                .flex()
                .flex_col()
                .gap_3()
                .child(self.render_copy_preferences(appearance_disabled || destination_changed, cx))
                .child(
                    setting_group("Epic Games", cx)
                        .child(self.path_field(false, cx))
                        .child(setting_switch(
                            "auto-close-epic",
                            "Close Epic after the game exits",
                            draft.close_epic_after_game,
                            appearance_disabled,
                            |view, value| view.settings_draft.close_epic_after_game = value,
                            cx,
                        )),
                )
                .child(setting_group("GOG Galaxy", cx)
                    .child(setting_switch(
                        "auto-close-galaxy",
                        "Close Galaxy after the game exits",
                        draft.close_galaxy_after_game,
                        appearance_disabled,
                        |view, value| view.settings_draft.close_galaxy_after_game = value,
                        cx,
                    ))
                    .child(quiet("Applies when Sync2Steam opens Galaxy from Steam and can confirm sync and downloads are finished.", cx)))
                .child(setting_group("Xbox", cx)
                    .child(setting_switch(
                        "enable-xbox",
                        "Include Xbox PC games",
                        draft.xbox_enabled,
                        appearance_disabled,
                        |view, value| view.settings_draft.xbox_enabled = value,
                        cx,
                    ))
                    .child(quiet("Reads installed games and cached library history. Access may have changed.", cx))
                    .child(setting_switch(
                        "enable-xbox-game-pass",
                        "Include Game Pass catalog",
                        draft.include_game_pass(),
                        appearance_disabled || !draft.xbox_enabled,
                        |view, value| view.settings_draft.xbox_game_pass_enabled = value,
                        cx,
                    ))
                    .child(quiet("Browse with the Xbox Game Pass filter. Turning this off also hides installed Game Pass-only games.", cx))),
            Category::Background => self.background_settings(appearance_disabled, cx),
            Category::Advanced => self.render_advanced_settings(appearance_disabled, disabled, cx),
            Category::About => self.render_about(cx),
        };

        div()
            .flex()
            .flex_1()
            .min_h_0()
            .flex_col()
            .gap(px(GAP))
            .bg(colors.surface)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap(px(GAP))
                    .child(self.settings_sidebar(cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .id("settings-category-heading")
                                    .role(Role::Heading)
                                    .aria_level(2)
                                    .aria_label(self.category.name())
                                    .px(px(INSET))
                                    .text_xl()
                                    .font_semibold()
                                    .child(self.category.name()),
                            )
                            .child(Self::scroll_panel(
                                Self::panel("settings-panel").child(panel),
                                &self.settings_scroll,
                                "Settings content",
                                false,
                                cx,
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .justify_end()
                    .gap_2()
                    .pt_1()
                    .children(self.busy.map(|status| {
                        div()
                            .id("settings-progress")
                            .role(Role::Status)
                            .aria_label(status)
                            .flex()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .mr_auto()
                            .text_sm()
                            .child(if cx.reduce_motion() {
                                Icon::new(IconName::Loader)
                                    .small()
                                    .text_color(colors.muted)
                                    .into_any_element()
                            } else {
                                Spinner::new()
                                    .small()
                                    .color(colors.muted)
                                    .into_any_element()
                            })
                            .child(div().min_w_0().child(status))
                    }))
                    .child(
                        if dirty {
                            button("cancel-settings", cx).label("Cancel").ghost()
                        } else {
                            button("cancel-settings", cx).label("Done")
                        }
                        .min_h(px(32.))
                        .disabled(self.is_busy())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.leave_settings(window, cx);
                        })),
                    )
                    .children((dirty || retry_workspace).then(|| {
                        if retry_workspace {
                            button("retry-workspace", cx)
                                .label("Retry local storage")
                                .min_h(px(32.))
                                .disabled(self.is_busy())
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.refresh(window, cx)),
                                )
                        } else {
                            button("save-settings", cx)
                                .label("Save changes")
                                .min_h(px(32.))
                                .primary()
                                .disabled(self.is_busy())
                                .on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.save_settings(window, cx)
                                    }),
                                )
                        }
                    })),
            )
    }
}

fn toggled(selected: bool) -> Toggled {
    if selected {
        Toggled::True
    } else {
        Toggled::False
    }
}

pub(crate) fn setting_group(title: &'static str, cx: &Context<Desktop>) -> Div {
    let tokens = Tokens::read(cx);
    div()
        .flex()
        .flex_col()
        .p(px(INSET))
        .gap_1()
        .rounded(px(RADIUS))
        .bg(tokens.pill)
        .child(div().text_sm().font_semibold().child(title))
}

pub(crate) fn setting_row(label: &'static str, control: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .min_h(px(36.))
        .child(div().flex_1().min_w_0().text_sm().child(label))
        .child(control)
}

pub(crate) fn setting_field(label: &'static str, control: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .min_h(px(36.))
        .child(div().w(px(106.)).flex_shrink_0().text_sm().child(label))
        .child(div().flex_1().min_w_0().child(control))
}

pub(crate) fn setting_divider(_: &Context<Desktop>) -> Div {
    div().h(px(4.))
}

pub(crate) fn setting_switch(
    id: &'static str,
    label: &'static str,
    value: bool,
    disabled: bool,
    apply: fn(&mut Desktop, bool),
    cx: &Context<Desktop>,
) -> Div {
    setting_row(
        label,
        switch_control(
            id,
            label,
            value,
            disabled,
            cx.listener(move |view, value, _, cx| {
                apply(view, *value);
                cx.notify();
            }),
            cx,
        ),
    )
}

fn normalize_settings_path(path: &str) -> PathBuf {
    let path = path.trim();
    match path.as_bytes() {
        [drive, b':', ..] if drive.is_ascii_alphabetic() => {
            let mut path = path.replace('/', "\\");
            path[..1].make_ascii_uppercase();
            path.into()
        }
        _ => path.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::normalize_settings_path;
    use std::path::PathBuf;

    #[test]
    fn normalizes_drive_letter_and_separators_in_local_paths() {
        assert_eq!(
            normalize_settings_path(" c:/Program Files (x86)/Steam "),
            PathBuf::from(r"C:\Program Files (x86)\Steam")
        );
        assert_eq!(
            normalize_settings_path(r"C:\ProgramData\Epic/EpicGamesLauncher/Data/Manifests"),
            PathBuf::from(r"C:\ProgramData\Epic\EpicGamesLauncher\Data\Manifests")
        );
    }

    #[test]
    fn preserves_path_components_for_destination_validation() {
        assert_eq!(
            normalize_settings_path(" c:/Steam/../Other "),
            PathBuf::from(r"C:\Steam\..\Other")
        );
        assert_eq!(
            normalize_settings_path(r"\\host\share/Steam"),
            PathBuf::from(r"\\host\share/Steam")
        );
    }
}
