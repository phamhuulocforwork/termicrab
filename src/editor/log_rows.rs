//! Row mapping for the file viewer: log level filtering and stack trace
//! groups, so the editor can render, scroll and search in row coordinates
//! while everything on disk stays in document-line coordinates.

use super::document::Document;
use super::highlighter::LogLevel;
use super::log_highlighter::line_level;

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

/// Maps viewer rows to document lines after level filtering and stack trace
/// grouping. While nothing is filtered or grouped it stays in an identity
/// mode that stores no rows at all.
#[derive(Debug, Clone)]
pub struct RowMap {
    rows: Vec<Row>,
    filter: LevelMask,
    prev_level: Option<LogLevel>,
    built_lines: usize,
    identity: bool,
}

impl Default for RowMap {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            filter: LevelMask::ALL,
            prev_level: None,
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

    pub fn rebuild(&mut self, document: &Document) {
        self.rows.clear();
        self.prev_level = None;
        self.built_lines = 0;
        self.identity = self.filter.is_all();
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
        for line in self.built_lines..line_count {
            self.push_line(document, line);
        }
    }

    fn push_line(&mut self, document: &Document, line: usize) {
        let text = document.line_str(line).unwrap_or_default();
        let own = line_level(&text);
        if own.is_some() {
            self.prev_level = own;
        }
        let effective = own.or(self.prev_level);
        let visible = effective.map_or(true, |level| self.filter.contains(level));
        if visible {
            self.rows.push(Row {
                line: line as u32,
                hidden: 0,
                expanded: false,
            });
        }
        self.built_lines = line + 1;
    }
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
}
