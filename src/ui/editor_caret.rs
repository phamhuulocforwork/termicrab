//! Read-only caret and multi-line selection helpers for the log viewer.

use std::collections::HashSet;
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

/// One cursor in the read-only editor's multi-cursor set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub selection: CaretSelection,
    pub preferred_column: usize,
}

/// One or more cursors, with an active cursor whose selection is the seed for
/// occurrence commands.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Cursors {
    cursors: Vec<Cursor>,
    active: usize,
}

impl Cursors {
    pub fn is_empty(&self) -> bool {
        self.cursors.is_empty()
    }

    pub fn len(&self) -> usize {
        self.cursors.len()
    }

    pub fn active(&self) -> Option<&Cursor> {
        self.cursors.get(self.active).or_else(|| self.cursors.first())
    }

    pub fn active_index(&self) -> Option<usize> {
        (!self.cursors.is_empty()).then_some(self.active.min(self.cursors.len() - 1))
    }

    pub fn iter(&self) -> impl Iterator<Item = &Cursor> {
        self.cursors.iter()
    }

    pub fn single(point: TextPoint) -> Self {
        Self::single_selection(CaretSelection::collapsed_at(point))
    }

    pub fn single_selection(selection: CaretSelection) -> Self {
        Self {
            cursors: vec![Cursor {
                selection,
                preferred_column: selection.head.offset,
            }],
            active: 0,
        }
    }

    pub fn set_single(&mut self, point: TextPoint) {
        *self = Self::single(point);
    }

    pub fn set_single_selection(&mut self, selection: CaretSelection) {
        *self = Self::single_selection(selection);
    }

    /// Replace the active cursor's selection in place, or add one when empty.
    pub fn replace_active(&mut self, selection: CaretSelection) {
        if self.cursors.is_empty() {
            *self = Self::single_selection(selection);
            return;
        }
        let active = self.active.min(self.cursors.len() - 1);
        self.cursors[active] = Cursor {
            selection,
            preferred_column: selection.head.offset,
        };
        self.active = active;
    }

    /// Add a collapsed cursor, activating an existing one at the same point.
    pub fn add_collapsed(&mut self, point: TextPoint) -> bool {
        if let Some(index) = self
            .cursors
            .iter()
            .position(|cursor| cursor.selection.is_collapsed() && cursor.selection.head == point)
        {
            self.active = index;
            return false;
        }
        self.cursors.push(Cursor {
            selection: CaretSelection::collapsed_at(point),
            preferred_column: point.offset,
        });
        self.active = self.cursors.len() - 1;
        true
    }

    /// Add a selection, activating an existing cursor with the same span.
    pub fn add_selection(&mut self, selection: CaretSelection) -> bool {
        let (start, end) = ordered_span(selection);
        if let Some(index) = self.cursors.iter().position(|cursor| {
            let (cursor_start, cursor_end) = ordered_span(cursor.selection);
            cursor_start == start && cursor_end == end
        }) {
            self.active = index;
            return false;
        }
        self.cursors.push(Cursor {
            selection,
            preferred_column: selection.head.offset,
        });
        self.active = self.cursors.len() - 1;
        true
    }

    /// Replace every cursor, keeping `active` in range.
    pub fn replace_with(&mut self, selections: Vec<CaretSelection>, active: usize) {
        self.cursors = selections
            .into_iter()
            .map(|selection| Cursor {
                selection,
                preferred_column: selection.head.offset,
            })
            .collect();
        self.active = active.min(self.cursors.len().saturating_sub(1));
        self.dedupe();
    }

    /// Apply one navigation keystroke to every cursor. Returns whether the
    /// keystroke was a caret-navigation key.
    pub fn move_all(
        &mut self,
        document: &Document,
        stroke: &Keystroke,
        is_mac: bool,
        extend: bool,
    ) -> bool {
        if self.cursors.is_empty() {
            return false;
        }
        let preserve_column = matches!(stroke.key.as_str(), "up" | "down");
        let mut moved = false;
        for cursor in &mut self.cursors {
            let Some(head) = caret_head_for_keystroke(
                document,
                stroke,
                cursor.selection.head,
                cursor.preferred_column,
                is_mac,
            ) else {
                return false;
            };
            let head = clamp_offset(document, head);
            cursor.selection = if extend {
                CaretSelection {
                    anchor: cursor.selection.anchor,
                    head,
                }
            } else {
                CaretSelection::collapsed_at(head)
            };
            if !preserve_column {
                cursor.preferred_column = head.offset;
            }
            moved = true;
        }
        if moved {
            self.dedupe();
        }
        moved
    }

    fn dedupe(&mut self) {
        if self.cursors.is_empty() {
            self.active = 0;
            return;
        }
        let old_active = self.active;
        let mut unique: Vec<Cursor> = Vec::with_capacity(self.cursors.len());
        let mut active = None;
        for (index, cursor) in self.cursors.iter().copied().enumerate() {
            if let Some(position) = unique.iter().position(|kept| {
                kept.selection.anchor == cursor.selection.anchor
                    && kept.selection.head == cursor.selection.head
            }) {
                if index == old_active {
                    active = Some(position);
                }
            } else {
                if index == old_active {
                    active = Some(unique.len());
                }
                unique.push(cursor);
            }
        }
        self.cursors = unique;
        self.active = active
            .unwrap_or(0)
            .min(self.cursors.len().saturating_sub(1));
    }
}

/// Selection ranges for every cursor on one document line, sorted and merged
/// so overlapping highlights do not paint twice.
pub fn selection_ranges_on_line(
    document: &Document,
    cursors: &Cursors,
    line_ix: usize,
) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = cursors
        .iter()
        .filter_map(|cursor| selection_range_on_line(document, cursor.selection, line_ix))
        .collect();
    ranges.sort_by_key(|range| (range.start, range.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for range in ranges {
        if let Some(last) = merged.last_mut() {
            if range.start <= last.end {
                last.end = last.end.max(range.end);
                continue;
            }
        }
        merged.push(range);
    }
    merged
}

/// Collapsed caret offsets on one document line, sorted by position.
pub fn caret_offsets_on_line(cursors: &Cursors, line_ix: usize) -> Vec<usize> {
    let mut offsets: Vec<usize> = cursors
        .iter()
        .filter_map(|cursor| caret_offset_on_line(cursor.selection, line_ix))
        .collect();
    offsets.sort_unstable();
    offsets.dedup();
    offsets
}

/// Extract clipboard text for the cursor set. A collapsed cursor copies its
/// whole line; cursors are ordered by document position and joined by `\n`.
/// Identical lines copied by several collapsed cursors are included once.
pub fn copy_text(document: &Document, cursors: &Cursors) -> Option<String> {
    if cursors.is_empty() {
        return document.line_str(0);
    }
    let mut ordered: Vec<&Cursor> = cursors.iter().collect();
    ordered.sort_by(|a, b| {
        let (a_start, a_end) = ordered_span(a.selection);
        let (b_start, b_end) = ordered_span(b.selection);
        cmp_points(a_start, b_start).then(cmp_points(a_end, b_end))
    });
    let mut pieces = Vec::new();
    let mut copied_lines = HashSet::new();
    for cursor in ordered {
        if cursor.selection.is_collapsed() {
            let line = cursor.selection.head.line;
            if copied_lines.insert(line) {
                if let Some(text) = document.line_str(line) {
                    pieces.push(text);
                }
            }
        } else if let Some(text) = copy_between(document, cursor.selection) {
            pieces.push(text);
        }
    }
    (!pieces.is_empty()).then(|| pieces.join("\n"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OccurrenceSeed {
    pub text: String,
    /// The seed range itself; for a collapsed caret it is the word under it.
    pub selection: CaretSelection,
    /// True when the seed came from an existing non-collapsed selection.
    pub selected: bool,
}

/// Find the text for occurrence commands: the active selection when it stays
/// on one line, otherwise the word under the active caret. With no cursor yet,
/// the word at the start of the document is used.
pub fn occurrence_seed(document: &Document, cursors: &Cursors) -> Option<OccurrenceSeed> {
    if let Some(active) = cursors.active() {
        let (start, end) = ordered_span(active.selection);
        if !active.selection.is_collapsed() {
            if start.line != end.line || start.offset >= end.offset {
                return None;
            }
            let text = document.line_str(start.line)?;
            if !text.is_char_boundary(start.offset) || !text.is_char_boundary(end.offset) {
                return None;
            }
            let needle = text[start.offset..end.offset].to_string();
            return (!needle.is_empty()).then_some(OccurrenceSeed {
                text: needle,
                selection: active.selection,
                selected: true,
            });
        }
        let (line, offset) = (active.selection.head.line, active.selection.head.offset);
        let text = document.line_str(line)?;
        let word = word_range_at(&text, offset);
        if word.start >= word.end {
            return None;
        }
        let needle = text[word.clone()].to_string();
        return (!needle.is_empty()).then_some(OccurrenceSeed {
            text: needle,
            selection: CaretSelection {
                anchor: TextPoint {
                    line,
                    offset: word.start,
                },
                head: TextPoint {
                    line,
                    offset: word.end,
                },
            },
            selected: false,
        });
    }
    let text = document.line_str(0)?;
    let word = word_range_at(&text, 0);
    if word.start >= word.end {
        return None;
    }
    let needle = text[word.clone()].to_string();
    (!needle.is_empty()).then_some(OccurrenceSeed {
        text: needle,
        selection: CaretSelection {
            anchor: TextPoint {
                line: 0,
                offset: word.start,
            },
            head: TextPoint {
                line: 0,
                offset: word.end,
            },
        },
        selected: false,
    })
}

fn occurrence_blocked(
    cursors: &Cursors,
    line: usize,
    range: &Range<usize>,
) -> bool {
    cursors.iter().any(|cursor| {
        if cursor.selection.is_collapsed() {
            return false;
        }
        let (start, end) = ordered_span(cursor.selection);
        let candidate_start = TextPoint {
            line,
            offset: range.start,
        };
        let candidate_end = TextPoint {
            line,
            offset: range.end,
        };
        cmp_points(candidate_start, end).is_lt() && cmp_points(start, candidate_end).is_lt()
    })
}

/// Find the next non-overlapping exact occurrence after `from`, wrapping
/// around the document. Hidden lines are skipped.
pub fn find_next_occurrence(
    document: &Document,
    needle: &str,
    from: TextPoint,
    existing: &Cursors,
    visible: impl Fn(usize) -> bool,
) -> Option<CaretSelection> {
    if needle.is_empty() {
        return None;
    }
    let line_count = document.line_count();
    if line_count == 0 {
        return None;
    }
    for step in 0..line_count {
        let line = (from.line + step) % line_count;
        if !visible(line) {
            continue;
        }
        let Some(text) = document.line_str(line) else {
            continue;
        };
        let mut search = if step == 0 {
            from.offset.min(text.len())
        } else {
            0
        };
        while search < text.len() && !text.is_char_boundary(search) {
            search += 1;
        }
        while search < text.len() {
            let Some(relative) = text[search..].find(needle) else {
                break;
            };
            let start = search + relative;
            let end = start + needle.len();
            let range = start..end;
            if !occurrence_blocked(existing, line, &range) {
                return Some(CaretSelection {
                    anchor: TextPoint {
                        line,
                        offset: start,
                    },
                    head: TextPoint {
                        line,
                        offset: end,
                    },
                });
            }
            search = end;
        }
    }
    None
}

/// Maximum occurrences selected by Select All Occurrences.
pub const OCCURRENCE_CAP: usize = 10_000;

/// Find every non-overlapping exact occurrence on visible lines, in document
/// order.
pub fn find_all_occurrences(
    document: &Document,
    needle: &str,
    visible: impl Fn(usize) -> bool,
) -> Vec<CaretSelection> {
    if needle.is_empty() {
        return Vec::new();
    }
    let mut selections = Vec::new();
    for line in 0..document.line_count() {
        if !visible(line) {
            continue;
        }
        let Some(text) = document.line_str(line) else {
            continue;
        };
        let mut search = 0;
        while let Some(relative) = text[search..].find(needle) {
            let start = search + relative;
            let end = start + needle.len();
            selections.push(CaretSelection {
                anchor: TextPoint {
                    line,
                    offset: start,
                },
                head: TextPoint {
                    line,
                    offset: end,
                },
            });
            if selections.len() >= OCCURRENCE_CAP {
                return selections;
            }
            search = end;
        }
    }
    selections
}

/// Add a collapsed cursor one line above (`direction < 0`) or below
/// (`direction > 0`) the active cursor, at the active preferred column.
pub fn add_cursor_vertical(
    document: &Document,
    cursors: &mut Cursors,
    direction: isize,
) -> bool {
    let Some(active) = cursors.active().copied() else {
        return false;
    };
    let line = active.selection.head.line as isize + direction;
    if line < 0 {
        return false;
    }
    let line = line as usize;
    if line >= document.line_count() {
        return false;
    }
    let offset = active.preferred_column.min(line_len(document, line));
    cursors.add_collapsed(TextPoint { line, offset })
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

    fn point(line: usize, offset: usize) -> TextPoint {
        TextPoint { line, offset }
    }

    fn selection(anchor: TextPoint, head: TextPoint) -> CaretSelection {
        CaretSelection { anchor, head }
    }

    #[test]
    fn copy_text_copies_lines_when_collapsed_and_joins_multiple_cursors() {
        let doc = Document::from_bytes("/tmp/copy.log", b"one two\nthree four\nfive\n");
        assert_eq!(
            copy_text(&doc, &Cursors::single(point(1, 2))).as_deref(),
            Some("three four")
        );

        let mut cursors = Cursors::single(point(1, 0));
        cursors.add_collapsed(point(1, 3));
        assert_eq!(
            copy_text(&doc, &cursors).as_deref(),
            Some("three four"),
            "collapsed cursors on the same line copy that line once"
        );

        let mut cursors = Cursors::single_selection(selection(point(0, 0), point(0, 3)));
        cursors.add_collapsed(point(1, 0));
        assert_eq!(
            copy_text(&doc, &cursors).as_deref(),
            Some("one\nthree four")
        );

        let mut cursors = Cursors::single_selection(selection(point(0, 0), point(0, 3)));
        cursors.add_selection(selection(point(2, 0), point(2, 4)));
        assert_eq!(copy_text(&doc, &cursors).as_deref(), Some("one\nfive"));

        // With no caret yet, Ctrl+C copies the first line.
        assert_eq!(
            copy_text(&doc, &Cursors::default()).as_deref(),
            Some("one two")
        );
    }

    #[test]
    fn cursor_set_adds_activates_and_dedupes_positions() {
        let mut cursors = Cursors::default();
        assert!(cursors.add_collapsed(point(0, 2)));
        assert_eq!(cursors.len(), 1);
        assert!(!cursors.add_collapsed(point(0, 2)));
        assert_eq!(cursors.len(), 1);

        assert!(cursors.add_collapsed(point(1, 0)));
        assert_eq!(cursors.len(), 2);
        assert_eq!(cursors.active().unwrap().selection.head, point(1, 0));

        let word = selection(point(0, 2), point(0, 5));
        assert!(cursors.add_selection(word));
        assert_eq!(cursors.len(), 3);
        assert_eq!(cursors.active().unwrap().selection, word);
        assert!(!cursors.add_selection(word));
        assert_eq!(cursors.len(), 3);
    }

    #[test]
    fn move_all_moves_every_cursor_and_forgets_duplicates() {
        let doc = Document::from_bytes("/tmp/move.log", b"abcd\nefgh");
        let mut cursors = Cursors::single(point(0, 2));
        cursors.add_collapsed(point(1, 3));
        let right = Keystroke::parse("right").unwrap();
        assert!(cursors.move_all(&doc, &right, false, false));
        assert_eq!(cursors.len(), 2);
        assert_eq!(cursors.iter().next().unwrap().selection.head, point(0, 3));

        // Both cursors converge on (1, 3) after moving down and right as needed.
        let mut cursors = Cursors::single(point(0, 3));
        cursors.add_collapsed(point(1, 3));
        let down = Keystroke::parse("down").unwrap();
        assert!(cursors.move_all(&doc, &down, false, false));
        assert_eq!(cursors.len(), 1);
        assert_eq!(cursors.active().unwrap().selection.head, point(1, 3));

        let shift_right = Keystroke {
            modifiers: gpui_kit::gpui::Modifiers {
                shift: true,
                ..Default::default()
            },
            ..Keystroke::parse("right").unwrap()
        };
        let mut cursors = Cursors::single(point(1, 0));
        assert!(cursors.move_all(&doc, &shift_right, false, true));
        assert_eq!(
            cursors.active().unwrap().selection,
            selection(point(1, 0), point(1, 1))
        );
    }

    #[test]
    fn vertical_cursor_add_uses_active_column_and_clamps_to_line() {
        let doc = Document::from_bytes("/tmp/vertical.log", b"short\nlonger line\nxy\n");
        let mut cursors = Cursors {
            cursors: vec![Cursor {
                selection: CaretSelection::collapsed_at(point(1, 6)),
                preferred_column: 9,
            }],
            active: 0,
        };
        assert!(add_cursor_vertical(&doc, &mut cursors, -1));
        assert_eq!(cursors.len(), 2);
        assert_eq!(cursors.active().unwrap().selection.head, point(0, 5));
        assert!(!add_cursor_vertical(&doc, &mut cursors, -1));
        assert_eq!(cursors.len(), 2);

        assert!(add_cursor_vertical(&doc, &mut cursors, 2));
        assert_eq!(cursors.len(), 3);
        assert_eq!(cursors.active().unwrap().selection.head, point(2, 2));
    }

    #[test]
    fn occurrence_seed_and_matching_respect_visibility_and_selected_ranges() {
        let doc = Document::from_bytes(
            "/tmp/occ.log",
            b"alpha beta alpha\nbeta alpha gamma\nalpha\n",
        );
        let mut cursors = Cursors::single(point(0, 2));
        let seed = occurrence_seed(&doc, &cursors).expect("word at caret");
        assert_eq!(seed.text, "alpha");
        assert!(!seed.selected);
        assert_eq!(seed.selection, selection(point(0, 0), point(0, 5)));

        cursors.set_single_selection(selection(point(0, 11), point(0, 16)));
        let seed = occurrence_seed(&doc, &cursors).expect("selected text");
        assert_eq!(seed.text, "alpha");
        assert!(seed.selected);

        let next = find_next_occurrence(
            &doc,
            "alpha",
            point(0, 16),
            &cursors,
            |line| line != 2,
        )
        .expect("next occurrence");
        assert_eq!(next, selection(point(1, 5), point(1, 10)));

        let all = find_all_occurrences(&doc, "alpha", |line| line != 2);
        assert_eq!(
            all,
            vec![
                selection(point(0, 0), point(0, 5)),
                selection(point(0, 11), point(0, 16)),
                selection(point(1, 5), point(1, 10)),
            ]
        );
    }

    #[test]
    fn line_selection_and_caret_ranges_merge_and_sort() {
        let doc = Document::from_bytes("/tmp/ranges.log", b"abcdefgh\nsecond\n");
        let mut cursors = Cursors::single_selection(selection(point(0, 0), point(0, 2)));
        cursors.add_selection(selection(point(0, 1), point(0, 4)));
        cursors.add_collapsed(point(0, 7));
        cursors.add_collapsed(point(0, 2));
        assert_eq!(selection_ranges_on_line(&doc, &cursors, 0), vec![0..4]);
        assert_eq!(caret_offsets_on_line(&cursors, 0), vec![2, 7]);
    }
}