//! Custom GPUI element that paints the alacritty grid.

use std::sync::Arc;

use alacritty_terminal::{
    index::{Column, Line, Point},
    sync::FairMutex,
    term::{Term, cell::Flags},
    vte::ansi::{CursorShape, NamedColor},
};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::gpui::{
    App, Bounds, Element, Entity, FocusHandle, GlobalElementId, Hsla, InspectorElementId,
    LayoutId, Pixels, SharedString, ShapedLine, StrikethroughStyle, Style, TextRun, UnderlineStyle,
    Window, fill, font, point, px, relative, rgb,
};

use super::{EventProxy, palette};

/// Terminal font. Must be monospace: the grid assumes every cell is the same
/// width, and a proportional font drifts the cursor away from typed text.
pub const TERMINAL_FONT_FAMILY: &str = "FiraCode Nerd Font Mono";

/// Terminal cell font size, in logical pixels.
pub const TERMINAL_FONT_SIZE: f32 = 13.0;

/// Map an alacritty grid point to a screen row, accounting for scrollback.
///
/// `Line(0)` is the top visible row when not scrolled back; scrollback lines
/// are negative.
pub(crate) fn screen_row(point: Point, display_offset: usize) -> usize {
    (point.line.0 + display_offset as i32).max(0) as usize
}

/// Shape `text` with the terminal font so the grid and the painted glyphs
/// measure the same face.
fn shape_terminal_sample(window: &Window, text: &str) -> ShapedLine {
    let run = TextRun {
        len: text.len(),
        font: font(TERMINAL_FONT_FAMILY),
        color: Hsla::default(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window.text_system().shape_line(
        SharedString::from(text.to_string()),
        px(TERMINAL_FONT_SIZE),
        &[run],
        None,
    )
}

/// Cell size derived from the terminal font.
///
/// Width comes from ten monospace glyphs averaged to reduce rounding error;
/// height is the face's ascent + descent, not the UI line height.
pub fn cell_size(window: &mut Window, _cx: &mut App) -> (Pixels, Pixels) {
    static WARNED: std::sync::Once = std::sync::Once::new();

    let wide = shape_terminal_sample(window, "MMMMMMMMMM");
    let cell_width = (wide.width / 10.0).max(px(1.));
    let line_height = (wide.ascent + wide.descent).max(px(1.));

    let narrow = shape_terminal_sample(window, "iiiiiiiiii");
    if (narrow.width - wide.width).abs() > px(0.5) {
        WARNED.call_once(|| {
            log::warn!(
                "terminal font {TERMINAL_FONT_FAMILY:?} is not monospace; \
                 the cursor and grid may drift. Install the font or change \
                 TERMINAL_FONT_FAMILY."
            );
        });
    }

    (cell_width, line_height)
}

#[derive(Clone)]
struct CellView {
    c: char,
    fg: gpui_kit::gpui::Rgba,
    bg: gpui_kit::gpui::Rgba,
    flags: Flags,
    zero_width: bool,
}

/// Style shared by every cell in a shaped text run.
#[derive(Clone, Copy, Debug, PartialEq)]
struct RunStyle {
    fg: gpui_kit::gpui::Rgba,
    underlined: bool,
    strikethrough: bool,
}

/// A contiguous group of cells with one style, painted at an explicit column.
#[derive(Clone, Debug, PartialEq)]
struct GlyphRun {
    /// First grid column covered by the run.
    column: usize,
    /// Text of the run, with interior spaces preserved.
    text: String,
    style: RunStyle,
}

/// Group a row of cells into `(column, text, style)` runs.
///
/// Adjacent cells join a run only when they share a style and are contiguous
/// in columns, so styled runs keep their true horizontal origin instead of
/// being packed to the left. Ordinary spaces are kept so words stay separated.
fn glyph_runs(row: &[Option<CellView>]) -> Vec<GlyphRun> {
    let mut runs: Vec<GlyphRun> = Vec::new();
    // First column after the most recently seen cell. The wide spacer column
    // is absent from `row`, so a cell after a wide char lands past this and
    // starts a fresh run at its true column.
    let mut end_column = 0;
    for (column, slot) in row.iter().enumerate() {
        let Some(cell) = slot else {
            continue;
        };
        let style = RunStyle {
            fg: cell.fg,
            underlined: cell.flags.intersects(Flags::ALL_UNDERLINES),
            strikethrough: cell.flags.contains(Flags::STRIKEOUT),
        };
        if let Some(run) = runs.last_mut() {
            if run.style == style && end_column == column {
                run.text.push(cell.c);
                end_column = column + 1;
                continue;
            }
        }
        runs.push(GlyphRun {
            column,
            text: cell.c.to_string(),
            style,
        });
        end_column = column + 1;
    }
    runs
}

pub struct TerminalElement<V: 'static> {
    pub term: Arc<FairMutex<Term<EventProxy>>>,
    pub focus: FocusHandle,
    pub view: Entity<V>,
    /// Whether the blink cycle currently shows the cursor.
    pub cursor_visible: bool,
}

impl<V: 'static + gpui_kit::gpui::EntityInputHandler> Element for TerminalElement<V> {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<gpui_kit::gpui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.handle_input(
            &self.focus,
            gpui_kit::gpui::ElementInputHandler::new(bounds, self.view.clone()),
            cx,
        );

        let term = self.term.lock();
        let content = term.renderable_content();
        let (cell_width, line_height) = cell_size(window, cx);
        let cell_w = f32::from(cell_width);
        let line_h = f32::from(line_height);
        let cols = ((f32::from(bounds.size.width) / cell_w).max(1.0)) as usize;
        let rows = ((f32::from(bounds.size.height) / line_h).max(1.0)) as usize;

        // Follow the app theme for the colours programs leave at their
        // defaults; the ANSI palette itself stays as configured.
        let (dark, theme_bg, theme_fg) = {
            let theme = cx.theme();
            (theme.is_dark(), theme.background, theme.foreground)
        };
        let default_bg = if dark {
            palette::resolve(
                alacritty_terminal::vte::ansi::Color::Named(NamedColor::Background),
                content.colors,
            )
        } else {
            theme_bg.into()
        };
        let selection_color = palette::resolve(alacritty_terminal::vte::ansi::Color::Named(NamedColor::Blue), content.colors);
        let cursor_color = palette::resolve(alacritty_terminal::vte::ansi::Color::Named(NamedColor::Cursor), content.colors);

        // Snapshot visible cells so text can be shaped without holding the lock.
        let mut grid: Vec<Vec<Option<CellView>>> = vec![vec![None; cols]; rows];
        for indexed in content.display_iter {
            let row = screen_row(indexed.point, content.display_offset);
            let col = indexed.point.column.0;
            if row >= rows || col >= cols {
                continue;
            }
            let mut flags = indexed.cell.flags;
            if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let c = indexed.cell.c;
            // Keep ordinary spaces: they separate words and preserve the
            // column of styled runs. Only blank spacer/control cells skip.
            if c == '\0' || flags.contains(Flags::HIDDEN) {
                continue;
            }
            let (mut fg, mut bg) = (
                if !dark
                    && matches!(
                        indexed.cell.fg,
                        alacritty_terminal::vte::ansi::Color::Named(NamedColor::Foreground)
                    )
                {
                    theme_fg.into()
                } else {
                    palette::resolve(indexed.cell.fg, content.colors)
                },
                if !dark
                    && matches!(
                        indexed.cell.bg,
                        alacritty_terminal::vte::ansi::Color::Named(NamedColor::Background)
                    )
                {
                    theme_bg.into()
                } else {
                    palette::resolve(indexed.cell.bg, content.colors)
                },
            );
            if flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
                flags.remove(Flags::INVERSE);
            }
            grid[row][col] = Some(CellView {
                c,
                fg,
                bg,
                flags,
                zero_width: indexed.cell.zerowidth().is_some(),
            });
        }

        // Backgrounds and selection.
        for (row, grid_row) in grid.iter().enumerate() {
            let mut col = 0;
            while col < cols {
                let grid_point = Point::new(
                    Line(row as i32 - content.display_offset as i32),
                    Column(col),
                );
                let selected = content
                    .selection
                    .map(|s| s.contains(grid_point))
                    .unwrap_or(false);
                let bg = if selected {
                    Some(selection_color)
                } else {
                    grid_row[col]
                        .as_ref()
                        .filter(|c| !c.zero_width && c.bg != default_bg)
                        .map(|c| c.bg)
                };
                if let Some(bg) = bg {
                    let start = col;
                    while col + 1 < cols {
                        let next_point = Point::new(grid_point.line, Column(col + 1));
                        let next_selected = content
                            .selection
                            .map(|s| s.contains(next_point))
                            .unwrap_or(false);
                        let next_bg = if next_selected {
                            Some(selection_color)
                        } else {
                            grid_row[col + 1]
                                .as_ref()
                                .filter(|c| !c.zero_width && c.bg != default_bg)
                                .map(|c| c.bg)
                        };
                        if next_bg != Some(bg) {
                            break;
                        }
                        col += 1;
                    }
                    let rect = Bounds {
                        origin: point(
                            bounds.origin.x + px(start as f32 * cell_w),
                            bounds.origin.y + px(row as f32 * line_h),
                        ),
                        size: gpui_kit::gpui::size(px((col - start + 1) as f32 * cell_w), line_height),
                    };
                    window.paint_quad(fill(rect, bg));
                }
                col += 1;
            }
        }

        // Cursor, before glyphs.
        if self.cursor_visible
            && content
                .mode
                .contains(alacritty_terminal::term::TermMode::SHOW_CURSOR)
        {
            let crow = screen_row(content.cursor.point, content.display_offset);
            let ccol = content.cursor.point.column.0;
            if crow < rows && ccol < cols {
                let width = if content.cursor.shape == CursorShape::Beam {
                    px(2.)
                } else {
                    cell_width
                };
                let height = if content.cursor.shape == CursorShape::Underline {
                    px(2.)
                } else {
                    line_height
                };
                let y = bounds.origin.y + px(crow as f32 * line_h)
                    + if content.cursor.shape == CursorShape::Underline {
                        line_height - px(2.)
                    } else {
                        px(0.)
                    };
                window.paint_quad(fill(
                    Bounds {
                        origin: point(bounds.origin.x + px(ccol as f32 * cell_w), y),
                        size: gpui_kit::gpui::size(width, height),
                    },
                    gpui_kit::gpui::Hsla::from(cursor_color).alpha(0.65),
                ));
            }
        }

        // Glyphs, grouped into runs with identical style. Each run is painted
        // at its own column so styled spans and spaces keep their position.
        let terminal_font = font(TERMINAL_FONT_FAMILY);
        let font_size = px(TERMINAL_FONT_SIZE);
        for (row, grid_row) in grid.iter().enumerate() {
            for run in glyph_runs(grid_row) {
                // Nothing to draw for runs made only of blanks; their
                // backgrounds were already painted above.
                if run.text.chars().all(|c| c == ' ') {
                    continue;
                }
                let fg = gpui_kit::gpui::Hsla::from(run.style.fg);
                let underline = run.style.underlined.then(|| UnderlineStyle {
                    thickness: px(1.),
                    color: Some(fg),
                    wavy: false,
                });
                let strikethrough = run.style.strikethrough.then(|| StrikethroughStyle {
                    thickness: px(1.),
                    color: Some(fg),
                });
                let text = TextRun {
                    len: run.text.len(),
                    font: terminal_font.clone(),
                    color: fg,
                    background_color: None,
                    underline,
                    strikethrough,
                };
                let line = window.text_system().shape_line(
                    SharedString::from(run.text),
                    font_size,
                    &[text],
                    None,
                );
                let origin = point(
                    bounds.origin.x + px(run.column as f32 * cell_w),
                    bounds.origin.y + px(row as f32 * line_h),
                );
                let _ = line.paint(
                    origin,
                    line_height,
                    gpui_kit::gpui::TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }
        }

        // Scroll indicator when scrolled back.
        if content.display_offset > 0 {
            let total = (content.display_offset + rows).max(1);
            let thumb = (bounds.size.height * rows as f32 / total as f32).max(px(12.));
            let y = (content.display_offset as f32 / total as f32)
                * (bounds.size.height - thumb);
            window.paint_quad(fill(
                Bounds {
                    origin: point(
                        bounds.origin.x + bounds.size.width - px(4.),
                        bounds.origin.y + y,
                    ),
                    size: gpui_kit::gpui::size(px(4.), thumb),
                },
                rgb(0x88888887),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::index::{Column, Line, Point};
    use alacritty_terminal::term::cell::Flags;
    use gpui_kit::gpui::rgb;

    use super::{CellView, GlyphRun, RunStyle, glyph_runs, screen_row};

    fn cell(c: char, fg: gpui_kit::gpui::Rgba) -> CellView {
        CellView {
            c,
            fg,
            bg: rgb(0x000000),
            flags: Flags::empty(),
            zero_width: false,
        }
    }

    #[test]
    fn screen_row_uses_top_visible_row_as_zero() {
        let top = Point::new(Line(0), Column(0));
        assert_eq!(screen_row(top, 0), 0);
        assert_eq!(screen_row(top, 3), 3);
        assert_eq!(screen_row(Point::new(Line(2), Column(0)), 0), 2);
    }

    #[test]
    fn glyph_runs_preserve_spaces_and_split_at_style_changes() {
        let white = rgb(0xffffff);
        let red = rgb(0xff0000);
        let row = vec![
            Some(cell('h', white)),
            Some(cell('i', white)),
            Some(cell(' ', white)),
            Some(cell('x', red)),
        ];
        let runs = glyph_runs(&row);
        assert_eq!(runs.len(), 2);
        assert_eq!(
            runs[0],
            GlyphRun {
                column: 0,
                text: "hi ".to_string(),
                style: RunStyle {
                    fg: white,
                    underlined: false,
                    strikethrough: false,
                },
            }
        );
        assert_eq!(runs[1].column, 3);
        assert_eq!(runs[1].text, "x");
        assert_eq!(runs[1].style.fg, red);
    }

    #[test]
    fn glyph_runs_resume_at_column_after_a_wide_char() {
        let white = rgb(0xffffff);
        let row = vec![
            Some(cell('漢', white)),
            None, // wide-char spacer column is not stored
            Some(cell('x', white)),
        ];
        let runs = glyph_runs(&row);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].column, 0);
        assert_eq!(runs[0].text, "漢");
        assert_eq!(runs[1].column, 2);
        assert_eq!(runs[1].text, "x");
    }
}
