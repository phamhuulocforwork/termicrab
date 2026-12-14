//! Format parsed JSON for the preview tab, with token highlights and fold
//! ranges.

use std::ops::Range;

use serde_json::Value;

use crate::settings::{JsonIndent, JsonPreviewSettings};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonToken {
    Key,
    String,
    Number,
    Bool,
    Null,
}

#[derive(Debug, Clone)]
pub struct FormattedJson {
    pub text: String,
    /// Per-line highlight ranges. Offsets are bytes into that line, not `text`.
    pub tokens: Vec<Vec<(Range<usize>, JsonToken)>>,
    /// Foldable object/array ranges, by line index into `text`.
    pub folds: Vec<FoldRange>,
}

/// A collapsible JSON value. When folded, lines `start_line + 1..=end_line`
/// are hidden and the opening line stays visible.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoldRange {
    pub start_line: usize,
    pub end_line: usize,
    pub pointer: String,
}

/// Percent-decode display strings when safe. Keeps structural `%` sequences
/// encoded so URL query shapes are not destroyed.
pub fn url_decode_display(input: &str) -> Option<String> {
    if !input.as_bytes().contains(&b'%') {
        return None;
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    let mut changed = false;

    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = format!(
                "%{}{}",
                bytes[i + 1] as char,
                bytes[i + 2] as char
            );
            if is_preserved_percent(&hex) {
                out.push(b'%');
                out.push(bytes[i + 1]);
                out.push(bytes[i + 2]);
                i += 3;
                continue;
            }
            if let Some(byte) = decode_hex_byte(bytes[i + 1], bytes[i + 2]) {
                out.push(byte);
                i += 3;
                changed = true;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }

    if !changed {
        return None;
    }
    String::from_utf8(out).ok()
}

fn is_preserved_percent(seq: &str) -> bool {
    matches!(
        seq.to_ascii_uppercase().as_str(),
        "%25" | "%26" | "%2B" | "%2F" | "%3D" | "%3F" | "%23"
    )
}

fn decode_hex_byte(a: u8, b: u8) -> Option<u8> {
    let hi = from_hex(a)?;
    let lo = from_hex(b)?;
    Some(hi << 4 | lo)
}

fn from_hex(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

pub fn format_json(value: &Value, prefs: &JsonPreviewSettings) -> FormattedJson {
    let indent_unit = indent_str(prefs.indent);
    let mut writer = FormatWriter::new(indent_unit);
    writer.write_value(value, 0, prefs.sort_keys, prefs.url_decode, "");
    writer.finish()
}

struct FormatWriter<'a> {
    indent_unit: &'a str,
    text: String,
    tokens: Vec<Vec<(Range<usize>, JsonToken)>>,
    folds: Vec<FoldRange>,
    line_start: usize,
}

impl<'a> FormatWriter<'a> {
    fn new(indent_unit: &'a str) -> Self {
        Self {
            indent_unit,
            text: String::new(),
            tokens: vec![Vec::new()],
            folds: Vec::new(),
            line_start: 0,
        }
    }

    fn finish(self) -> FormattedJson {
        FormattedJson {
            text: self.text,
            tokens: self.tokens,
            folds: self.folds,
        }
    }

    fn current_line(&self) -> usize {
        self.tokens.len() - 1
    }

    fn current_line_tokens(&mut self) -> &mut Vec<(Range<usize>, JsonToken)> {
        self.tokens.last_mut().expect("line tokens")
    }

    fn push_str(&mut self, s: &str) {
        self.text.push_str(s);
    }

    fn push_newline_indent(&mut self, depth: usize) {
        self.text.push('\n');
        self.tokens.push(Vec::new());
        self.line_start = self.text.len();
        for _ in 0..depth {
            self.push_str(self.indent_unit);
        }
    }

    fn token(&mut self, start: usize, kind: JsonToken) {
        let end = self.text.len();
        if start < end {
            // Highlights are applied to one line, so ranges are relative to
            // that line, not the whole document.
            let start = start - self.line_start;
            let end = end - self.line_start;
            self.current_line_tokens().push((start..end, kind));
        }
    }

    fn write_value(
        &mut self,
        value: &Value,
        depth: usize,
        sort_keys: bool,
        url_decode: bool,
        pointer: &str,
    ) {
        match value {
            Value::Null => {
                let start = self.text.len();
                self.push_str("null");
                self.token(start, JsonToken::Null);
            }
            Value::Bool(b) => {
                let start = self.text.len();
                self.push_str(if *b { "true" } else { "false" });
                self.token(start, JsonToken::Bool);
            }
            Value::Number(n) => {
                let start = self.text.len();
                self.push_str(&n.to_string());
                self.token(start, JsonToken::Number);
            }
            Value::String(s) => {
                self.write_string_value(s, url_decode);
            }
            Value::Array(items) => {
                if items.is_empty() {
                    self.push_str("[]");
                    return;
                }
                let start_line = self.current_line();
                self.push_str("[");
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        self.push_str(",");
                    }
                    self.push_newline_indent(depth + 1);
                    let child_ptr = format!("{pointer}/{i}");
                    self.write_value(item, depth + 1, sort_keys, url_decode, &child_ptr);
                }
                self.push_newline_indent(depth);
                self.push_str("]");
                self.folds.push(FoldRange {
                    start_line,
                    end_line: self.current_line(),
                    pointer: pointer.to_string(),
                });
            }
            Value::Object(map) => {
                if map.is_empty() {
                    self.push_str("{}");
                    return;
                }
                let mut keys: Vec<&String> = map.keys().collect();
                if sort_keys {
                    keys.sort();
                }
                let start_line = self.current_line();
                self.push_str("{");
                for (i, key) in keys.iter().enumerate() {
                    if i > 0 {
                        self.push_str(",");
                    }
                    self.push_newline_indent(depth + 1);
                    self.write_key(key);
                    self.push_str(": ");
                    let val = &map[*key];
                    let child_ptr = format!("{pointer}/{}", escape_json_pointer(key));
                    self.write_value(val, depth + 1, sort_keys, url_decode, &child_ptr);
                }
                self.push_newline_indent(depth);
                self.push_str("}");
                self.folds.push(FoldRange {
                    start_line,
                    end_line: self.current_line(),
                    pointer: pointer.to_string(),
                });
            }
        }
    }

    fn write_key(&mut self, key: &str) {
        let start = self.text.len();
        let escaped = serde_json::to_string(key).unwrap_or_else(|_| format!("\"{key}\""));
        self.push_str(&escaped);
        self.token(start, JsonToken::Key);
    }

    fn write_string_value(&mut self, s: &str, url_decode: bool) {
        let display = if url_decode {
            url_decode_display(s).unwrap_or_else(|| s.to_string())
        } else {
            s.to_string()
        };
        let start = self.text.len();
        let escaped = serde_json::to_string(&display).unwrap_or_else(|_| format!("\"{display}\""));
        self.push_str(&escaped);
        self.token(start, JsonToken::String);
    }
}

fn indent_str(indent: JsonIndent) -> &'static str {
    match indent {
        JsonIndent::Two => "  ",
        JsonIndent::Four => "    ",
        JsonIndent::Tab => "\t",
    }
}

fn escape_json_pointer(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn url_decode_spaces_not_plus() {
        assert_eq!(url_decode_display("a%20b").as_deref(), Some("a b"));
        assert_eq!(url_decode_display("a+b"), None);
    }

    #[test]
    fn url_decode_preserves_structural_sequences() {
        assert_eq!(url_decode_display("a%3D1%26b"), None);
        assert_eq!(url_decode_display("%2520"), None);
        assert_eq!(url_decode_display("q%3D1"), None);
    }

    #[test]
    fn url_decode_invalid_utf8_none() {
        assert!(url_decode_display("%FF%FE").is_none());
    }

    #[test]
    fn format_indent_and_tokens_well_formed() {
        let v = json!({"b": 2, "a": "x"});
        let prefs = JsonPreviewSettings {
            sort_keys: true,
            ..Default::default()
        };
        let out = format_json(&v, &prefs);
        assert!(out.text.contains("\n"));
        let parsed: Value = serde_json::from_str(&out.text).unwrap();
        assert_eq!(parsed, v);
        let lines: Vec<&str> = out.text.lines().collect();
        assert_eq!(lines.len(), out.tokens.len());
        assert_eq!(lines[1], "  \"a\": \"x\",");
        assert_eq!(&lines[1][out.tokens[1][0].0.clone()], "\"a\"");
        assert_eq!(out.tokens[1][0].1, JsonToken::Key);
        assert_eq!(&lines[1][out.tokens[1][1].0.clone()], "\"x\"");
        assert_eq!(out.tokens[1][1].1, JsonToken::String);
        assert_eq!(lines[2], "  \"b\": 2");
        assert_eq!(&lines[2][out.tokens[2][0].0.clone()], "\"b\"");
        assert_eq!(&lines[2][out.tokens[2][1].0.clone()], "2");
        assert_eq!(out.tokens[2][1].1, JsonToken::Number);
    }

    #[test]
    fn fold_ranges_track_nested_values() {
        let v = json!({"a": {"b": 1}, "c": [2, 3]});
        let out = format_json(&v, &JsonPreviewSettings::default());
        let fold = |pointer: &str| {
            out.folds
                .iter()
                .find(|f| f.pointer == pointer)
                .unwrap_or_else(|| panic!("no fold for {pointer:?}"))
        };
        assert_eq!((fold("/a").start_line, fold("/a").end_line), (1, 3));
        assert_eq!((fold("/c").start_line, fold("/c").end_line), (4, 7));
        assert_eq!((fold("").start_line, fold("").end_line), (0, 8));
        assert_eq!(out.folds.len(), 3);
    }

    #[test]
    fn empty_containers_are_not_foldable() {
        let v = json!({"e": {}, "a": []});
        let out = format_json(&v, &JsonPreviewSettings::default());
        assert!(out.folds.iter().all(|f| f.pointer != "/e"));
        assert!(out.folds.iter().all(|f| f.pointer != "/a"));
        assert_eq!(out.folds.len(), 1);
    }
}