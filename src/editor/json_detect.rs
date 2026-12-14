//! Find valid JSON object/array fragments within a single log line.

use std::ops::Range;

use serde::de::IgnoredAny;
use serde_json::Deserializer;

/// Skip detection on lines longer than this (bytes in UTF-8).
pub const JSON_MAX_BYTES: usize = 16 * 1024 * 1024;
/// Worst-case cap on `{` / `[` start positions scanned per line.
pub const MAX_CANDIDATES: usize = 256;

/// Byte ranges of valid JSON values in `line` (UTF-8 offsets into `line`).
pub fn find_json_spans(line: &str) -> Vec<Range<usize>> {
    if line.len() > JSON_MAX_BYTES {
        return Vec::new();
    }

    let mut spans = Vec::new();
    let mut candidates = 0usize;
    let bytes = line.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() && candidates < MAX_CANDIDATES {
        let b = bytes[i];
        if b != b'{' && b != b'[' {
            i += 1;
            continue;
        }
        candidates += 1;
        let start = i;
        let slice = &line[start..];
        if let Some(consumed) = try_parse_json_span(slice) {
            if is_acceptable_root(bytes[start], slice, consumed) {
                let end = start + consumed;
                if end <= line.len() && line.is_char_boundary(end) {
                    spans.push(start..end);
                }
                i = end;
                continue;
            }
        }
        i += 1;
    }

    spans
}

fn try_parse_json_span(slice: &str) -> Option<usize> {
    let de = Deserializer::from_str(slice);
    let mut iter = de.into_iter::<IgnoredAny>();
    let _ = iter.next()?;
    let consumed = iter.byte_offset();
    if consumed == 0 || consumed > slice.len() {
        return None;
    }
    Some(consumed)
}

/// Reject empty objects, empty arrays, and single-scalar arrays like `[0]`.
fn is_acceptable_root(open: u8, slice: &str, consumed: usize) -> bool {
    let trimmed = slice[..consumed].trim();
    if open == b'{' {
        return trimmed.len() > 2;
    }
    if open == b'[' {
        if trimmed == "[]" {
            return false;
        }
        let inner = trimmed
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .map(str::trim)
            .unwrap_or("");
        if inner.is_empty() {
            return false;
        }
        // Single scalar element: `[0]`, `["x"]`, `[true]`, `[null]`.
        if !inner.contains(',') {
            let first = inner.chars().next().unwrap_or(' ');
            if first != '{' && first != '[' {
                return false;
            }
        }
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_inside_log_line() {
        let line = r#"2026 ERROR body={"a":1,"b":"x"}"#;
        let spans = find_json_spans(line);
        assert_eq!(spans.len(), 1);
        assert_eq!(&line[spans[0].clone()], r#"{"a":1,"b":"x"}"#);
    }

    #[test]
    fn multiple_spans_per_line() {
        let line = r#"a={"x":1} b=[{"y":2}]"#;
        let spans = find_json_spans(line);
        assert_eq!(spans.len(), 2);
        assert_eq!(&line[spans[0].clone()], r#"{"x":1}"#);
        assert_eq!(&line[spans[1].clone()], r#"[{"y":2}]"#);
    }

    #[test]
    fn rejects_empty_object_and_array() {
        assert!(find_json_spans("prefix {} suffix").is_empty());
        assert!(find_json_spans("[]").is_empty());
    }

    #[test]
    fn rejects_single_scalar_array() {
        assert!(find_json_spans("worker[0]").is_empty());
        assert!(find_json_spans("arr=[42]").is_empty());
    }

    #[test]
    fn accepts_nonempty_array_of_objects() {
        let line = r#"log [{"a":1}]"#;
        let spans = find_json_spans(line);
        assert_eq!(spans.len(), 1);
        assert_eq!(&line[spans[0].clone()], r#"[{"a":1}]"#);
    }

    #[test]
    fn braces_inside_string_do_not_false_positive() {
        let line = r#"msg="not { json" x={"real":1}"#;
        let spans = find_json_spans(line);
        assert_eq!(spans.len(), 1);
        assert_eq!(&line[spans[0].clone()], r#"{"real":1}"#);
    }

    #[test]
    fn unterminated_json_not_reported() {
        assert!(find_json_spans(r#"{"a":1"#).is_empty());
    }

    #[test]
    fn utf8_char_boundaries() {
        let line = "ü={\"é\":1}";
        let spans = find_json_spans(line);
        assert_eq!(spans.len(), 1);
        let slice = &line[spans[0].clone()];
        assert!(std::str::from_utf8(slice.as_bytes()).is_ok());
        assert_eq!(slice, "{\"é\":1}");
    }

    #[test]
    fn long_line_skipped() {
        let line = format!("{{{}", "a".repeat(JSON_MAX_BYTES));
        assert!(find_json_spans(&line).is_empty());
    }

    #[test]
    fn candidate_cap_stops_scanning() {
        let line: String = (0..MAX_CANDIDATES + 50)
            .map(|_| "{")
            .collect::<String>()
            + "\"a\":1}";
        // Many `{` before valid JSON; should not hang.
        let _ = find_json_spans(&line);
    }
}