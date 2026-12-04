pub mod element;
pub mod keys;
pub mod palette;

use std::sync::{Arc, Mutex};

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::Processor;

#[derive(Clone, Copy, Debug)]
pub struct Dims {
    pub cols: usize,
    pub rows: usize,
}

impl Dimensions for Dims {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.cols
    }
}

/// Collects side effects requested by the emulator for the view to drain.
#[derive(Clone, Default)]
pub struct EventProxy(pub Arc<Mutex<Vec<Event>>>);

impl EventListener for EventProxy {
    fn send_event(&self, event: Event) {
        if let Ok(mut events) = self.0.lock() {
            events.push(event);
        }
    }
}

impl EventProxy {
    pub fn drain(&self) -> Vec<Event> {
        self.0.lock().map(|mut e| e.drain(..).collect()).unwrap_or_default()
    }
}

pub struct TerminalEngine {
    pub term: Arc<FairMutex<Term<EventProxy>>>,
    pub processor: Processor,
    pub dims: Dims,
    pub events: EventProxy,
}

impl TerminalEngine {
    pub fn new(cols: usize, rows: usize) -> Self {
        let dims = Dims { cols, rows };
        let events = EventProxy::default();
        let term = Term::new(
            Config {
                scrolling_history: 10_000,
                ..Default::default()
            },
            &dims,
            events.clone(),
        );
        Self {
            term: Arc::new(FairMutex::new(term)),
            processor: Processor::new(),
            dims,
            events,
        }
    }

    pub fn advance(&mut self, bytes: &[u8]) {
        let mut term = self.term.lock();
        self.processor.advance(&mut *term, bytes);
    }

    pub fn resize(&self, cols: usize, rows: usize) {
        let mut term = self.term.lock();
        term.resize(Dims { cols, rows });
    }

    pub fn scroll(&self, lines: i32) {
        self.term.lock().scroll_display(Scroll::Delta(lines));
    }

    pub fn mode(&self) -> TermMode {
        *self.term.lock().mode()
    }
}

/// Test seam and the single place where PTY bytes enter the emulator.
pub fn pump_chunk(engine: &mut TerminalEngine, bytes: &[u8]) {
    engine.advance(bytes);
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::term::cell::Flags;

    use super::*;

    fn grid_text(engine: &TerminalEngine) -> String {
        let term = engine.term.lock();
        let mut out = String::new();
        for indexed in term.grid().display_iter() {
            if indexed.point.column.0 == 0 && !out.is_empty() {
                out.push('\n');
            }
            out.push(indexed.cell.c);
        }
        out
    }

    #[test]
    fn pump_chunk_feeds_the_grid() {
        let mut engine = TerminalEngine::new(40, 10);
        pump_chunk(&mut engine, b"hello\r\n");
        assert!(grid_text(&engine).contains("hello"));
    }

    #[test]
    fn alternate_screen_bytes_not_munged() {
        let mut engine = TerminalEngine::new(40, 10);
        pump_chunk(&mut engine, b"\x1b[?1049h");
        pump_chunk(&mut engine, b"a\r\nb");
        let bytes = "漢".as_bytes();
        pump_chunk(&mut engine, &bytes[..1]);
        pump_chunk(&mut engine, &bytes[1..]);
        let text = grid_text(&engine);
        assert!(text.contains('a'), "text: {text:?}");
        assert!(text.contains('b'), "text: {text:?}");
        assert!(text.contains('漢'), "text: {text:?}");
    }

    #[test]
    fn wide_char_uses_two_cells() {
        let mut engine = TerminalEngine::new(40, 10);
        pump_chunk(&mut engine, "漢字".as_bytes());
        let term = engine.term.lock();
        let wide = term
            .grid()
            .display_iter()
            .filter(|i| i.cell.flags.contains(Flags::WIDE_CHAR))
            .count();
        let spacers = term
            .grid()
            .display_iter()
            .filter(|i| i.cell.flags.contains(Flags::WIDE_CHAR_SPACER))
            .count();
        assert_eq!(wide, 2);
        assert_eq!(spacers, 2);
    }

    #[test]
    fn resize_keeps_cursor_visible() {
        let mut engine = TerminalEngine::new(80, 24);
        pump_chunk(&mut engine, b"12345678901234567890");
        engine.resize(10, 4);
        let term = engine.term.lock();
        assert!(term.grid().cursor.point.column.0 < 10);
        assert!(term.grid().cursor.point.line.0 < 4);
    }
}
