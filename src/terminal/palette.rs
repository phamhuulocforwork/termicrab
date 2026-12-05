use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color as VteColor, NamedColor, Rgb};
use gpui_kit::gpui::{rgb, Rgba};

/// Traditional ANSI-16 palette (xterm defaults).
pub fn ansi16() -> [Rgba; 16] {
    [
        rgb(0x2e3436), rgb(0xcc0000), rgb(0x4e9a06), rgb(0xc4a000),
        rgb(0x3465a4), rgb(0x75507b), rgb(0x06989a), rgb(0xd3d7cf),
        rgb(0x555753), rgb(0xef2929), rgb(0x8ae234), rgb(0xfce94f),
        rgb(0x729fcf), rgb(0xad7fa8), rgb(0x34e2e2), rgb(0xeeeeec),
    ]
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
    match color {
        NamedColor::Foreground => rgb(0xd3d7cf),
        NamedColor::Background => rgb(0x2e3436),
        NamedColor::Cursor => rgb(0xd3d7cf),
        NamedColor::DimForeground => rgb(0x888a85),
        NamedColor::BrightForeground => rgb(0xeeeeec),
        NamedColor::Black | NamedColor::BrightBlack | NamedColor::DimBlack => ansi16()[0],
        NamedColor::Red | NamedColor::BrightRed | NamedColor::DimRed => ansi16()[1],
        NamedColor::Green | NamedColor::BrightGreen | NamedColor::DimGreen => ansi16()[2],
        NamedColor::Yellow | NamedColor::BrightYellow | NamedColor::DimYellow => ansi16()[3],
        NamedColor::Blue | NamedColor::BrightBlue | NamedColor::DimBlue => ansi16()[4],
        NamedColor::Magenta | NamedColor::BrightMagenta | NamedColor::DimMagenta => ansi16()[5],
        NamedColor::Cyan | NamedColor::BrightCyan | NamedColor::DimCyan => ansi16()[6],
        NamedColor::White | NamedColor::BrightWhite | NamedColor::DimWhite => ansi16()[7],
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
