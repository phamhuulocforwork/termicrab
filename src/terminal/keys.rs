use alacritty_terminal::term::TermMode;
use gpui_kit::gpui::Keystroke;

/// Bytes the shell expects for Tab / Shift+Tab (backtab). Shared with the
/// key-binding handler, because the Root view binds Tab before `on_key_down`
/// ever runs.
pub fn tab_bytes(shift: bool) -> &'static [u8] {
    if shift { b"\x1b[Z" } else { b"\t" }
}

/// Encode a keystroke into the byte sequence a terminal expects.
/// Plain printable text returns `None`: GPUI's input handler owns that path.
pub fn encode_key(stroke: &Keystroke, mode: TermMode) -> Option<Vec<u8>> {
    let key = stroke.key.as_str();
    let app_cursor = mode.contains(TermMode::APP_CURSOR);

    let mut bytes = match key {
        "left" => {
            if app_cursor { b"\x1bOD".to_vec() } else { b"\x1b[D".to_vec() }
        }
        "right" => {
            if app_cursor { b"\x1bOC".to_vec() } else { b"\x1b[C".to_vec() }
        }
        "up" => {
            if app_cursor { b"\x1bOA".to_vec() } else { b"\x1b[A".to_vec() }
        }
        "down" => {
            if app_cursor { b"\x1bOB".to_vec() } else { b"\x1b[B".to_vec() }
        }
        "home" => {
            if app_cursor { b"\x1bOH".to_vec() } else { b"\x1b[H".to_vec() }
        }
        "end" => {
            if app_cursor { b"\x1bOF".to_vec() } else { b"\x1b[F".to_vec() }
        }
        "pageup" => b"\x1b[5~".to_vec(),
        "pagedown" => b"\x1b[6~".to_vec(),
        "insert" => b"\x1b[2~".to_vec(),
        "delete" => b"\x1b[3~".to_vec(),
        "enter" => b"\r".to_vec(),
        "escape" => b"\x1b".to_vec(),
        "backspace" => b"\x7f".to_vec(),
        "tab" if stroke.modifiers.shift => tab_bytes(true).to_vec(),
        "tab" => tab_bytes(false).to_vec(),
        "f1" => b"\x1bOP".to_vec(),
        "f2" => b"\x1bOQ".to_vec(),
        "f3" => b"\x1bOR".to_vec(),
        "f4" => b"\x1bOS".to_vec(),
        "f5" => b"\x1b[15~".to_vec(),
        "f6" => b"\x1b[17~".to_vec(),
        "f7" => b"\x1b[18~".to_vec(),
        "f8" => b"\x1b[19~".to_vec(),
        "f9" => b"\x1b[20~".to_vec(),
        "f10" => b"\x1b[21~".to_vec(),
        "f11" => b"\x1b[23~".to_vec(),
        "f12" => b"\x1b[24~".to_vec(),
        _ => {
            if stroke.modifiers.control && key.chars().count() == 1 {
                let c = key.chars().next().unwrap().to_ascii_lowercase();
                if c.is_ascii_alphabetic() {
                    vec![c as u8 & 0x1f]
                } else {
                    return None;
                }
            } else {
                return None;
            }
        }
    };

    if stroke.modifiers.alt {
        let mut escaped = vec![0x1b];
        escaped.append(&mut bytes);
        return Some(escaped);
    }
    Some(bytes)
}

/// Encode a mouse press/release when the terminal has enabled mouse reporting.
/// Coordinates are zero-based cell positions; protocols use one-based coords.
pub fn encode_mouse_press(
    col: usize,
    row: usize,
    button: u8,
    press: bool,
    mode: TermMode,
) -> Option<Vec<u8>> {
    if !mode.intersects(TermMode::MOUSE_MODE | TermMode::SGR_MOUSE) {
        return None;
    }
    if mode.contains(TermMode::SGR_MOUSE) {
        let kind = if press { 'M' } else { 'm' };
        return Some(format!("\x1b[<{button};{};{}{kind}", col + 1, row + 1).into_bytes());
    }
    let b = 32 + button + if press { 0 } else { 3 };
    // X10 cannot encode coordinates > 223.
    if col >= 223 || row >= 223 {
        return None;
    }
    Some(vec![0x1b, b'[', b'M', b, (col + 1) as u8 + 32, (row + 1) as u8 + 32])
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::term::TermMode;
    use gpui_kit::gpui::{Keystroke, Modifiers};

    use super::*;

    fn stroke(key: &str) -> Keystroke {
        Keystroke {
            key: key.to_string(),
            key_char: Some(key.to_string()),
            modifiers: Modifiers::default(),
        }
    }

    #[test]
    fn arrows_use_application_cursor_in_alt_screen() {
        assert_eq!(
            encode_key(&stroke("left"), TermMode::APP_CURSOR),
            Some(b"\x1bOD".to_vec())
        );
        assert_eq!(
            encode_key(&stroke("left"), TermMode::NONE),
            Some(b"\x1b[D".to_vec())
        );
    }

    #[test]
    fn ctrl_c_is_0x03() {
        let s = Keystroke {
            key: "c".to_string(),
            key_char: Some("c".to_string()),
            modifiers: Modifiers {
                control: true,
                ..Default::default()
            },
        };
        assert_eq!(encode_key(&s, TermMode::NONE), Some(vec![3]));
    }

    #[test]
    fn alt_arrow_is_escaped() {
        let s = Keystroke {
            key: "left".to_string(),
            key_char: None,
            modifiers: Modifiers {
                alt: true,
                ..Default::default()
            },
        };
        assert_eq!(
            encode_key(&s, TermMode::NONE),
            Some(b"\x1b\x1b[D".to_vec())
        );
    }

    #[test]
    fn function_keys_map_to_escape() {
        assert_eq!(
            encode_key(&stroke("f1"), TermMode::NONE),
            Some(b"\x1bOP".to_vec())
        );
        assert_eq!(
            encode_key(&stroke("f5"), TermMode::NONE),
            Some(b"\x1b[15~".to_vec())
        );
    }

    #[test]
    fn tab_and_backtab_have_their_own_bytes() {
        assert_eq!(tab_bytes(false), b"\t");
        assert_eq!(tab_bytes(true), b"\x1b[Z");
        assert_eq!(
            encode_key(&stroke("tab"), TermMode::NONE),
            Some(b"\t".to_vec())
        );
        let backtab = Keystroke {
            key: "tab".to_string(),
            key_char: None,
            modifiers: Modifiers {
                shift: true,
                ..Default::default()
            },
        };
        assert_eq!(
            encode_key(&backtab, TermMode::NONE),
            Some(b"\x1b[Z".to_vec())
        );
    }

    #[test]
    fn regular_text_is_not_encoded_here() {
        assert_eq!(encode_key(&stroke("a"), TermMode::NONE), None);
    }

    #[test]
    fn mouse_press_uses_sgr_when_enabled() {
        assert_eq!(
            encode_mouse_press(3, 4, 0, true, TermMode::SGR_MOUSE),
            Some(b"\x1b[<0;4;5M".to_vec())
        );
        assert_eq!(
            encode_mouse_press(3, 4, 0, true, TermMode::MOUSE_REPORT_CLICK),
            Some(b"\x1b[M $%".to_vec())
        );
    }
}
