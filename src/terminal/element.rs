//! Custom GPUI element that paints the alacritty grid.

use std::sync::Arc;

use alacritty_terminal::{
    index::{Column, Line, Point},
    sync::FairMutex,
    term::{Term, cell::Flags},
    vte::ansi::{CursorShape, NamedColor},
};
use gpui::{
    App, Bounds, Element, Entity, FocusHandle, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, Pixels, SharedString, StrikethroughStyle, Style, TextRun,
    UnderlineStyle, Window, fill, point, px, relative, rgb,
};

use super::{EventProxy, palette};

/// Map an alacritty grid point to a screen row, accounting for scrollback.
pub(crate) fn screen_row(point: Point, display_offset: usize) -> usize {
    (point.line.0 + display_offset as i32 + 1).max(0) as usize
}

/// Cell size derived from the window's current text style.
pub fn cell_size(window: &mut Window, _cx: &mut App) -> (Pixels, Pixels) {
    let text_style = window.text_style();
    let font_size = text_style.font_size.to_pixels(window.rem_size());
    let sample = window
        .text_system()
        .shape_line(SharedString::from("M".to_string()), font_size, &[], None);
    (sample.width.max(px(1.)), window.line_height())
}

#[derive(Clone)]
struct CellView {
    c: char,
    fg: gpui::Rgba,
    bg: gpui::Rgba,
    flags: Flags,
    zero_width: bool,
}

pub struct TerminalElement<V: 'static> {
    pub term: Arc<FairMutex<Term<EventProxy>>>,
    pub focus: FocusHandle,
    pub view: Entity<V>,
}

impl<V: 'static + gpui::EntityInputHandler> IntoElement for TerminalElement<V> {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl<V: 'static + gpui::EntityInputHandler> Element for TerminalElement<V> {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<gpui::ElementId> {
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
            gpui::ElementInputHandler::new(bounds, self.view.clone()),
            cx,
        );

        let term = self.term.lock();
        let content = term.renderable_content();
        let (cell_width, line_height) = cell_size(window, cx);
        let cell_w = f32::from(cell_width);
        let line_h = f32::from(line_height);
        let cols = ((f32::from(bounds.size.width) / cell_w).max(1.0)) as usize;
        let rows = ((f32::from(bounds.size.height) / line_h).max(1.0)) as usize;

        let default_bg = palette::resolve(alacritty_terminal::vte::ansi::Color::Named(NamedColor::Background), content.colors);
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
            if c == '\0' || c == ' ' || flags.contains(Flags::HIDDEN) {
                continue;
            }
            let (mut fg, mut bg) = (
                palette::resolve(indexed.cell.fg, content.colors),
                palette::resolve(indexed.cell.bg, content.colors),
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
                    Line(row as i32 - content.display_offset as i32 - 1),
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
                        size: gpui::size(px((col - start + 1) as f32 * cell_w), line_height),
                    };
                    window.paint_quad(fill(rect, bg));
                }
                col += 1;
            }
        }

        // Cursor, before glyphs.
        if content.mode.contains(alacritty_terminal::term::TermMode::SHOW_CURSOR) {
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
                        size: gpui::size(width, height),
                    },
                    gpui::Hsla::from(cursor_color).alpha(0.65),
                ));
            }
        }

        // Glyphs, grouped into runs with identical style.
        let font = window.text_style().font();
        let font_size = window.text_style().font_size.to_pixels(window.rem_size());
        for (row, grid_row) in grid.iter().enumerate() {
            let mut text = String::new();
            let mut runs: Vec<TextRun> = Vec::new();
            for cell_view in grid_row.iter() {
                let Some(cell) = cell_view.as_ref() else {
                    continue;
                };
                let fg = gpui::Hsla::from(cell.fg);
                let underline = if cell.flags.intersects(Flags::ALL_UNDERLINES) {
                    Some(UnderlineStyle {
                        thickness: px(1.),
                        color: Some(fg),
                        wavy: false,
                    })
                } else {
                    None
                };
                let strikethrough = if cell.flags.contains(Flags::STRIKEOUT) {
                    Some(StrikethroughStyle {
                        thickness: px(1.),
                        color: Some(fg),
                    })
                } else {
                    None
                };
                let same = runs.last().map(|run| {
                    run.color == fg
                        && run.underline == underline
                        && run.strikethrough == strikethrough
                });
                if same != Some(true) {
                    runs.push(TextRun {
                        len: 0,
                        font: font.clone(),
                        color: fg,
                        background_color: None,
                        underline,
                        strikethrough,
                    });
                }
                text.push(cell.c);
                runs.last_mut().unwrap().len += cell.c.len_utf8();
            }
            if text.is_empty() {
                continue;
            }
            let line = window
                .text_system()
                .shape_line(SharedString::from(text), font_size, &runs, None);
            let origin = point(
                bounds.origin.x,
                bounds.origin.y + px(row as f32 * line_h),
            );
            let _ = line.paint(origin, line_height, window, cx);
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
                    size: gpui::size(px(4.), thumb),
                },
                rgb(0x88888887),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::index::{Column, Line, Point};

    use super::screen_row;

    #[test]
    fn screen_row_maps_display_offset() {
        let top = Point::new(Line(-1), Column(0));
        assert_eq!(screen_row(top, 0), 0);
        assert_eq!(screen_row(top, 3), 3);
        assert_eq!(screen_row(Point::new(Line(2), Column(0)), 0), 3);
    }
}
