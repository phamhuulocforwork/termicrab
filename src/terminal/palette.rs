use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color as VteColor, NamedColor, Rgb};
use gpui_kit::gpui::{rgb, Rgba};
use std::sync::RwLock;

/// Terminal colours of the active app theme: default foreground/background,
/// cursor and the ANSI-16 table, as `0xRRGGBB`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalTheme {
    pub foreground: u32,
    pub background: u32,
    pub cursor: u32,
    pub ansi: [u32; 16],
}

/// Tango, used until a theme is applied.
const TANGO: TerminalTheme = TerminalTheme {
    foreground: 0xd3d7cf,
    background: 0x2e3436,
    cursor: 0xd3d7cf,
    ansi: [
        0x2e3436, 0xcc0000, 0x4e9a06, 0xc4a000, 0x3465a4, 0x75507b, 0x06989a, 0xd3d7cf,
        0x555753, 0xef2929, 0x8ae234, 0xfce94f, 0x729fcf, 0xad7fa8, 0x34e2e2, 0xeeeeec,
    ],
};

/// Updated by `crate::theme` whenever a theme is applied.
static CURRENT_TERMINAL_THEME: RwLock<TerminalTheme> = RwLock::new(TANGO);

pub fn set_terminal_theme(theme: TerminalTheme) {
    *CURRENT_TERMINAL_THEME
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = theme;
}

pub fn terminal_theme() -> TerminalTheme {
    *CURRENT_TERMINAL_THEME
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// ANSI-16 palette of the active theme.
pub fn ansi16() -> [Rgba; 16] {
    terminal_theme().ansi.map(rgb)
}

/// xterm 6x6x6 colour cube plus the grey ramp for indices 232..255.
pub fn indexed(index: u8) -> Rgba {
    let i = index as u32;
    if i < 16 {
        ansi16()[i as usize]
    } else if i < 232 {
        let cube = i - 16;
        let levels = [0u32, 95, 135, 175, 215, 255];
        let r = levels[(cube / 36) as usize];
        let g = levels[((cube / 6) % 6) as usize];
        let b = levels[(cube % 6) as usize];
        rgb((r << 16) | (g << 8) | b)
    } else {
        let v = 8 + (i - 232) * 10;
        rgb((v << 16) | (v << 8) | v)
    }
}

fn from_vte(rgb_value: Rgb) -> Rgba {
    rgb(((rgb_value.r as u32) << 16) | ((rgb_value.g as u32) << 8) | rgb_value.b as u32)
}

fn named_default(color: NamedColor) -> Rgba {
    let theme = terminal_theme();
    let ansi = ansi16();
    match color {
        NamedColor::Foreground | NamedColor::BrightForeground => rgb(theme.foreground),
        NamedColor::Background => rgb(theme.background),
        NamedColor::Cursor => rgb(theme.cursor),
        NamedColor::DimForeground => ansi[8],
        NamedColor::Black | NamedColor::DimBlack => ansi[0],
        NamedColor::Red | NamedColor::DimRed => ansi[1],
        NamedColor::Green | NamedColor::DimGreen => ansi[2],
        NamedColor::Yellow | NamedColor::DimYellow => ansi[3],
        NamedColor::Blue | NamedColor::DimBlue => ansi[4],
        NamedColor::Magenta | NamedColor::DimMagenta => ansi[5],
        NamedColor::Cyan | NamedColor::DimCyan => ansi[6],
        NamedColor::White | NamedColor::DimWhite => ansi[7],
        NamedColor::BrightBlack => ansi[8],
        NamedColor::BrightRed => ansi[9],
        NamedColor::BrightGreen => ansi[10],
        NamedColor::BrightYellow => ansi[11],
        NamedColor::BrightBlue => ansi[12],
        NamedColor::BrightMagenta => ansi[13],
        NamedColor::BrightCyan => ansi[14],
        NamedColor::BrightWhite => ansi[15],
    }
}

/// Resolve an emulator colour against the terminal's runtime colour table.
pub fn resolve(color: VteColor, colors: &Colors) -> Rgba {
    match color {
        VteColor::Named(named) => colors[named].map(from_vte).unwrap_or_else(|| named_default(named)),
        VteColor::Indexed(index) => colors[index as usize].map(from_vte).unwrap_or_else(|| indexed(index)),
        VteColor::Spec(value) => from_vte(value),
    }
}
