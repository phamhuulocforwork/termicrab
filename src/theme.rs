//! Built-in colour themes: one gpui-kit `ThemeConfig` per [`ThemeId`], plus
//! the matching terminal palette.

use gpui_kit::component::{Theme, ThemeConfig, ThemeRegistry};
use gpui_kit::gpui::{Anchor, App};
use serde_json::{json, Value};

use crate::settings::{Settings, ThemeId};
use crate::terminal::palette::{self, TerminalTheme};

/// Everything a theme defines; the rest of the UI palette is derived.
struct Spec {
    dark: bool,
    background: u32,
    foreground: u32,
    cursor: u32,
    /// Sidebar, popover, title bar, table header.
    surface: u32,
    /// Hover / selected rows, muted and secondary fills.
    surface_alt: u32,
    /// Hairline just off `surface`: dark themes add `#050708`, light themes subtract it.
    border: u32,
    muted_foreground: u32,
    accent: u32,
    ansi: [u32; 16],
}

fn spec(id: ThemeId) -> Spec {
    match id {
        ThemeId::DefaultLight => Spec {
            dark: false,
            background: 0xffffff,
            foreground: 0x24292f,
            cursor: 0xfa9457,
            surface: 0xf6f8fa,
            surface_alt: 0xeaeef2,
            border: 0xf1f1f2,
            muted_foreground: 0x656d76,
            accent: 0xfa9457,
            ansi: [
                0x24292f, 0xcf222e, 0x116329, 0x4d2d00, 0x0969da, 0x8250df, 0x1b7c83, 0x6e7781,
                0x656d76, 0xa40e26, 0x1a7f37, 0x633c01, 0x218bff, 0xa475f9, 0x3192aa, 0x8c959f,
            ],
        },
        ThemeId::DefaultDark => Spec {
            dark: true,
            background: 0x0d1117,
            foreground: 0xe6edf3,
            cursor: 0xfa9457,
            surface: 0x161b22,
            surface_alt: 0x21262d,
            border: 0x1b222a,
            muted_foreground: 0x8b949e,
            accent: 0xfa9457,
            ansi: [
                0x484f58, 0xff7b72, 0x3fb950, 0xd29922, 0x58a6ff, 0xbc8cff, 0x39c5cf, 0xb1bac4,
                0x6e7681, 0xffa198, 0x56d364, 0xe3b341, 0x79c0ff, 0xd2a8ff, 0x56d4dd, 0xf0f6fc,
            ],
        },
        ThemeId::Nord => Spec {
            dark: true,
            background: 0x2e3440,
            foreground: 0xd8dee9,
            cursor: 0xd8dee9,
            surface: 0x3b4252,
            surface_alt: 0x434c5e,
            border: 0x40495a,
            muted_foreground: 0x8f9bb3,
            accent: 0x88c0d0,
            ansi: [
                0x3b4252, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x88c0d0, 0xe5e9f0,
                0x4c566a, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x8fbcbb, 0xeceff4,
            ],
        },
        ThemeId::Dracula => Spec {
            dark: true,
            background: 0x282a36,
            foreground: 0xf8f8f2,
            cursor: 0xf8f8f2,
            surface: 0x21222c,
            surface_alt: 0x44475a,
            border: 0x262934,
            muted_foreground: 0x6272a4,
            accent: 0xbd93f9,
            ansi: [
                0x21222c, 0xff5555, 0x50fa7b, 0xf1fa8c, 0xbd93f9, 0xff79c6, 0x8be9fd, 0xf8f8f2,
                0x6272a4, 0xff6e6e, 0x69ff94, 0xffffa5, 0xd6acff, 0xff92df, 0xa4ffff, 0xffffff,
            ],
        },
        ThemeId::GruvboxDark => Spec {
            dark: true,
            background: 0x282828,
            foreground: 0xebdbb2,
            cursor: 0xebdbb2,
            surface: 0x3c3836,
            surface_alt: 0x504945,
            border: 0x413f3e,
            muted_foreground: 0x928374,
            accent: 0xd79921,
            ansi: [
                0x282828, 0xcc241d, 0x98971a, 0xd79921, 0x458588, 0xb16286, 0x689d6a, 0xa89984,
                0x928374, 0xfb4934, 0xb8bb26, 0xfabd2f, 0x83a598, 0xd3869b, 0x8ec07c, 0xebdbb2,
            ],
        },
        ThemeId::SolarizedDark => Spec {
            dark: true,
            background: 0x002b36,
            foreground: 0x839496,
            cursor: 0x93a1a1,
            surface: 0x073642,
            surface_alt: 0x0e4452,
            border: 0x0c3d4a,
            muted_foreground: 0x657b83,
            accent: 0x268bd2,
            ansi: [
                0x073642, 0xdc322f, 0x859900, 0xb58900, 0x268bd2, 0xd33682, 0x2aa198, 0xeee8d5,
                0x586e75, 0xcb4b16, 0x859900, 0xb58900, 0x268bd2, 0x6c71c4, 0x2aa198, 0xfdf6e3,
            ],
        },
        ThemeId::CatppuccinMocha => Spec {
            dark: true,
            background: 0x1e1e2e,
            foreground: 0xcdd6f4,
            cursor: 0xf5e0dc,
            surface: 0x181825,
            surface_alt: 0x313244,
            border: 0x1d1f2d,
            muted_foreground: 0xa6adc8,
            accent: 0xcba6f7,
            ansi: [
                0x45475a, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xbac2de,
                0x585b70, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xa6adc8,
            ],
        },
        ThemeId::CatppuccinFrappe => Spec {
            dark: true,
            background: 0x303446,
            foreground: 0xc6d0f5,
            cursor: 0xf2d5cf,
            surface: 0x292c3c,
            surface_alt: 0x414559,
            border: 0x2e3344,
            muted_foreground: 0xa5adce,
            accent: 0xca9ee6,
            ansi: [
                0x51576d, 0xe78284, 0xa6d189, 0xe5c890, 0x8caaee, 0xf4b8e4, 0x81c8be, 0xb5bfe2,
                0x626880, 0xe78284, 0xa6d189, 0xe5c890, 0x8caaee, 0xf4b8e4, 0x81c8be, 0xa5adce,
            ],
        },
        ThemeId::CatppuccinMacchiato => Spec {
            dark: true,
            background: 0x24273a,
            foreground: 0xcad3f5,
            cursor: 0xf4dbd6,
            surface: 0x1e2030,
            surface_alt: 0x363a4f,
            border: 0x232738,
            muted_foreground: 0xa5adcb,
            accent: 0xc6a0f6,
            ansi: [
                0x494d64, 0xed8796, 0xa6da95, 0xeed49f, 0x8aadf4, 0xf5bde6, 0x8bd5ca, 0xb8c0e0,
                0x5b6078, 0xed8796, 0xa6da95, 0xeed49f, 0x8aadf4, 0xf5bde6, 0x8bd5ca, 0xa5adcb,
            ],
        },
        ThemeId::CatppuccinLatte => Spec {
            dark: false,
            background: 0xeff1f5,
            foreground: 0x4c4f69,
            cursor: 0xdc8a78,
            surface: 0xe6e9ef,
            surface_alt: 0xccd0da,
            border: 0xe1e2e7,
            muted_foreground: 0x6c6f85,
            accent: 0x8839ef,
            ansi: [
                0x5c5f77, 0xd20f39, 0x40a02b, 0xdf8e1d, 0x1e66f5, 0xea76cb, 0x179299, 0xacb0be,
                0x6c6f85, 0xd20f39, 0x40a02b, 0xdf8e1d, 0x1e66f5, 0xea76cb, 0x179299, 0xbcc0cc,
            ],
        },
        ThemeId::TokyoNight => Spec {
            dark: true,
            background: 0x1a1b26,
            foreground: 0xc0caf5,
            cursor: 0xc0caf5,
            surface: 0x16161e,
            surface_alt: 0x292e42,
            border: 0x1b1d26,
            muted_foreground: 0x565f89,
            accent: 0x7aa2f7,
            ansi: [
                0x15161e, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xa9b1d6,
                0x414868, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xc0caf5,
            ],
        },
        ThemeId::OneDark => Spec {
            dark: true,
            background: 0x282c34,
            foreground: 0xabb2bf,
            cursor: 0x528bff,
            surface: 0x21252b,
            surface_alt: 0x2c313a,
            border: 0x262c33,
            muted_foreground: 0x7f848e,
            accent: 0x61afef,
            ansi: [
                0x3f4451, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xabb2bf,
                0x4f5666, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xffffff,
            ],
        },
    }
}

fn hex(color: u32) -> String {
    format!("#{color:06x}")
}

/// gpui-kit theme JSON (one entry of a `ThemeSet`). `ThemeConfig` is
/// `#[non_exhaustive]`, so it is built through its serde schema.
fn config_json(id: ThemeId) -> Value {
    let s = spec(id);
    let [_, red, green, yellow, blue, ..] = s.ansi;
    let colors: Vec<(&str, u32)> = vec![
        ("background", s.background),
        ("foreground", s.foreground),
        ("border", s.border),
        ("input.border", s.border),
        ("caret", s.cursor),
        ("ring", s.accent),
        ("link", s.accent),
        ("link.hover", s.accent),
        ("link.active", s.accent),
        ("selection.background", s.accent),
        ("accent.background", s.surface_alt),
        ("accent.foreground", s.foreground),
        ("muted.background", s.surface_alt),
        ("muted.foreground", s.muted_foreground),
        ("primary.background", s.accent),
        ("primary.foreground", s.background),
        ("secondary.background", s.surface_alt),
        ("secondary.foreground", s.foreground),
        ("popover.background", s.surface),
        ("popover.foreground", s.foreground),
        ("sidebar.background", s.surface),
        ("sidebar.foreground", s.foreground),
        ("sidebar.border", s.border),
        ("sidebar.accent.background", s.surface_alt),
        ("sidebar.accent.foreground", s.foreground),
        ("sidebar.primary.background", s.accent),
        ("sidebar.primary.foreground", s.background),
        ("title_bar.background", s.surface),
        ("title_bar.border", s.border),
        ("list.background", s.background),
        ("list.hover.background", s.surface_alt),
        ("list.active.background", s.surface_alt),
        ("list.active.border", s.accent),
        ("list.head.background", s.surface),
        ("table.background", s.background),
        ("table.head.background", s.surface),
        ("table.head.foreground", s.muted_foreground),
        ("table.hover.background", s.surface_alt),
        ("table.active.background", s.surface_alt),
        ("table.row.border", s.border),
        ("tab.background", s.surface),
        ("tab.foreground", s.muted_foreground),
        ("tab.active.background", s.background),
        ("tab.active.foreground", s.foreground),
        ("tab_bar.background", s.surface),
        ("scrollbar.thumb.background", s.border),
        ("scrollbar.thumb.hover.background", s.muted_foreground),
        ("drop_target.background", s.surface_alt),
        ("danger.background", red),
        ("danger.foreground", s.background),
        ("success.background", green),
        ("success.foreground", s.background),
        ("warning.background", yellow),
        ("warning.foreground", s.background),
        ("info.background", blue),
        ("info.foreground", s.background),
    ];
    let colors: serde_json::Map<String, Value> = colors
        .into_iter()
        .map(|(key, color)| (key.to_string(), Value::String(hex(color))))
        .collect();
    json!({
        "name": id.label(),
        "mode": if s.dark { "dark" } else { "light" },
        "colors": colors,
    })
}

/// Register every built-in theme in gpui-kit's registry (idempotent).
fn register_themes(cx: &mut App) {
    let registry = ThemeRegistry::global_mut(cx);
    if registry.themes().contains_key(ThemeId::Nord.label()) {
        return;
    }
    let set = json!({
        "name": "Termicrab",
        "themes": ThemeId::ALL.map(config_json),
    });
    if let Err(error) = registry.load_themes_from_str(&set.to_string()) {
        log::error!("could not register built-in themes: {error}");
    }
}

/// Terminal palette that belongs to `id`.
pub fn terminal_theme(id: ThemeId) -> TerminalTheme {
    let s = spec(id);
    TerminalTheme {
        foreground: s.foreground,
        background: s.background,
        cursor: s.cursor,
        ansi: s.ansi,
    }
}

/// Switch the whole app (UI chrome and terminal palette) to `id`.
pub fn apply_theme(id: ThemeId, cx: &mut App) {
    register_themes(cx);
    palette::set_terminal_theme(terminal_theme(id));

    let config = ThemeRegistry::global(cx).themes().get(id.label()).cloned();
    let Some(config) = config else {
        log::error!("theme {:?} is not registered", id.label());
        return;
    };
    Theme::update(cx, |theme| {
        theme.apply_config(&config);
        theme.notification.placement = Anchor::BottomRight;
    });
}

/// Apply the theme stored in `settings.json` (Default Light when unset).
pub fn apply_saved_theme(cx: &mut App) {
    apply_theme(Settings::load().theme, cx);
}

/// The registered config for `id`, once [`apply_theme`] has run.
pub fn theme_config(id: ThemeId, cx: &App) -> Option<std::rc::Rc<ThemeConfig>> {
    ThemeRegistry::global(cx).themes().get(id.label()).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::component::ActiveTheme as _;

    #[tokio::test]
    async fn every_theme_applies_its_palette() {
        let cx = gpui_kit::gpui::TestAppContext::single();
        cx.update(|cx| {
            gpui_kit::init(cx);
            for id in ThemeId::ALL {
                apply_theme(id, cx);
                let s = spec(id);
                assert_eq!(cx.theme().is_dark(), s.dark, "{id:?}");
                assert_eq!(
                    cx.theme().background,
                    gpui_kit::gpui::Hsla::from(gpui_kit::gpui::rgb(s.background)),
                    "{id:?}"
                );
                assert_eq!(palette::terminal_theme(), terminal_theme(id), "{id:?}");
                assert_eq!(
                    cx.theme().notification.placement,
                    Anchor::BottomRight,
                    "{id:?}"
                );
            }
        });
    }
}
