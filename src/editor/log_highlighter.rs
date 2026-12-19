//! Log-aware line highlighter: timestamps, severity, key=value fields, JSON,
//! stack frames, ANSI SGR and continuation lines.

use std::ops::Range;
use std::sync::OnceLock;

use gpui_kit::gpui::HighlightStyle;
use regex::Regex;

use super::highlighter::{
    style_for_level, HighlightContext, HighlightColors, LineHighlighter, LogLevel,
};

/// Hand-written log tokenizer. Unit struct: colours come from the
/// `HighlightContext` so the same highlighter follows the active theme.
#[derive(Debug, Default, Clone, Copy)]
pub struct LogHighlighter;

impl LogHighlighter {
    pub fn new() -> Self {
        Self
    }
}

/// Severity token on this line alone (not continuation state from earlier lines).
pub fn line_level(line: &str) -> Option<LogLevel> {
    level_re()
        .find(line)
        .and_then(|hit| level_from_token(hit.as_str()))
}

/// Whether the line looks like a stack frame or trace header. The viewer's
/// row grouping uses this to fold traces; the highlighter colours them too.
pub fn is_stack_frame(line: &str) -> bool {
    stack_re().is_match(line)
}

impl LineHighlighter for LogHighlighter {
    fn highlight(
        &self,
        line: &str,
        ctx: &mut HighlightContext,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let colors = ctx.colors;
        let mut candidates: Vec<Candidate> = Vec::new();

        // Lowest-priority layer: continuation lines inherit the severity of
        // the line before them unless a more specific token wins.
        if let Some(level) = ctx.previous_level.filter(|&l| l != LogLevel::Info) {
            candidates.push(Candidate {
                range: 0..line.len(),
                style: style_for_level(level, &colors),
                priority: 0,
            });
        }

        candidates.extend(ansi_candidates(line, &colors));

        let trimmed = line.trim_start();
        let is_json = trimmed.starts_with('{') || trimmed.starts_with('[');
        if is_json {
            candidates.extend(json_candidates(line, &colors));
        } else {
            for hit in timestamp_re().find_iter(line) {
                candidates.push(Candidate {
                    range: hit.range(),
                    style: HighlightStyle {
                        color: Some(colors.timestamp),
                        ..Default::default()
                    },
                    priority: 3,
                });
            }

            for captures in key_value_re().captures_iter(line) {
                let (Some(key), Some(value)) = (captures.get(1), captures.get(2)) else {
                    continue;
                };
                candidates.push(Candidate {
                    range: key.range(),
                    style: HighlightStyle {
                        color: Some(colors.key),
                        ..Default::default()
                    },
                    priority: 3,
                });
                let value_color = if value.as_str().starts_with('"') {
                    colors.string
                } else if value.as_str().parse::<f64>().is_ok() {
                    colors.number
                } else {
                    colors.string
                };
                candidates.push(Candidate {
                    range: value.range(),
                    style: HighlightStyle {
                        color: Some(value_color),
                        ..Default::default()
                    },
                    priority: 3,
                });
            }

            if let Some(hit) = stack_re().find(line) {
                candidates.push(Candidate {
                    range: hit.range(),
                    style: HighlightStyle {
                        color: Some(colors.stack),
                        ..Default::default()
                    },
                    priority: 4,
                });
            }
        }

        if let Some(hit) = level_re().find(line) {
            if let Some(level) = level_from_token(hit.as_str()) {
                ctx.previous_level = Some(level);
                // Inside JSON, severity words are string values and already
                // carry the string colour; do not paint over the quotes.
                if !is_json && level != LogLevel::Info {
                    candidates.push(Candidate {
                        range: hit.range(),
                        style: style_for_level(level, &colors),
                        priority: 5,
                    });
                }
            }
        }

        select_non_overlapping(candidates)
    }
}

fn timestamp_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(concat!(
            r"(?:[0-9]{4}-[0-9]{2}-[0-9]{2}[T ][0-9]{2}:[0-9]{2}:[0-9]{2}",
            r"(?:[.,][0-9]+)?(?:Z|[+-][0-9]{2}:?[0-9]{2})?)",
            r"|(?:[A-Z][a-z]{2}\s{1,2}[0-9]{1,2}\s+[0-9]{2}:[0-9]{2}:[0-9]{2})",
            r"|(?:^[0-9]{10}(?:\.[0-9]+)?)"
        ))
        .expect("timestamp regex")
    })
}

fn level_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)\b(TRACE|DEBUG|INFO|NOTICE|WARN|WARNING|ERROR|ERR|CRIT|CRITICAL|FATAL|PANIC|SEVERE)\b",
        )
        .expect("level regex")
    })
}

fn key_value_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"\b([A-Za-z_][A-Za-z0-9_.-]*)=("(?:[^"\\]|\\.)*"|[^\s,;]+)"#)
            .expect("key=value regex")
    })
}

fn stack_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(concat!(
            r"(?:^\s*at\s+.*?\([^)]*\))",
            r"|(?:^\s*at\s+\S+:[0-9]+:[0-9]+)",
            r#"|(?:^\s*File\s+"[^"]*",\s*line\s+[0-9]+)"#,
            r"|(?:^\s*Traceback\b)",
            r"|(?:panicked at\s+\S+:[0-9]+:[0-9]+)",
            r"|(?:^\s*goroutine\s+[0-9]+\s+\[[^\]]*\]\s*:)",
            r"|(?:^\s*Caused by:)",
            r"|(?:^\s*[0-9]+:\s)",
            r"|(?:^\s+\S+\.go:[0-9]+)",
            r"|(?:^\s*#[0-9]+\s)"
        ))
        .expect("stack regex")
    })
}

fn json_string_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#""(?:[^"\\]|\\.)*""#).expect("json string regex"))
}

fn json_number_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"-?[0-9]+(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?").expect("json number regex")
    })
}

fn json_keyword_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b(?:true|false|null)\b").expect("json keyword regex"))
}

fn level_from_token(token: &str) -> Option<LogLevel> {
    match token.to_ascii_uppercase().as_str() {
        "TRACE" => Some(LogLevel::Trace),
        "DEBUG" => Some(LogLevel::Debug),
        "INFO" => Some(LogLevel::Info),
        "NOTICE" => Some(LogLevel::Notice),
        "WARN" | "WARNING" => Some(LogLevel::Warn),
        "ERROR" | "ERR" => Some(LogLevel::Error),
        "CRIT" | "CRITICAL" | "FATAL" | "PANIC" | "SEVERE" => Some(LogLevel::Critical),
        _ => None,
    }
}

struct Candidate {
    range: Range<usize>,
    style: HighlightStyle,
    priority: u8,
}

fn select_non_overlapping(mut candidates: Vec<Candidate>) -> Vec<(Range<usize>, HighlightStyle)> {
    candidates.sort_by(|a, b| {
        b.priority
            .cmp(&a.priority)
            .then(a.range.start.cmp(&b.range.start))
            .then((b.range.end - b.range.start).cmp(&(a.range.end - a.range.start)))
    });

    let mut selected: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    for candidate in candidates {
        if candidate.range.start >= candidate.range.end {
            continue;
        }
        let overlaps = selected
            .iter()
            .any(|(range, _)| candidate.range.start < range.end && range.start < candidate.range.end);
        if !overlaps {
            selected.push((candidate.range, candidate.style));
        }
    }
    selected.sort_by_key(|(range, _)| (range.start, range.end));
    selected
}

fn ansi_candidates(line: &str, colors: &HighlightColors) -> Vec<Candidate> {
    let bytes = line.as_bytes();
    let mut candidates = Vec::new();
    let mut style = HighlightStyle::default();
    let mut text_start: Option<usize> = None;
    let mut index = 0;

    while index < bytes.len() {
        if bytes[index] == 0x1b && bytes.get(index + 1) == Some(&b'[') {
            if let Some(start) = text_start.take() {
                if start < index && style != HighlightStyle::default() {
                    candidates.push(Candidate {
                        range: start..index,
                        style,
                        priority: 1,
                    });
                }
            }
            let mut end = index + 2;
            while end < bytes.len() && bytes[end] != b'm' {
                end += 1;
            }
            if end < bytes.len() {
                apply_sgr(&line[index + 2..end], &mut style, colors);
                index = end + 1;
            } else {
                index = bytes.len();
            }
            text_start = Some(index);
        } else {
            if text_start.is_none() {
                text_start = Some(index);
            }
            index += 1;
        }
    }

    if let Some(start) = text_start {
        if start < bytes.len() && style != HighlightStyle::default() {
            candidates.push(Candidate {
                range: start..bytes.len(),
                style,
                priority: 1,
            });
        }
    }

    candidates
}

fn apply_sgr(params: &str, style: &mut HighlightStyle, colors: &HighlightColors) {
    for part in params.split(';') {
        let code = part.trim().parse::<u32>().unwrap_or(0);
        match code {
            0 => *style = HighlightStyle::default(),
            1 => style.font_weight = Some(gpui_kit::gpui::FontWeight::BOLD),
            2 => style.fade_out = Some(0.55),
            22 => {
                style.font_weight = None;
                style.fade_out = None;
            }
            30..=37 => style.color = Some(colors.ansi[(code - 30) as usize]),
            39 => style.color = None,
            40..=47 => style.background_color = Some(colors.ansi[(code - 40) as usize]),
            49 => style.background_color = None,
            90..=97 => style.color = Some(colors.ansi[(code - 90) as usize]),
            _ => {}
        }
    }
}

fn json_candidates(line: &str, colors: &HighlightColors) -> Vec<Candidate> {
    let mut candidates = Vec::new();
    let string_ranges: Vec<Range<usize>> = json_string_re()
        .find_iter(line)
        .map(|m| m.range())
        .collect();

    for range in &string_ranges {
        let rest = &line[range.end..];
        let is_key = rest.trim_start().starts_with(':');
        candidates.push(Candidate {
            range: range.clone(),
            style: HighlightStyle {
                color: Some(if is_key { colors.key } else { colors.string }),
                ..Default::default()
            },
            priority: 3,
        });
    }

    for m in json_number_re().find_iter(line) {
        if string_ranges
            .iter()
            .any(|range| range.start <= m.start() && m.end() <= range.end)
        {
            continue;
        }
        candidates.push(Candidate {
            range: m.range(),
            style: HighlightStyle {
                color: Some(colors.number),
                ..Default::default()
            },
            priority: 3,
        });
    }

    for m in json_keyword_re().find_iter(line) {
        if string_ranges
            .iter()
            .any(|range| range.start <= m.start() && m.end() <= range.end)
        {
            continue;
        }
        candidates.push(Candidate {
            range: m.range(),
            style: HighlightStyle {
                color: Some(colors.boolean),
                ..Default::default()
            },
            priority: 3,
        });
    }

    candidates
}

#[cfg(test)]
mod tests {
    use super::*;

    fn color_covering(
        spans: &[(Range<usize>, HighlightStyle)],
        line: &str,
        needle: &str,
    ) -> Option<HighlightStyle> {
        let start = line.find(needle)?;
        let end = start + needle.len();
        spans
            .iter()
            .find(|(range, _)| range.start <= start && end <= range.end)
            .map(|(_, style)| *style)
    }

    #[test]
    fn iso_and_syslog_timestamps() {
        let highlighter = LogHighlighter::new();
        let colors = HighlightColors::default();

        let iso = "2026-12-04T10:11:12.123Z INFO hello";
        let mut ctx = HighlightContext::default();
        let spans = highlighter.highlight(iso, &mut ctx);
        assert_eq!(
            color_covering(&spans, iso, "2026-12-04T10:11:12.123Z")
                .and_then(|style| style.color),
            Some(colors.timestamp)
        );

        let syslog = "Dec  4 10:11:12 host app: WARN x";
        let mut ctx = HighlightContext::default();
        let spans = highlighter.highlight(syslog, &mut ctx);
        assert_eq!(
            color_covering(&spans, syslog, "Dec  4 10:11:12").and_then(|style| style.color),
            Some(colors.timestamp)
        );
    }

    #[test]
    fn every_level_is_colored() {
        let highlighter = LogHighlighter::new();
        let colors = HighlightColors::default();

        let cases = [
            ("TRACE", colors.trace),
            ("DEBUG", colors.debug),
            ("NOTICE", colors.info),
            ("WARN", colors.warning),
            ("WARNING", colors.warning),
            ("ERROR", colors.error),
            ("ERR", colors.error),
            ("CRIT", colors.error),
            ("CRITICAL", colors.error),
            ("FATAL", colors.error),
            ("PANIC", colors.error),
            ("SEVERE", colors.error),
        ];

        for (token, expected) in cases {
            let line = format!("2026-12-04 10:11:12 {token} message");
            let mut ctx = HighlightContext::default();
            let spans = highlighter.highlight(&line, &mut ctx);
            assert_eq!(
                color_covering(&spans, &line, token).and_then(|style| style.color),
                Some(expected),
                "level {token}"
            );
        }
    }

    #[test]
    fn info_level_is_not_colored() {
        let highlighter = LogHighlighter::new();
        let line = "2026-12-04 10:11:12 INFO ready";
        let mut ctx = HighlightContext::default();
        let spans = highlighter.highlight(line, &mut ctx);
        assert!(
            color_covering(&spans, line, "INFO").is_none(),
            "INFO token should stay default text color"
        );
    }

    #[test]
    fn error_level_is_bold() {
        let highlighter = LogHighlighter::new();
        let line = "2026-12-04 10:11:12 ERROR failed";
        let mut ctx = HighlightContext::default();
        let spans = highlighter.highlight(line, &mut ctx);
        let style = color_covering(&spans, line, "ERROR").expect("level span");
        assert_eq!(style.font_weight, Some(gpui_kit::gpui::FontWeight::BOLD));
    }

    #[test]
    fn key_value_and_quoted_values() {
        let highlighter = LogHighlighter::new();
        let colors = HighlightColors::default();
        let line = r#"2026-12-04 10:11:12 INFO trace_id="abc 123" span_id=42 msg=hello"#;
        let mut ctx = HighlightContext::default();
        let spans = highlighter.highlight(line, &mut ctx);

        assert_eq!(
            color_covering(&spans, line, "trace_id").and_then(|style| style.color),
            Some(colors.key)
        );
        assert_eq!(
            color_covering(&spans, line, "\"abc 123\"").and_then(|style| style.color),
            Some(colors.string)
        );
        assert_eq!(
            color_covering(&spans, line, "span_id").and_then(|style| style.color),
            Some(colors.key)
        );
        assert_eq!(
            color_covering(&spans, line, "42").and_then(|style| style.color),
            Some(colors.number)
        );
    }

    #[test]
    fn json_line_is_tokenized() {
        let highlighter = LogHighlighter::new();
        let colors = HighlightColors::default();
        let line = r#"{"level":"ERROR","msg":"boom","ok":true,"n":42}"#;
        let mut ctx = HighlightContext::default();
        let spans = highlighter.highlight(line, &mut ctx);

        assert_eq!(
            color_covering(&spans, line, "\"level\"").and_then(|style| style.color),
            Some(colors.key)
        );
        assert_eq!(
            color_covering(&spans, line, "\"ERROR\"").and_then(|style| style.color),
            Some(colors.string)
        );
        assert_eq!(
            color_covering(&spans, line, "true").and_then(|style| style.color),
            Some(colors.boolean)
        );
        assert_eq!(
            color_covering(&spans, line, "42").and_then(|style| style.color),
            Some(colors.number)
        );
    }

    #[test]
    fn stack_frames_are_highlighted() {
        let highlighter = LogHighlighter::new();
        let colors = HighlightColors::default();

        for line in [
            "    at com.example.Foo.bar(Foo.java:42)",
            r#"  File "/app/x.py", line 3, in <module>"#,
            "thread 'main' panicked at src/main.rs:1:2:",
            "goroutine 1 [running]:",
            "    at Object.<anonymous> (/app/index.js:1:2)",
            "Caused by: java.lang.IllegalStateException",
            "Traceback (most recent call last):",
        ] {
            let mut ctx = HighlightContext::default();
            let spans = highlighter.highlight(line, &mut ctx);
            assert!(
                spans
                    .iter()
                    .any(|(_, style)| style.color == Some(colors.stack)),
                "stack frame not highlighted: {line:?}"
            );
        }
    }

    #[test]
    fn ansi_sgr_is_applied() {
        let highlighter = LogHighlighter::new();
        let colors = HighlightColors::default();
        let line = "\x1b[31mred words\x1b[0m plain";
        let mut ctx = HighlightContext::default();
        let spans = highlighter.highlight(line, &mut ctx);

        assert_eq!(
            color_covering(&spans, line, "red words").and_then(|style| style.color),
            Some(colors.ansi[1])
        );
    }

    #[test]
    fn continuation_inherits_previous_level() {
        let highlighter = LogHighlighter::new();
        let colors = HighlightColors::default();
        let mut ctx = HighlightContext::default();

        highlighter.highlight("2026-12-04 10:11:12 ERROR boom", &mut ctx);
        assert_eq!(ctx.previous_level, Some(LogLevel::Error));

        let line = "  continued detail here";
        let spans = highlighter.highlight(line, &mut ctx);
        assert_eq!(
            color_covering(&spans, line, line).and_then(|style| style.color),
            Some(colors.error)
        );
    }

    #[test]
    fn spans_never_overlap() {
        let highlighter = LogHighlighter::new();
        let line = r#"2026-12-04T10:11:12.123Z ERROR request_id="abc" status=500"#;
        let mut ctx = HighlightContext::default();
        let mut spans = highlighter.highlight(line, &mut ctx);
        spans.sort_by_key(|(range, _)| range.start);

        for pair in spans.windows(2) {
            assert!(pair[0].0.end <= pair[1].0.start, "overlapping spans: {pair:?}");
        }
    }

    #[test]
    fn line_level_reads_severity_on_the_line() {
        assert_eq!(
            super::line_level("2026-01-01 INFO ready"),
            Some(LogLevel::Info)
        );
        assert_eq!(
            super::line_level("2026-01-01 WARN disk full"),
            Some(LogLevel::Warn)
        );
        assert_eq!(
            super::line_level("2026-01-01 ERROR boom"),
            Some(LogLevel::Error)
        );
        assert_eq!(super::line_level("no level here"), None);
    }
}
