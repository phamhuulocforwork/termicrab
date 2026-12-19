//! Read-only file viewer core: byte buffer + line index, log highlighting,
//! and regex search over the buffer.

pub mod document;
pub mod highlighter;
pub mod json_detect;
pub mod json_preview;
pub mod log_highlighter;
pub mod log_rows;
pub mod search;

pub use document::{decode_lossy, Document, LineIndex, TailAction, TailUpdate};
pub use highlighter::{HighlightColors, HighlightContext, LineHighlighter, LogLevel};
pub use log_highlighter::{is_stack_frame, line_level, LogHighlighter};
pub use log_rows::{LevelMask, Row, RowMap};
pub use json_detect::{find_json_spans, JSON_MAX_BYTES};
pub use json_preview::{format_json, FoldRange, FormattedJson, JsonToken};
pub use search::{compile_regex, compile_search_pattern, find_matches, SearchMatch};
