use gpui_kit::component::{ActiveTheme, Theme};
use gpui_kit::{App, Hsla, rgb};

// The interactive controls and status labels supply their own solid backing.
pub(crate) const CHROME_OPACITY: f32 = 0.;

/// Solid colors from the active Windows Contrast Theme.
#[derive(Clone, Copy)]
pub(crate) struct ContrastColors {
    pub background: u32,
    pub foreground: u32,
    pub disabled: u32,
    pub highlight: u32,
    pub highlight_text: u32,
}

pub(crate) struct Palette {
    pub background: Hsla,
    pub surface: Hsla,
    pub line: Hsla,
    pub text: Hsla,
    pub accent: Hsla,
    pub accent_text: Hsla,

    pub muted: Hsla,
    pub raised: Hsla,
    pub active: Hsla,
}

impl Palette {
    pub fn read(cx: &App) -> Self {
        let theme = cx.theme();
        Self {
            background: theme.background,
            surface: theme.popover,
            line: theme.border,
            text: theme.foreground,
            accent: theme.primary,
            accent_text: theme.primary_foreground,

            muted: theme.muted_foreground,
            raised: theme.secondary,
            active: theme.list_active,
        }
    }
}

#[derive(Clone, Copy)]
struct NeutralColors {
    background: u32,
    surface: u32,
    raised: u32,
    hover: u32,
    line: u32,
    text: u32,
    muted: u32,
    fallback_accent: u32,
    danger: u32,
}

const DARK: NeutralColors = NeutralColors {
    background: 0x202020,
    surface: 0x2b2b2b,
    raised: 0x343434,
    hover: 0x414141,
    line: 0x505050,
    text: 0xf5f5f5,
    muted: 0xcfcfcf,
    fallback_accent: 0x60cdff,
    danger: 0xff918a,
};

const LIGHT: NeutralColors = NeutralColors {
    background: 0xf3f3f3,
    surface: 0xffffff,
    raised: 0xf9f9f9,
    hover: 0xe9e9e9,
    line: 0xc9c9c9,
    text: 0x1c1c1c,
    muted: 0x555555,
    fallback_accent: 0x005fb8,
    danger: 0xb42318,
};

#[derive(Clone, Copy)]
struct Accent {
    fill: u32,
    text: u32,
    hover: u32,
    pressed: u32,
    selection: u32,
}

fn normal_accent(colors: NeutralColors, system: Option<u32>) -> Accent {
    let make = |fill| Accent {
        fill,
        text: contrasting_text(fill),
        hover: mix(fill, colors.surface, 9),
        pressed: mix(fill, colors.surface, 15),
        selection: mix(colors.background, fill, 16),
    };
    if let Some(system) = system {
        // Adjust the chosen color toward a readable shade in this mode. This
        // keeps the user's hue even when the exact RGB blends into a surface.
        let readable = (0..=100)
            .map(|step| make(mix(system, colors.text, step)))
            .find(|accent| {
                [accent.fill, accent.hover, accent.pressed]
                    .into_iter()
                    .all(|fill| contrast_ratio(fill, accent.text) >= 4.5)
                    && [
                        colors.background,
                        colors.surface,
                        colors.raised,
                        colors.hover,
                        accent.selection,
                    ]
                    .into_iter()
                    .all(|surface| contrast_ratio(accent.fill, surface) >= 3.0)
                    && contrast_ratio(colors.muted, accent.selection) >= 4.5
            });
        if let Some(accent) = readable {
            return accent;
        }
    }
    make(colors.fallback_accent)
}

fn normal_focus_ring(colors: NeutralColors, accent: Accent) -> u32 {
    let backing_colors = [
        colors.background,
        colors.surface,
        colors.raised,
        colors.hover,
        accent.selection,
    ];
    // GPUI's styled button paints its outer ring with 50% opacity.
    if backing_colors
        .into_iter()
        .all(|backing| contrast_ratio(mix(backing, accent.fill, 50), backing) >= 3.0)
    {
        accent.fill
    } else {
        contrasting_text(colors.background)
    }
}

pub(crate) fn contrasting_text(fill: u32) -> u32 {
    if luminance(fill) > 0.179 { 0 } else { 0xffffff }
}

pub(crate) fn mix(from: u32, to: u32, amount: u32) -> u32 {
    [16, 8, 0].into_iter().fold(0, |rgb, shift| {
        let a = (from >> shift) & 0xff;
        let b = (to >> shift) & 0xff;
        rgb | (((a * (100 - amount) + b * amount + 50) / 100) << shift)
    })
}

fn luminance(color: u32) -> f64 {
    let linear = |shift: u32| {
        let value = f64::from((color >> shift) & 0xff) / 255.;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(16) + 0.7152 * linear(8) + 0.0722 * linear(0)
}

fn contrast_ratio(a: u32, b: u32) -> f64 {
    let a = luminance(a);
    let b = luminance(b);
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

pub(crate) fn apply_palette(
    cx: &mut App,
    ui_font: &'static str,
    system_accent: Option<u32>,
    contrast: Option<ContrastColors>,
) {
    let normal = if cx.theme().mode.is_dark() {
        DARK
    } else {
        LIGHT
    };
    let neutral = contrast.map_or(normal, |system| NeutralColors {
        background: system.background,
        surface: system.background,
        raised: system.background,
        hover: system.background,
        line: system.foreground,
        text: system.foreground,
        // Secondary labels remain readable at full contrast. GrayText is
        // reserved for disabled controls whose other states already dim them.
        muted: system.foreground,
        danger: system.foreground,
        ..normal
    });
    let accent = contrast.map_or_else(
        || normal_accent(neutral, system_accent),
        |system| Accent {
            fill: system.highlight,
            text: system.highlight_text,
            hover: system.highlight,
            pressed: system.highlight,
            // The library keeps its custom row text colors. Checked controls
            // indicate selection when the surrounding row uses Window.
            selection: system.background,
        },
    );
    let color = |value| Hsla::from(rgb(value));
    let background = color(neutral.background);
    let surface = color(neutral.surface);
    let raised = color(neutral.raised);
    let hover = color(neutral.hover);
    let line = color(neutral.line);
    let text = color(neutral.text);
    let muted = color(neutral.muted);
    let fill = color(accent.fill);
    let on_accent = color(accent.text);
    let accent_hover = color(accent.hover);
    let accent_pressed = color(accent.pressed);
    let selection = color(accent.selection);
    let danger = color(neutral.danger);
    let on_danger = color(contrast.map_or_else(
        || contrasting_text(neutral.danger),
        |system| system.background,
    ));
    let danger_hover = contrast.map_or_else(
        || color(mix(neutral.danger, neutral.surface, 9)),
        |_| danger,
    );
    let danger_pressed = contrast.map_or_else(
        || color(mix(neutral.danger, neutral.surface, 15)),
        |_| danger,
    );
    Theme::update(cx, |theme| {
        theme.font_family = ui_font.into();
        #[cfg(target_arch = "wasm32")]
        {
            theme.mono_font_family = ui_font.into();
        }
        let colors = &mut theme.colors;
        colors.background = background;
        colors.popover = surface;
        colors.popover_foreground = text;
        colors.foreground = text;
        colors.border = line;
        colors.input = line;
        colors.caret = fill;
        colors.muted = raised;
        colors.muted_foreground = muted;
        colors.accent = contrast.map_or(selection, |_| hover);
        colors.accent_foreground = text;
        colors.ring = contrast.map_or_else(|| color(normal_focus_ring(neutral, accent)), |_| text);
        colors.primary = fill;
        colors.primary_foreground = on_accent;
        colors.primary_hover = accent_hover;
        colors.primary_active = accent_pressed;
        colors.secondary = raised;
        colors.secondary_foreground = text;
        colors.secondary_hover = hover;
        colors.secondary_active = contrast.map_or(selection, |_| hover);
        colors.button = raised;
        colors.button_hover = hover;
        colors.button_active = contrast.map_or(selection, |_| hover);
        colors.button_foreground = text;
        colors.button_primary = fill;
        colors.button_primary_foreground = on_accent;
        colors.button_primary_hover = accent_hover;
        colors.button_primary_active = accent_pressed;
        colors.button_secondary = raised;
        colors.button_secondary_hover = hover;
        colors.button_secondary_active = contrast.map_or(selection, |_| hover);
        colors.button_secondary_foreground = text;
        colors.danger = danger;
        colors.danger_foreground = on_danger;
        colors.danger_hover = danger_hover;
        colors.danger_active = danger_pressed;
        colors.button_danger = danger;
        colors.button_danger_foreground = on_danger;
        colors.button_danger_hover = danger_hover;
        colors.button_danger_active = danger_pressed;
        colors.list = background;
        colors.list_head = surface;
        colors.list_active = selection;
        colors.list_active_border = fill;
        colors.list_hover = hover;
        colors.list_highlight_foreground = text;
        colors.selection = contrast.map_or(selection, |_| fill);
        colors.sidebar = background;
        colors.sidebar_accent = fill;
        colors.sidebar_accent_foreground = on_accent;
        colors.sidebar_border = line;
        colors.sidebar_foreground = muted;
        colors.title_bar = surface;
        colors.title_bar_border = line;
        colors.status_bar = surface;
        colors.status_bar_border = line;
        colors.scrollbar_thumb = contrast.map_or(muted.opacity(0.55), |_| text);
        colors.scrollbar_thumb_hover = muted;
        colors.switch = color(contrast.map_or(0x747474, |system| {
            if contrast_ratio(accent.text, system.disabled) >= 3.0 {
                system.disabled
            } else {
                system.highlight
            }
        }));
        colors.switch_thumb = on_accent;
        colors.progress_bar = fill;
        colors.skeleton = contrast.map_or(color(mix(neutral.raised, accent.fill, 16)), |_| text);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn material_text_contrast_on_extreme_backdrops() {
        use crate::desktop::design::Surface::*;
        for (dark, palette) in [(true, DARK), (false, LIGHT)] {
            for (kind, base) in [
                (Panel, palette.surface),
                (Pill, palette.raised),
                (Dialog, palette.surface),
                (Popover, palette.surface),
            ] {
                assert_eq!(kind.opacity_percent(dark, false), 100);
                if matches!(kind, Dialog | Popover) {
                    assert_eq!(kind.opacity_percent(dark, true), 100);
                }
                for desktop in [0, 0xffffff] {
                    let fill = mix(desktop, base, kind.opacity_percent(dark, true));
                    for ink in [palette.text, palette.muted] {
                        assert!(contrast_ratio(fill, ink) >= 4.5, "{fill:06x} vs {ink:06x}");
                    }
                }
            }
        }
    }

    #[test]
    fn keep_usable_accents_and_adapt_low_contrast_shades() {
        assert_eq!(normal_accent(DARK, Some(0xffb86c)).fill, 0xffb86c);
        assert_eq!(normal_accent(LIGHT, Some(0x003b71)).fill, 0x003b71);
        for (palette, chosen) in [(DARK, 0x58163b), (LIGHT, 0xfabedb)] {
            let accent = normal_accent(palette, Some(chosen));
            assert_ne!(accent.fill, chosen);
            assert_ne!(accent.fill, palette.fallback_accent);
            assert!(contrast_ratio(accent.fill, palette.hover) >= 3.0);
            assert!(contrast_ratio(accent.fill, accent.text) >= 4.5);
        }
    }

    #[test]
    fn default_colors_keep_normal_text_and_interactive_states_legible() {
        for neutral in [LIGHT, DARK] {
            let accent = normal_accent(neutral, None);
            for fill in [accent.fill, accent.hover, accent.pressed] {
                assert!(contrast_ratio(fill, accent.text) >= 4.5);
            }
            for fill in [
                neutral.background,
                neutral.surface,
                neutral.raised,
                neutral.hover,
                accent.selection,
            ] {
                assert!(contrast_ratio(fill, neutral.text) >= 4.5);
                assert!(contrast_ratio(fill, neutral.muted) >= 4.5);
                assert!(contrast_ratio(fill, accent.fill) >= 3.0);
                assert!(
                    contrast_ratio(fill, mix(fill, normal_focus_ring(neutral, accent), 50)) >= 3.0
                );
            }
        }
    }
}
