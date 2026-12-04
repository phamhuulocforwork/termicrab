//! Byte-buffer document with a line index, range loading and tail polling.

use anyhow::{bail, Result};
use tokio_util::sync::CancellationToken;

use crate::ssh::sftp::{SftpClient, TransferProgress};

/// Read files in 1 MB ranges.
pub const READ_RANGE: usize = 1024 * 1024;
/// Hard cap on the in-memory window.
pub const MAX_MEMORY: u64 = 256 * 1024 * 1024;
/// For larger files only the last 64 MB are kept.
pub const TAIL_WINDOW: u64 = 64 * 1024 * 1024;
/// Number of SFTP handles reading ranges concurrently.
pub const LOAD_CONCURRENCY: usize = 6;

/// Byte offset of the start of every line, plus the widest line seen so far.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LineIndex {
    pub offsets: Vec<u64>,
    pub longest_line: usize,
    pub longest_line_len: usize,
}

impl LineIndex {
    /// Append `bytes`, which start at absolute file offset `base`. The first
    /// call establishes line 0; later calls may begin in the middle of a line.
    pub fn append(&mut self, base: u64, bytes: &[u8]) {
        if self.offsets.is_empty() {
            self.offsets.push(base);
        }

        let mut line_start = *self.offsets.last().expect("line index seeded");
        for (index, byte) in bytes.iter().enumerate() {
            if *byte != b'\n' {
                continue;
            }
            let newline = base + index as u64;
            let line_len = newline.saturating_sub(line_start) as usize;
            if line_len > self.longest_line_len {
                self.longest_line_len = line_len;
                self.longest_line = self.offsets.len() - 1;
            }
            self.offsets.push(newline + 1);
            line_start = newline + 1;
        }

        // The final (possibly incomplete) line can still grow across chunks.
        let end = base + bytes.len() as u64;
        if end > line_start {
            let line_len = (end - line_start) as usize;
            if line_len > self.longest_line_len {
                self.longest_line_len = line_len;
                self.longest_line = self.offsets.len() - 1;
            }
        }
    }

    pub fn line_count(&self) -> usize {
        self.offsets.len()
    }

    /// Byte range `[start, end)` of `line` content, excluding the trailing
    /// newline. The last line ends at `total_len` when the file has no final
    /// newline.
    pub fn line_range(&self, line: usize, total_len: u64) -> Option<(u64, u64)> {
        let start = *self.offsets.get(line)?;
        let end = match self.offsets.get(line + 1) {
            Some(next) => next.saturating_sub(1),
            None => total_len,
        }
        .max(start);
        Some((start, end))
    }
}

/// Lossy decode of one line's bytes. Kept per line so one invalid byte cannot
/// poison the whole document.
pub fn decode_lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// What the tail watcher should do after a metadata poll.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TailAction {
    /// Read `len` bytes starting at absolute offset `offset`.
    Read { offset: u64, len: usize },
    /// The file shrank (truncate or rotation): reopen by path from offset 0.
    Reload,
}

/// Result of applying the tail plan to a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TailUpdate {
    None,
    Appended { bytes: usize },
    Reloaded { bytes: usize },
}

/// Pure tail decision: compare how much we already buffered with the new file
/// length. Returns `None` when nothing changed.
pub fn plan_tail_action(buffered_end: u64, new_len: u64) -> Option<TailAction> {
    if new_len < buffered_end {
        Some(TailAction::Reload)
    } else if new_len > buffered_end {
        Some(TailAction::Read {
            offset: buffered_end,
            len: (new_len - buffered_end) as usize,
        })
    } else {
        None
    }
}

/// Read-only document window. `buffer` always starts at `base_offset`; for
/// normal files `base_offset` is 0, for the tail-only mode of a >256 MB file
/// it is `file_len - 64 MB`.
#[derive(Debug, Default, Clone)]
pub struct Document {
    pub buffer: Vec<u8>,
    pub index: LineIndex,
    pub path: String,
    pub follow: bool,
    pub truncated_view: bool,
    pub base_offset: u64,
    pub total_len: u64,
}

impl Document {
    pub fn new(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            ..Default::default()
        }
    }

    pub fn from_bytes(path: impl Into<String>, bytes: &[u8]) -> Self {
        let mut document = Self::new(path);
        document.append_chunk(0, bytes);
        document
    }

    /// Load a file through the SFTP client. Files above [`MAX_MEMORY`] load
    /// only their last [`TAIL_WINDOW`] bytes and set `truncated_view`.
    pub async fn load<P>(
        client: &SftpClient,
        path: &str,
        progress: P,
        cancel: CancellationToken,
    ) -> Result<Self>
    where
        P: Fn(TransferProgress),
    {
        let metadata = client.metadata(path).await?;
        let (start, window, truncated) = if metadata.len > MAX_MEMORY {
            (
                metadata.len.saturating_sub(TAIL_WINDOW),
                TAIL_WINDOW.min(metadata.len),
                true,
            )
        } else {
            (0, metadata.len, false)
        };

        let mut document = Self {
            path: path.to_string(),
            truncated_view: truncated,
            base_offset: start,
            total_len: metadata.len,
            ..Default::default()
        };

        let ranges = ranges_for(start, window);
        if ranges.is_empty() {
            progress(TransferProgress { done: 0, total: window });
            return Ok(document);
        }
        if cancel.is_cancelled() {
            bail!("load cancelled");
        }

        let chunks = client
            .read_ranges_parallel(path, &ranges, LOAD_CONCURRENCY)
            .await?;

        for ((offset, _), bytes) in ranges.iter().zip(chunks) {
            if cancel.is_cancelled() {
                bail!("load cancelled");
            }
            document.append_chunk(*offset, &bytes);
            progress(TransferProgress {
                done: document.buffer.len() as u64,
                total: window,
            });
        }

        Ok(document)
    }

    /// Append bytes that start at absolute file offset `offset`, which must be
    /// exactly [`Self::buffered_end`].
    pub fn append_chunk(&mut self, offset: u64, bytes: &[u8]) {
        debug_assert_eq!(offset, self.buffered_end());
        self.index.append(offset, bytes);
        self.buffer.extend_from_slice(bytes);
        self.total_len = self.total_len.max(self.buffered_end());
    }

    pub fn buffered_end(&self) -> u64 {
        self.base_offset + self.buffer.len() as u64
    }

    pub fn line_count(&self) -> usize {
        self.index.line_count()
    }

    pub fn line_bytes(&self, line: usize) -> Option<&[u8]> {
        let window_end = self.buffered_end();
        let (start, end) = self.index.line_range(line, window_end)?;
        if start < self.base_offset || end > window_end || start > end {
            return None;
        }
        let start = (start - self.base_offset) as usize;
        let end = (end - self.base_offset) as usize;
        self.buffer.get(start..end)
    }

    pub fn line_str(&self, line: usize) -> Option<String> {
        self.line_bytes(line).map(decode_lossy)
    }

    pub fn plan_tail(&self, new_len: u64) -> Option<TailAction> {
        plan_tail_action(self.buffered_end(), new_len)
    }

    /// Poll metadata once. Larger files get the appended range; a smaller
    /// length (truncate or rotation) reloads the path from offset 0.
    pub async fn poll_tail(&mut self, client: &SftpClient) -> Result<TailUpdate> {
        let metadata = client.metadata(&self.path).await?;
        match plan_tail_action(self.buffered_end(), metadata.len) {
            None => Ok(TailUpdate::None),
            Some(TailAction::Reload) => {
                let follow = self.follow;
                let mut reloaded =
                    Self::load(client, &self.path, |_| {}, CancellationToken::new()).await?;
                reloaded.follow = follow;
                let bytes = reloaded.buffer.len();
                *self = reloaded;
                Ok(TailUpdate::Reloaded { bytes })
            }
            Some(TailAction::Read { offset, len }) => {
                let ranges = ranges_for(offset, len as u64);
                let chunks = client
                    .read_ranges_parallel(&self.path, &ranges, LOAD_CONCURRENCY)
                    .await?;
                for ((range_offset, _), bytes) in ranges.iter().zip(chunks) {
                    self.append_chunk(*range_offset, &bytes);
                }
                self.total_len = metadata.len;
                Ok(TailUpdate::Appended {
                    bytes: self.buffer.len(),
                })
            }
        }
    }
}

pub(crate) fn ranges_for(start: u64, len: u64) -> Vec<(u64, usize)> {
    let mut ranges = Vec::new();
    let end = start.saturating_add(len);
    let mut offset = start;
    while offset < end {
        let take = (end - offset).min(READ_RANGE as u64) as usize;
        ranges.push((offset, take));
        offset += take as u64;
    }
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_index_tracks_offsets_and_longest_line() {
        let mut index = LineIndex::default();
        index.append(0, b"abc\nlonger line\nxy");

        assert_eq!(index.offsets, vec![0, 4, 16]);
        assert_eq!(index.line_count(), 3);
        assert_eq!(index.longest_line, 1);
        assert_eq!(index.longest_line_len, 11);
        assert_eq!(index.line_range(0, 18), Some((0, 3)));
        assert_eq!(index.line_range(1, 18), Some((4, 15)));
        assert_eq!(index.line_range(2, 18), Some((16, 18)));
        assert_eq!(index.line_range(3, 18), None);
    }

    #[test]
    fn line_range_handles_last_line_without_newline() {
        let mut index = LineIndex::default();
        index.append(0, b"a\nbc");

        assert_eq!(index.offsets, vec![0, 2]);
        assert_eq!(index.line_range(0, 4), Some((0, 1)));
        assert_eq!(index.line_range(1, 4), Some((2, 4)));
        assert_eq!(index.line_range(2, 4), None);
    }

    #[test]
    fn append_updates_longest_line_only_increases() {
        let mut index = LineIndex::default();
        index.append(0, b"short\nabcdef");
        assert_eq!((index.longest_line, index.longest_line_len), (1, 6));

        // Continue line 1 across the chunk boundary: it grows to 8 bytes.
        index.append(12, b"gh\nxxxxxx");
        assert_eq!(index.offsets, vec![0, 6, 15]);
        assert_eq!((index.longest_line, index.longest_line_len), (1, 8));

        // A shorter later line must not shrink the tracked maximum.
        index.append(21, b"\n");
        assert_eq!((index.longest_line, index.longest_line_len), (1, 8));
    }

    #[test]
    fn invalid_utf8_is_lossy_per_line() {
        let bytes = b"ok\n\xff\xfe\nend";
        let document = Document::from_bytes("/tmp/app.log", bytes);

        assert_eq!(document.line_count(), 3);
        assert_eq!(document.line_str(0).as_deref(), Some("ok"));
        assert_eq!(
            document.line_str(1).as_deref(),
            Some("\u{FFFD}\u{FFFD}")
        );
        assert_eq!(document.line_str(2).as_deref(), Some("end"));
        assert_eq!(decode_lossy(b"\xff"), "\u{FFFD}");
    }

    #[test]
    fn tail_poll_reloads_from_zero_after_shrink() {
        let mut buffered = 0u64;
        let mut actions = Vec::new();

        for new_len in [100u64, 150, 40] {
            if let Some(action) = plan_tail_action(buffered, new_len) {
                buffered = match action {
                    TailAction::Read { offset, len } => offset + len as u64,
                    TailAction::Reload => 0,
                };
                actions.push(action);
            }
        }

        assert_eq!(
            actions,
            vec![
                TailAction::Read {
                    offset: 0,
                    len: 100
                },
                TailAction::Read {
                    offset: 100,
                    len: 50
                },
                TailAction::Reload,
            ]
        );
        assert_eq!(buffered, 0);
        assert_eq!(plan_tail_action(150, 150), None);
    }
}
