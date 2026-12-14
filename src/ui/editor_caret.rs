//! Read-only caret and multi-line selection helpers for the log viewer.

use std::ops::Range;

use gpui_kit::gpui::Keystroke;

use crate::editor::Document;

/// A byte offset into a specific document line (UTF-8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextPoint {
    pub line: usize,
    pub offset: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaretSelection {
    pub anchor: TextPoint,
    pub head: TextPoint,
}

impl CaretSelection {
    pub fn collapsed_at(point: TextPoint) -> Self {
        Self {
            anchor: point,
            head: point,
        }
    }

    pub fn is_collapsed(&self) -> bool {
        self.anchor == self.head
    }
}

pub fn clamp_offset(document: &Document, point: TextPoint) -> TextPoint {
    let len = document.line_str(point.line).map(|s| s.len()).unwrap_or(0);
    TextPoint {
        line: point.line,
        offset: point.offset.min(len),
    }
}

pub fn line_len(document: &Document, line: usize) -> usize {
    document.line_str(line).map(|s| s.len()).unwrap_or(0)
}

fn cmp_points(a: TextPoint, b: TextPoint) -> std::cmp::Ordering {
    a.line
        .cmp(&b.line)
        .then(a.offset.cmp(&b.offset))
}

pub fn ordered_span(selection: CaretSelection) -> (TextPoint, TextPoint) {
    if cmp_points(selection.anchor, selection.head).is_le() {
        (selection.anchor, selection.head)
    } else {
        (selection.head, selection.anchor)
    }
}

/// Highlight range on `line_ix`, if the caret span touches it.
pub fn selection_range_on_line(
    document: &Document,
    selection: CaretSelection,
    line_ix: usize,
) -> Option<Range<usize>> {
    let (start, end) = ordered_span(selection);
    if line_ix < start.line || line_ix > end.line {
        return None;
    }
    let line_len = line_len(document, line_ix);
    let range_start = if line_ix == start.line {
        start.offset
    } else {
        0
    };
    let range_end = if line_ix == end.line {
        end.offset
    } else {
        line_len
    };
    if range_start >= range_end {
        return None;
    }
    Some(range_start..range_end)
}

/// Caret bar position on this line when the selection is collapsed on it.
pub fn caret_offset_on_line(selection: CaretSelection, line_ix: usize) -> Option<usize> {
    if !selection.is_collapsed() || selection.head.line != line_ix {
        return None;
    }
    Some(selection.head.offset)
}

fn is_word_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

pub fn previous_word_offset(line: &str, offset: usize) -> usize {
    let bytes = line.as_bytes();
    let offset = offset.min(bytes.len());
    let mut index = offset;
    while index > 0 && !is_word_char(bytes[index - 1]) {
        index -= 1;
    }
    while index > 0 && is_word_char(bytes[index - 1]) {
        index -= 1;
    }
    index
}

pub fn next_word_offset(line: &str, offset: usize) -> usize {
    let bytes = line.as_bytes();
    let mut index = offset.min(bytes.len());
    while index < bytes.len() && !is_word_char(bytes[index]) {
        index += 1;
    }
    while index < bytes.len() && is_word_char(bytes[index]) {
        index += 1;
    }
    index
}

/// Byte range of the word at `offset`; falls back to the character under the
/// cursor when it sits on punctuation or whitespace.
pub fn word_range_at(line: &str, offset: usize) -> Range<usize> {
    let offset = offset.min(line.len());
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut start = offset;
    while let Some((ix, c)) = line[..start].char_indices().next_back() {
        if !is_word(c) {
            break;
        }
        start = ix;
    }
    let mut end = offset;
    while let Some(c) = line[end..].chars().next() {
        if !is_word(c) {
            break;
        }
        end += c.len_utf8();
    }
    if start < end {
        return start..end;
    }
    if let Some(c) = line[offset..].chars().next() {
        return offset..offset + c.len_utf8();
    }
    match line[..offset].chars().next_back() {
        Some(c) => offset - c.len_utf8()..offset,
        None => offset..offset,
    }
}

pub fn move_left(document: &Document, head: TextPoint) -> TextPoint {
    if head.offset > 0 {
        return TextPoint {
            line: head.line,
            offset: head.offset - 1,
        };
    }
    if head.line == 0 {
        return head;
    }
    let line = head.line - 1;
    TextPoint {
        line,
        offset: line_len(document, line),
    }
}

pub fn move_right(document: &Document, head: TextPoint) -> TextPoint {
    let len = line_len(document, head.line);
    if head.offset < len {
        return TextPoint {
            line: head.line,
            offset: head.offset + 1,
        };
    }
    let last = document.line_count().saturating_sub(1);
    if head.line >= last {
        return head;
    }
    TextPoint {
        line: head.line + 1,
        offset: 0,
    }
}

pub fn move_up(document: &Document, head: TextPoint, column: usize) -> TextPoint {
    if head.line == 0 {
        return TextPoint {
            line: 0,
            offset: column.min(line_len(document, 0)),
        };
    }
    let line = head.line - 1;
    TextPoint {
        line,
        offset: column.min(line_len(document, line)),
    }
}

pub fn move_down(document: &Document, head: TextPoint, column: usize) -> TextPoint {
    let last = document.line_count().saturating_sub(1);
    if head.line >= last {
        return TextPoint {
            line: last,
            offset: column.min(line_len(document, last)),
        };
    }
    let line = head.line + 1;
    TextPoint {
        line,
        offset: column.min(line_len(document, line)),
    }
}

pub fn move_line_start(head: TextPoint) -> TextPoint {
    TextPoint {
        line: head.line,
        offset: 0,
    }
}

pub fn move_line_end(document: &Document, head: TextPoint) -> TextPoint {
    TextPoint {
        line: head.line,
        offset: line_len(document, head.line),
    }
}

pub fn move_document_start() -> TextPoint {
    TextPoint { line: 0, offset: 0 }
}

pub fn move_document_end(document: &Document) -> TextPoint {
    let line = document.line_count().saturating_sub(1);
    TextPoint {
        line,
        offset: line_len(document, line),
    }
}

pub fn preferred_column(selection: CaretSelection) -> usize {
    selection.head.offset
}

/// Maps editor navigation keys to a new caret head, or `None` if unhandled.
pub fn caret_head_for_keystroke(
    document: &Document,
    stroke: &Keystroke,
    head: TextPoint,
    preferred_column: usize,
    is_mac: bool,
) -> Option<TextPoint> {
    let control = stroke.modifiers.control;
    let word = if is_mac {
        stroke.modifiers.alt
    } else {
        control
    };

    let line_text = |line: usize| document.line_str(line).unwrap_or_default();

    Some(match stroke.key.as_str() {
        "left" if word => TextPoint {
            line: head.line,
            offset: previous_word_offset(&line_text(head.line), head.offset),
        },
        "right" if word => TextPoint {
            line: head.line,
            offset: next_word_offset(&line_text(head.line), head.offset),
        },
        "left" => move_left(document, head),
        "right" => move_right(document, head),
        "up" => move_up(document, head, preferred_column),
        "down" => move_down(document, head, preferred_column),
        "home" if control => move_document_start(),
        "end" if control => move_document_end(document),
        "home" => move_line_start(head),
        "end" => move_line_end(document, head),
        _ => return None,
    })
}

/// Extract UTF-8 text between anchor and head, newline-separated across lines.
pub fn copy_between(document: &Document, selection: CaretSelection) -> Option<String> {
    if selection.is_collapsed() {
        return None;
    }
    let (start, end) = ordered_span(selection);
    let mut parts = Vec::new();
    for line_ix in start.line..=end.line {
        let Some(text) = document.line_str(line_ix) else {
            continue;
        };
        let len = text.len();
        let from = if line_ix == start.line { start.offset } else { 0 };
        let to = if line_ix == end.line { end.offset } else { len };
        if from < to && text.is_char_boundary(from) && text.is_char_boundary(to) {
            parts.push(text[from..to].to_string());
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Document {
        Document::from_bytes("/tmp/t.log", b"ab cd\nsecond\n")
    }

    #[test]
    fn word_steps_respect_underscores() {
        let line = "foo_bar baz";
        assert_eq!(previous_word_offset(line, 7), 0);
        assert_eq!(next_word_offset(line, 0), 7);
        assert_eq!(next_word_offset(line, 4), 7);
    }

    #[test]
    fn word_range_selects_the_word_under_the_cursor() {
        let line = "  \"id\": \"abc_def\",";
        assert_eq!(word_range_at(line, 4), 3..5);
        assert_eq!(word_range_at(line, 9), 9..16);
        // On punctuation: select that character.
        assert_eq!(word_range_at(line, 6), 6..7);
        // Multi-byte characters stay on char boundaries (CJK counts as alphanumeric).
        let text = "\"雪敵\"";
        assert_eq!(word_range_at(text, 1), 1..7);
    }

    #[test]
    fn clamp_offset_respects_line_length() {
        let doc = sample();
        let point = clamp_offset(&doc, TextPoint { line: 0, offset: 999 });
        assert_eq!(point.offset, 5);
    }

    #[test]
    fn copy_between_joins_lines_with_newlines() {
        let doc = sample();
        let text = copy_between(
            &doc,
            CaretSelection {
                anchor: TextPoint {
                    line: 0,
                    offset: 3,
                },
                head: TextPoint {
                    line: 1,
                    offset: 3,
                },
            },
        )
        .expect("selection");
        assert_eq!(text, "cd\nsec");
    }

    #[test]
    fn line_range_for_partial_selection() {
        let doc = sample();
        let range = selection_range_on_line(
            &doc,
            CaretSelection {
                anchor: TextPoint {
                    line: 0,
                    offset: 1,
                },
                head: TextPoint {
                    line: 1,
                    offset: 2,
                },
            },
            0,
        )
        .expect("range");
        assert_eq!(range, 1..5);
        let mid = selection_range_on_line(
            &doc,
            CaretSelection {
                anchor: TextPoint {
                    line: 0,
                    offset: 1,
                },
                head: TextPoint {
                    line: 1,
                    offset: 2,
                },
            },
            1,
        )
        .expect("mid");
        assert_eq!(mid, 0..2);
    }
}