//! Row mapping for the file viewer: log level filtering and stack trace
//! groups, so the editor can render, scroll and search in row coordinates
//! while everything on disk stays in document-line coordinates.

use std::collections::HashSet;
use std::sync::OnceLock;

use regex::Regex;

use super::document::Document;
use super::highlighter::LogLevel;
use super::log_highlighter::{is_stack_frame, line_level};

/// Visibility bits for the level chips, one bit per chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LevelMask(u8);

impl LevelMask {
    pub const NONE: Self = Self(0);
    pub const ALL: Self = Self(0b1_1111);

    const fn bucket(level: LogLevel) -> u8 {
        match level {
            LogLevel::Trace => 0,
            LogLevel::Debug => 1,
            LogLevel::Info | LogLevel::Notice => 2,
            LogLevel::Warn => 3,
            LogLevel::Error | LogLevel::Critical => 4,
        }
    }

    pub fn contains(self, level: LogLevel) -> bool {
        self.0 & (1 << Self::bucket(level)) != 0
    }

    pub fn toggle(&mut self, level: LogLevel) {
        self.0 ^= 1 << Self::bucket(level);
    }

    pub fn is_all(self) -> bool {
        self == Self::ALL
    }
}

impl Default for LevelMask {
    fn default() -> Self {
        Self::ALL
    }
}

/// One visible row in the viewer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Row {
    line: u32,
    hidden: u32,
    expanded: bool,
}

impl Row {
    pub fn line(self) -> usize {
        self.line as usize
    }

    pub fn hidden(self) -> usize {
        self.hidden as usize
    }

    pub fn expanded(self) -> bool {
        self.expanded
    }
}

/// Scan state captured before the most recent line, so [`RowMap::append`] can
/// rewind when that line's content grows (the last line of a document is not
/// final: appending can change it instead of adding a new one).
#[derive(Debug, Clone, Copy)]
struct Checkpoint {
    line: usize,
    line_len: usize,
    rows_len: usize,
    last_row: Option<Row>,
    prev_level: Option<LogLevel>,
    group: Option<u32>,
    prev_was_frame: bool,
    go_trace: bool,
    rust_backtrace: bool,
}

/// Maps viewer rows to document lines after level filtering and stack trace
/// grouping. While nothing is filtered or grouped it stays in an identity
/// mode that stores no rows at all.
#[derive(Debug, Clone)]
pub struct RowMap {
    rows: Vec<Row>,
    filter: LevelMask,
    collapse: bool,
    expanded: HashSet<u32>,
    prev_level: Option<LogLevel>,
    group: Option<u32>,
    prev_was_frame: bool,
    go_trace: bool,
    rust_backtrace: bool,
    checkpoint: Option<Checkpoint>,
    built_lines: usize,
    identity: bool,
}

impl Default for RowMap {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            filter: LevelMask::ALL,
            collapse: false,
            expanded: HashSet::new(),
            prev_level: None,
            group: None,
            prev_was_frame: false,
            go_trace: false,
            rust_backtrace: false,
            checkpoint: None,
            built_lines: 0,
            identity: true,
        }
    }
}

impl RowMap {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_filter(&mut self, mask: LevelMask) {
        self.filter = mask;
    }

    pub fn filter(&self) -> LevelMask {
        self.filter
    }

    pub fn set_collapse(&mut self, collapse: bool) {
        self.collapse = collapse;
    }

    pub fn collapse(&self) -> bool {
        self.collapse
    }

    /// Stack-group headers the user expanded.
    pub fn expanded(&self) -> &HashSet<u32> {
        &self.expanded
    }

    /// Whether a rebuild with the current settings would store no rows.
    pub fn would_be_identity(&self) -> bool {
        self.filter.is_all() && !self.collapse
    }

    /// A map carrying this one's settings but no rows, for a background
    /// rebuild.
    pub fn snapshot_for_rebuild(&self) -> Self {
        Self {
            filter: self.filter,
            collapse: self.collapse,
            expanded: self.expanded.clone(),
            ..Self::default()
        }
    }

    pub fn is_identity(&self) -> bool {
        self.identity
    }

    pub fn len(&self) -> usize {
        if self.identity {
            self.built_lines
        } else {
            self.rows.len()
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn line_at(&self, row: usize) -> usize {
        if self.identity {
            row
        } else {
            self.rows.get(row).map(|row| row.line()).unwrap_or(0)
        }
    }

    /// Row showing `line`, or the first row after it when it is hidden.
    pub fn row_for_line(&self, line: usize) -> usize {
        if self.identity {
            return line.min(self.built_lines.saturating_sub(1));
        }
        if self.rows.is_empty() {
            return 0;
        }
        let index = self.rows.partition_point(|row| row.line() < line);
        index.min(self.rows.len() - 1)
    }

    pub fn is_visible(&self, line: usize) -> bool {
        if self.identity {
            return line < self.built_lines;
        }
        self.rows.get(self.row_for_line(line)).map(|row| row.line()) == Some(line)
    }

    pub fn row(&self, row: usize) -> Option<Row> {
        if self.identity {
            (row < self.built_lines).then_some(Row {
                line: row as u32,
                hidden: 0,
                expanded: false,
            })
        } else {
            self.rows.get(row).copied()
        }
    }

    /// Drop every row and scan position, keeping filter, collapse and
    /// expansion settings.
    pub fn reset(&mut self) {
        self.rows.clear();
        self.prev_level = None;
        self.group = None;
        self.prev_was_frame = false;
        self.go_trace = false;
        self.rust_backtrace = false;
        self.checkpoint = None;
        self.built_lines = 0;
    }

    pub fn rebuild(&mut self, document: &Document) {
        self.reset();
        self.identity = self.would_be_identity();
        if self.identity {
            self.built_lines = document.line_count();
            return;
        }
        for line in 0..document.line_count() {
            self.push_line(document, line);
        }
    }

    /// Extend the map over lines appended since the last [`Self::rebuild`] or
    /// [`Self::append`]. The document must not have been reloaded (shrunk or
    /// replaced) since; call [`Self::rebuild`] for that.
    pub fn append(&mut self, document: &Document) {
        let line_count = document.line_count();
        if self.identity {
            self.built_lines = line_count;
            return;
        }
        let mut start = self.built_lines;
        // A document counts the position after a trailing newline as a line,
        // so appending data can grow the last line already scanned instead of
        // adding a new one. Rewind to it when its content changed.
        if let Some(checkpoint) = self.checkpoint {
            let grew = checkpoint.line + 1 == start
                && document.line_bytes(checkpoint.line).map_or(0, <[u8]>::len)
                    > checkpoint.line_len;
            if grew {
                self.rows.truncate(checkpoint.rows_len);
                if checkpoint.rows_len > 0 {
                    if let Some(row) = checkpoint.last_row {
                        self.rows[checkpoint.rows_len - 1] = row;
                    }
                }
                self.prev_level = checkpoint.prev_level;
                self.group = checkpoint.group;
                self.prev_was_frame = checkpoint.prev_was_frame;
                self.go_trace = checkpoint.go_trace;
                self.rust_backtrace = checkpoint.rust_backtrace;
                start = checkpoint.line;
                self.built_lines = start;
            }
        }
        for line in start..line_count {
            self.push_line(document, line);
        }
    }

    /// Expand or collapse the stack group whose header is `line`.
    pub fn toggle_expanded(&mut self, document: &Document, line: usize) {
        if self.identity {
            return;
        }
        let line = line as u32;
        let Some(index) = self.row_index_of_line(line) else {
            return;
        };
        let row = self.rows[index];
        if row.hidden == 0 {
            return;
        }
        if row.expanded {
            let end_line = line.saturating_add(row.hidden);
            let mut end = index + 1;
            while end < self.rows.len() && self.rows[end].line <= end_line {
                end += 1;
            }
            drop(self.rows.drain(index + 1..end));
            self.rows[index].expanded = false;
            self.expanded.remove(&line);
        } else {
            self.expanded.insert(line);
            self.rows[index].expanded = true;
            let mut prev = self.level_at(document, line as usize);
            let mut children = Vec::new();
            for child in line as usize + 1..=line as usize + row.hidden() {
                let text = document.line_str(child).unwrap_or_default();
                let own = line_level(&text);
                if own.is_some() {
                    prev = own;
                }
                if own.or(prev).is_none_or(|level| self.filter.contains(level)) {
                    children.push(Row {
                        line: child as u32,
                        hidden: 0,
                        expanded: false,
                    });
                }
            }
            let tail = self.rows.split_off(index + 1);
            self.rows.extend(children);
            self.rows.extend(tail);
        }
    }

    /// Re-apply expand/collapse choices made on the live map while this one was
    /// built in the background.
    pub fn merge_expanded(&mut self, document: &Document, live: &HashSet<u32>) {
        let collapse: Vec<u32> = self.expanded.difference(live).copied().collect();
        let expand: Vec<u32> = live.difference(&self.expanded).copied().collect();
        for line in collapse {
            self.toggle_expanded(document, line as usize);
        }
        for line in expand {
            self.toggle_expanded(document, line as usize);
        }
        self.expanded = live.clone();
    }

    fn row_index_of_line(&self, line: u32) -> Option<usize> {
        if self.identity {
            return ((line as usize) < self.built_lines).then_some(line as usize);
        }
        let index = self.rows.partition_point(|row| row.line < line);
        (self.rows.get(index).map(|row| row.line) == Some(line)).then_some(index)
    }

    /// Effective level at `line`: its own token, else the closest one before.
    fn level_at(&self, document: &Document, line: usize) -> Option<LogLevel> {
        let own = document.line_str(line).and_then(|text| line_level(&text));
        own.or_else(|| {
            (0..line).rev().find_map(|index| {
                document
                    .line_str(index)
                    .and_then(|text| line_level(&text))
            })
        })
    }

    fn frame_like(&self, text: &str) -> bool {
        if numbered_frame_re().is_match(text) {
            return self.rust_backtrace;
        }
        is_stack_frame(text)
            || (self.prev_was_frame && text.starts_with(char::is_whitespace))
            || (self.go_trace && go_call_re().is_match(text.trim()))
    }

    fn push_line(&mut self, document: &Document, line: usize) {
        self.checkpoint = Some(Checkpoint {
            line,
            line_len: document.line_bytes(line).map_or(0, <[u8]>::len),
            rows_len: self.rows.len(),
            last_row: self.rows.last().copied(),
            prev_level: self.prev_level,
            group: self.group,
            prev_was_frame: self.prev_was_frame,
            go_trace: self.go_trace,
            rust_backtrace: self.rust_backtrace,
        });
        let text = document.line_str(line).unwrap_or_default();
        let own = line_level(&text);
        if own.is_some() {
            self.prev_level = own;
        }
        let effective = own.or(self.prev_level);
        let visible = effective.is_none_or(|level| self.filter.contains(level));
        self.built_lines = line + 1;

        if self.collapse {
            self.push_grouped(&text, line as u32, visible);
        } else if visible {
            self.rows.push(Row {
                line: line as u32,
                hidden: 0,
                expanded: false,
            });
        }
    }

    /// Feed one line into the stack grouping state machine.
    fn push_grouped(&mut self, text: &str, line_no: u32, visible: bool) {
        let trimmed = text.trim();

        if trimmed.is_empty() {
            self.group = None;
            self.go_trace = false;
            self.rust_backtrace = false;
            self.prev_was_frame = false;
        }
        if trimmed.starts_with("goroutine ") {
            self.group = None;
            self.go_trace = true;
        }
        if trimmed.starts_with("stack backtrace") {
            self.rust_backtrace = true;
        }

        if self.frame_like(text) {
            self.prev_was_frame = true;
            if let Some(header) = self.group {
                if let Some(index) = self.row_index_of_line(header) {
                    self.rows[index].hidden += 1;
                    if self.rows[index].expanded && visible {
                        self.rows.push(Row {
                            line: line_no,
                            hidden: 0,
                            expanded: false,
                        });
                    }
                    return;
                }
                self.group = None;
            }
            let adjacent = self
                .rows
                .last()
                .filter(|row| row.hidden == 0 && row.line() + 1 == line_no as usize)
                .map(|row| row.line() as u32);
            if let Some(header) = adjacent {
                let index = self.rows.len() - 1;
                self.rows[index].hidden = 1;
                self.rows[index].expanded = self.expanded.contains(&header);
                self.group = Some(header);
                if self.rows[index].expanded && visible {
                    self.rows.push(Row {
                        line: line_no,
                        hidden: 0,
                        expanded: false,
                    });
                }
            } else if visible {
                self.rows.push(Row {
                    line: line_no,
                    hidden: 0,
                    expanded: self.expanded.contains(&line_no),
                });
                self.group = Some(line_no);
            }
            return;
        }

        self.prev_was_frame = false;
        self.group = None;
        if visible {
            self.rows.push(Row {
                line: line_no,
                hidden: 0,
                expanded: false,
            });
        }
    }
}

fn numbered_frame_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\s*[0-9]+:\s").expect("numbered frame regex"))
}

fn go_call_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[\w.$*<>\[\]/]+\(.*\)$").expect("go call regex"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log_document(lines: &[&str]) -> Document {
        Document::from_bytes("/tmp/app.log", lines.join("\n").as_bytes())
    }

    #[test]
    fn filter_hides_levels_but_keeps_continuations() {
        let document = log_document(&[
            "2026-01-01 10:00:00 INFO ready",
            "2026-01-01 10:00:01 ERROR boom",
            "    at com.example.Foo.bar(Foo.java:42)",
            "        more detail",
            "2026-01-01 10:00:02 INFO done",
        ]);
        let mut rows = RowMap::new();
        let mut mask = LevelMask::NONE;
        mask.toggle(LogLevel::Error);
        rows.set_filter(mask);
        rows.rebuild(&document);

        assert_eq!(rows.len(), 3);
        assert_eq!(
            (0..rows.len()).map(|i| rows.line_at(i)).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
    }

    #[test]
    fn unclassified_lines_stay_visible_and_identity_skips_allocation() {
        let document = log_document(&["plain text", "2026-01-01 ERROR boom"]);
        let mut rows = RowMap::new();
        rows.rebuild(&document);
        assert!(rows.is_identity());
        assert_eq!(
            (0..rows.len()).map(|i| rows.line_at(i)).collect::<Vec<_>>(),
            vec![0, 1]
        );

        let mut mask = LevelMask::NONE;
        mask.toggle(LogLevel::Warn);
        rows.set_filter(mask);
        rows.rebuild(&document);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows.line_at(0), 0); // "plain text" has no level -> visible
    }

    #[test]
    fn row_for_line_returns_next_visible_row() {
        let document = log_document(&["INFO a", "DEBUG b", "DEBUG c", "WARN d"]);
        let mut rows = RowMap::new();
        let mut mask = LevelMask::NONE;
        mask.toggle(LogLevel::Info);
        mask.toggle(LogLevel::Warn);
        rows.set_filter(mask);
        rows.rebuild(&document);

        assert_eq!(rows.row_for_line(0), 0);
        assert_eq!(rows.row_for_line(1), 1); // hidden -> next visible row (line 3)
        assert_eq!(rows.line_at(1), 3);
        assert!(rows.is_visible(0) && !rows.is_visible(1) && rows.is_visible(3));
        assert_eq!(rows.row_for_line(99), rows.len() - 1);
    }

    #[test]
    fn java_trace_collapses_under_its_header() {
        let document = log_document(&[
            "2026-01-01 10:00:00 ERROR request failed",
            "java.lang.IllegalStateException: boom",
            "\tat com.example.Foo.bar(Foo.java:42)",
            "\tat com.example.Baz.qux(Baz.java:7)",
            "\t... 23 more",
            "2026-01-01 10:00:01 INFO next",
        ]);
        let mut rows = RowMap::new();
        rows.set_collapse(true);
        rows.rebuild(&document);

        assert_eq!(rows.len(), 3);
        assert_eq!(rows.line_at(0), 0);
        assert_eq!(rows.line_at(1), 1);
        assert_eq!(rows.row(1).unwrap().hidden(), 3);
        assert_eq!(rows.line_at(2), 5);
    }

    #[test]
    fn expand_then_collapse_round_trips() {
        let document = log_document(&[
            "ERROR boom",
            "\tat a.b(C.java:1)",
            "\tat d.e(F.java:2)",
            "INFO next",
        ]);
        let mut rows = RowMap::new();
        rows.set_collapse(true);
        rows.rebuild(&document);
        assert_eq!(rows.len(), 2); // ERROR header with 2 hidden lines, INFO

        rows.toggle_expanded(&document, 0);
        assert_eq!(rows.len(), 4);
        assert_eq!(
            (0..rows.len()).map(|i| rows.line_at(i)).collect::<Vec<_>>(),
            vec![0, 1, 2, 3]
        );

        rows.toggle_expanded(&document, 0);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows.row(0).unwrap().hidden(), 2);
    }

    #[test]
    fn append_extends_the_open_group() {
        let mut document = log_document(&["ERROR boom", "\tat a.b(C.java:1)"]);
        let mut rows = RowMap::new();
        rows.set_collapse(true);
        rows.rebuild(&document);
        assert_eq!(rows.row(0).unwrap().hidden(), 1);

        let offset = document.buffered_end();
        document.append_chunk(offset, b"\n\tat d.e(F.java:2)");
        rows.append(&document);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows.row(0).unwrap().hidden(), 2);
    }

    #[test]
    fn python_traceback_keeps_exception_line_visible() {
        let document = log_document(&[
            "ERROR Traceback (most recent call last):",
            "  File \"/app/x.py\", line 3, in <module>",
            "    main()",
            "  File \"/app/x.py\", line 9, in main",
            "    raise ValueError('bad')",
            "ValueError: bad",
            "INFO next",
        ]);
        let mut rows = RowMap::new();
        rows.set_collapse(true);
        rows.rebuild(&document);

        assert_eq!(rows.len(), 3);
        assert_eq!(rows.line_at(0), 0);
        assert_eq!(rows.row(0).unwrap().hidden(), 4);
        assert_eq!(rows.line_at(1), 5);
        assert_eq!(rows.line_at(2), 6);
    }

    #[test]
    fn rust_backtrace_groups_numbered_frames() {
        let document = log_document(&[
            "thread 'main' panicked at src/main.rs:1:2:",
            "stack backtrace:",
            "   0: rust_begin_unwind",
            "   1: core::panicking::panic_fmt",
            "note: run with `RUST_BACKTRACE=1`",
        ]);
        let mut rows = RowMap::new();
        rows.set_collapse(true);
        rows.rebuild(&document);

        assert_eq!(rows.len(), 3);
        assert_eq!(rows.row(1).unwrap().hidden(), 2);
        assert_eq!(rows.line_at(2), 4);
    }

    #[test]
    fn go_goroutine_groups_call_lines() {
        let document = log_document(&[
            "goroutine 1 [running]:",
            "main.main()",
            "\t/app/main.go:10 +0x20",
            "",
            "INFO next",
        ]);
        let mut rows = RowMap::new();
        rows.set_collapse(true);
        rows.rebuild(&document);

        assert_eq!(rows.len(), 3);
        assert_eq!(rows.row(0).unwrap().hidden(), 2);
        assert_eq!(rows.line_at(1), 3);
    }

    #[test]
    fn new_goroutine_starts_new_group() {
        let document = log_document(&[
            "goroutine 1 [running]:",
            "main.main()",
            "goroutine 2 [chan receive]:",
            "main.other()",
        ]);
        let mut rows = RowMap::new();
        rows.set_collapse(true);
        rows.rebuild(&document);

        assert_eq!(rows.len(), 2);
        assert_eq!(rows.row(0).unwrap().hidden(), 1);
        assert_eq!(rows.row(1).unwrap().hidden(), 1);
        assert_eq!(rows.line_at(1), 2);
    }

    #[test]
    fn plain_text_is_not_grouped() {
        let document = log_document(&["# Title", "Some paragraph", "  - bullet", "More text"]);
        let mut rows = RowMap::new();
        rows.set_collapse(true);
        rows.rebuild(&document);

        assert!(!rows.is_identity());
        assert_eq!(rows.len(), 4);
        assert!((0..rows.len()).all(|i| rows.row(i).unwrap().hidden() == 0));
    }

    #[test]
    fn filter_and_collapse_compose() {
        let document = log_document(&[
            "INFO a",
            "ERROR boom",
            "\tat X.y(Z.java:1)",
            "\tat Q.w(R.java:2)",
            "DEBUG d",
            "INFO e",
        ]);
        let mut rows = RowMap::new();
        let mut mask = LevelMask::NONE;
        mask.toggle(LogLevel::Error);
        rows.set_filter(mask);
        rows.set_collapse(true);
        rows.rebuild(&document);

        assert_eq!(rows.len(), 1);
        assert_eq!(rows.line_at(0), 1);
        assert_eq!(rows.row(0).unwrap().hidden(), 2);

        rows.toggle_expanded(&document, 1);
        assert_eq!(rows.len(), 3);
        assert_eq!(
            (0..rows.len()).map(|i| rows.line_at(i)).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
    }

    #[test]
    fn expanded_groups_survive_a_rebuild_from_snapshot() {
        let document = log_document(&["ERROR boom", "\tat a.b(C.java:1)", "INFO next"]);
        let mut rows = RowMap::new();
        rows.set_collapse(true);
        rows.rebuild(&document);
        rows.toggle_expanded(&document, 0);
        assert_eq!(rows.len(), 3);

        let mut snapshot = rows.snapshot_for_rebuild();
        snapshot.rebuild(&document);
        assert_eq!(snapshot.len(), 3);
        assert!(snapshot.row(0).unwrap().expanded());
        assert_eq!(snapshot.row(0).unwrap().hidden(), 1);
    }

    #[test]
    fn laravel_php_trace_groups_hash_frames() {
        let document = log_document(&[
            "[2026-12-19 01:00:02] DEV.ERROR: Scheduled command failed with exit code [1].",
            "[stacktrace]",
            "#0 /app/vendor/laravel/Task.php(41): Illuminate\\Console\\Task->render()",
            "#1 /app/vendor/laravel/Factory.php(59): Illuminate\\Console\\Factory->__call()",
            "#2 {main}",
            "[2026-12-19 01:00:03] DEV.INFO: next",
        ]);
        let mut rows = RowMap::new();
        rows.set_collapse(true);
        rows.rebuild(&document);

        assert_eq!(rows.len(), 3);
        assert_eq!(rows.line_at(1), 1);
        assert_eq!(rows.row(1).unwrap().hidden(), 3);
        assert_eq!(rows.line_at(2), 5);
    }

    #[test]
    fn toggle_expanded_on_an_identity_map_is_a_no_op() {
        let document = log_document(&["plain", "text"]);
        let mut rows = RowMap::new();
        rows.rebuild(&document);
        assert!(rows.is_identity());

        rows.toggle_expanded(&document, 0);
        assert_eq!(rows.len(), 2);
    }

    #[test]
    fn append_rescans_a_growing_last_line() {
        // The trailing line after the final newline is empty until the append
        // fills it; its level decides visibility, so it must be rescanned.
        let mut document = log_document(&["INFO a\n"]);
        let mut rows = RowMap::new();
        let mut mask = LevelMask::NONE;
        mask.toggle(LogLevel::Error);
        rows.set_filter(mask);
        rows.rebuild(&document);
        assert_eq!(rows.len(), 0);

        let offset = document.buffered_end();
        document.append_chunk(offset, b"ERROR boom\n");
        rows.append(&document);
        assert_eq!(
            (0..rows.len()).map(|i| rows.line_at(i)).collect::<Vec<_>>(),
            vec![1, 2]
        );
    }

    #[test]
    fn append_regroups_after_a_completed_line() {
        let mut document = log_document(&["ERROR boom\n"]);
        let mut rows = RowMap::new();
        rows.set_collapse(true);
        rows.rebuild(&document);
        assert_eq!(rows.len(), 2); // ERROR row, trailing empty line

        let offset = document.buffered_end();
        document.append_chunk(offset, b"\tat a.b(C.java:1)\n");
        rows.append(&document);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows.row(0).unwrap().hidden(), 1);
        assert_eq!(rows.line_at(1), 2);
    }

    #[test]
    fn merge_expanded_keeps_toggles_made_during_a_rebuild() {
        let document = log_document(&[
            "ERROR boom",
            "\tat a.b(C.java:1)",
            "\tat d.e(F.java:2)",
        ]);
        let mut live = RowMap::new();
        live.set_collapse(true);
        live.rebuild(&document);
        let mut pending = live.snapshot_for_rebuild();
        live.toggle_expanded(&document, 0);
        assert_eq!(live.len(), 3);

        pending.rebuild(&document);
        assert_eq!(pending.len(), 1);
        pending.merge_expanded(&document, live.expanded());
        assert_eq!(pending.len(), 3);
        assert!(pending.row(0).unwrap().expanded());
    }
}
