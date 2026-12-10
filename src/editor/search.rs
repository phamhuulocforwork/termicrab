//! Regex search over the document buffer. Lines are decoded one at a time, so
//! the whole file is never materialised as a single `String`.

use anyhow::Result;
use regex::Regex;

use super::document::Document;

/// A match inside one decoded line. `start`/`end` are byte offsets into that
/// line's lossy-decoded text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchMatch {
    pub line: usize,
    pub start: usize,
    pub end: usize,
}

/// Compile a user-entered pattern. Exposed separately so callers can surface
/// invalid-regex errors before starting a search.
pub fn compile_regex(pattern: &str) -> Result<Regex> {
    Ok(Regex::new(pattern)?)
}

/// Build a search pattern from plain text or a raw regex.
pub fn compile_search_pattern(query: &str, use_regex: bool) -> Result<Regex> {
    let query = query.trim();
    if query.is_empty() {
        anyhow::bail!("empty search query");
    }
    if use_regex {
        compile_regex(query)
    } else {
        compile_regex(&format!("(?i){}", regex::escape(query)))
    }
}

/// Find up to `cap` matches, line by line, over the decoded byte buffer.
pub fn find_matches(document: &Document, re: &Regex, cap: usize) -> Result<Vec<SearchMatch>> {
    let mut matches = Vec::new();
    if cap == 0 {
        return Ok(matches);
    }

    for line in 0..document.line_count() {
        let Some(text) = document.line_str(line) else {
            continue;
        };
        for hit in re.find_iter(&text) {
            matches.push(SearchMatch {
                line,
                start: hit.start(),
                end: hit.end(),
            });
            if matches.len() >= cap {
                return Ok(matches);
            }
        }
    }

    Ok(matches)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(bytes: &[u8]) -> Document {
        Document::from_bytes("/tmp/app.log", bytes)
    }

    #[test]
    fn regex_match_positions() {
        let document = document(b"alpha error here\nerror at start\nno match\n");
        let re = Regex::new("error").unwrap();

        let matches = find_matches(&document, &re, 100).unwrap();
        assert_eq!(
            matches,
            vec![
                SearchMatch {
                    line: 0,
                    start: 6,
                    end: 11
                },
                SearchMatch {
                    line: 1,
                    start: 0,
                    end: 5
                },
            ]
        );
    }

    #[test]
    fn search_is_case_sensitive_unless_the_pattern_says_otherwise() {
        let document = document(b"Error\nerror\n");

        let sensitive = find_matches(&document, &Regex::new("error").unwrap(), 100).unwrap();
        assert_eq!(sensitive.len(), 1);
        assert_eq!(sensitive[0].line, 1);

        let insensitive =
            find_matches(&document, &Regex::new("(?i)error").unwrap(), 100).unwrap();
        assert_eq!(insensitive.len(), 2);
        assert_eq!(insensitive[0].line, 0);
        assert_eq!(insensitive[1].line, 1);
    }

    #[test]
    fn search_caps_results_at_the_limit() {
        let mut line = String::with_capacity(20_001);
        line.extend(std::iter::repeat_n('x', 20_000));
        line.push('\n');
        let document = document(line.as_bytes());
        let re = Regex::new("x").unwrap();

        let matches = find_matches(&document, &re, 10_000).unwrap();
        assert_eq!(matches.len(), 10_000);
        assert_eq!(matches[0], SearchMatch { line: 0, start: 0, end: 1 });
        assert_eq!(
            matches[9_999],
            SearchMatch {
                line: 0,
                start: 9_999,
                end: 10_000
            }
        );
    }

    #[test]
    fn invalid_regex_returns_error() {
        assert!(compile_regex("[").is_err());
        assert!(compile_regex("(unclosed").is_err());
        assert!(compile_regex("valid.*pattern").is_ok());
    }

    #[test]
    fn literal_search_is_case_insensitive() {
        let document = document(b"Error line\ninfo line\n");
        let re = compile_search_pattern("error", false).unwrap();
        let matches = find_matches(&document, &re, 100).unwrap();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].line, 0);

        let re = compile_search_pattern("INFO", false).unwrap();
        let matches = find_matches(&document, &re, 100).unwrap();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].line, 1);
    }

    #[test]
    fn regex_toggle_uses_raw_pattern() {
        let document = document(b"Error line\ninfo line\n");
        let re = compile_search_pattern("^info", true).unwrap();
        let matches = find_matches(&document, &re, 100).unwrap();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].line, 1);
    }
}
