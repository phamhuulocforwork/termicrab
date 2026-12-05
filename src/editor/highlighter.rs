//! Pluggable per-line highlighter interface shared by the viewer and the log
//! tokenizer.

use std::ops::Range;

use gpui_kit::gpui::{hsla, HighlightStyle, Hsla};

/// Severity carried from one log line to the next so continuation lines and
/// stack frames can inherit the colour of the line that introduced them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Trace,
    Debug,
    Info,
    Notice,
    Warn,
    Error,
    Critical,
}

impl LogLevel {
    pub fn is_error(self) -> bool {
        matches!(self, LogLevel::Error | LogLevel::Critical)
    }
}

/// Theme-derived colour map used by the log highlighter. Defaults are the
/// dark-theme values; the view can replace individual entries from
/// `gpui_component`'s theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HighlightColors {
    pub error: Hsla,
    pub warning: Hsla,
    pub info: Hsla,
    pub debug: Hsla,
    pub trace: Hsla,
    pub timestamp: Hsla,
    pub key: Hsla,
    pub string: Hsla,
    pub number: Hsla,
    pub boolean: Hsla,
    pub stack: Hsla,
    pub text: Hsla,
    /// Standard ANSI order: black, red, green, yellow, blue, magenta, cyan,
    /// white.
    pub ansi: [Hsla; 8],
}

impl Default for HighlightColors {
    fn default() -> Self {
        Self {
            error: hsla(0.0, 0.75, 0.58, 1.0),
            warning: hsla(0.10, 0.85, 0.55, 1.0),
            info: hsla(0.55, 0.15, 0.78, 1.0),
            debug: hsla(0.58, 0.10, 0.62, 1.0),
            trace: hsla(0.58, 0.08, 0.52, 1.0),
            timestamp: hsla(0.55, 0.10, 0.55, 1.0),
            key: hsla(0.55, 0.55, 0.68, 1.0),
            string: hsla(0.33, 0.50, 0.60, 1.0),
            number: hsla(0.08, 0.65, 0.62, 1.0),
            boolean: hsla(0.80, 0.55, 0.68, 1.0),
            stack: hsla(0.0, 0.45, 0.64, 1.0),
            text: hsla(0.0, 0.0, 0.82, 1.0),
            ansi: [
                hsla(0.0, 0.0, 0.20, 1.0),
                hsla(0.0, 0.75, 0.58, 1.0),
                hsla(0.33, 0.60, 0.48, 1.0),
                hsla(0.13, 0.80, 0.55, 1.0),
                hsla(0.60, 0.65, 0.60, 1.0),
                hsla(0.83, 0.60, 0.62, 1.0),
                hsla(0.50, 0.60, 0.55, 1.0),
                hsla(0.0, 0.0, 0.90, 1.0),
            ],
        }
    }
}

/// Per-document highlighting state. `previous_level` is updated by the
/// highlighter after each line; the colour map normally comes from the theme.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HighlightContext {
    pub previous_level: Option<LogLevel>,
    pub colors: HighlightColors,
}

/// A pluggable highlighter for a single decoded line. Returned ranges are byte
/// ranges into `line` and must not overlap the previously returned ranges.
pub trait LineHighlighter: Send + Sync + 'static {
    fn highlight(
        &self,
        line: &str,
        ctx: &mut HighlightContext,
    ) -> Vec<(Range<usize>, gpui_kit::gpui::HighlightStyle)>;
}

/// Style applied to a severity token and inherited by its continuation lines.
pub fn style_for_level(level: LogLevel, colors: &HighlightColors) -> HighlightStyle {
    match level {
        LogLevel::Trace => HighlightStyle {
            color: Some(colors.trace),
            fade_out: Some(0.55),
            ..Default::default()
        },
        LogLevel::Debug => HighlightStyle {
            color: Some(colors.debug),
            fade_out: Some(0.35),
            ..Default::default()
        },
        LogLevel::Info | LogLevel::Notice => HighlightStyle {
            color: Some(colors.info),
            ..Default::default()
        },
        LogLevel::Warn => HighlightStyle {
            color: Some(colors.warning),
            ..Default::default()
        },
        LogLevel::Error | LogLevel::Critical => HighlightStyle {
            color: Some(colors.error),
            font_weight: Some(gpui_kit::gpui::FontWeight::BOLD),
            ..Default::default()
        },
    }
}
