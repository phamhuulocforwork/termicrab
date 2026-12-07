//! An interactive terminal tab: GPUI view around an alacritty grid and a PTY channel.

use std::sync::Arc;
use std::time::{Duration, Instant};

use alacritty_terminal::{event::Event, term::TermMode};
use gpui_kit::component::ActiveTheme;
use gpui_kit::gpui::{
    Bounds, Context, EntityInputHandler, FocusHandle, InteractiveElement, KeyDownEvent, MouseButton,
    MouseDownEvent, ParentElement, Pixels, Render, ScrollDelta, ScrollEvent, Styled,
    UTF16Selection, Window, div, px,
};
use crate::{
    ssh::Pty,
    terminal::{
        TerminalEngine,
        element::{TERMINAL_FONT_FAMILY, TERMINAL_FONT_SIZE, TerminalElement, cell_size},
        keys,
    },
};

/// Half of the cursor blink cycle, in milliseconds.
const BLINK_PERIOD_MS: u128 = 530;

/// Whether the cursor is in its visible half at `elapsed` since the last
/// input. Starts visible so a newly opened terminal shows the cursor.
pub(crate) fn cursor_visible(elapsed: Duration) -> bool {
    elapsed.as_millis() % (2 * BLINK_PERIOD_MS) < BLINK_PERIOD_MS
}

pub struct TerminalView {
    engine: TerminalEngine,
    pty: Option<Arc<Pty>>,
    focus: FocusHandle,
    title: String,
    cols: usize,
    rows: usize,
    /// When the cursor blink cycle last restarted (on input or output).
    blink_epoch: Instant,
}

impl TerminalView {
    pub fn new(engine: TerminalEngine, cx: &mut Context<Self>) -> Self {
        Self::spawn_blink(cx);
        Self {
            engine,
            pty: None,
            focus: cx.focus_handle(),
            title: "terminal".to_string(),
            cols: 80,
            rows: 24,
            blink_epoch: Instant::now(),
        }
    }

    /// Repaint twice per blink cycle so the cursor toggles. Under gpui-fast's
    /// retained mode nothing repaints on its own, hence the explicit notify.
    fn spawn_blink(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| loop {
            tokio::time::sleep(Duration::from_millis(BLINK_PERIOD_MS as u64)).await;
            let updated = this.update(cx, |this, cx| {
                if this.engine.mode().contains(TermMode::SHOW_CURSOR) {
                    cx.notify();
                }
            });
            if updated.is_err() {
                break;
            }
        })
        .detach();
    }

    fn reset_blink(&mut self) {
        self.blink_epoch = Instant::now();
    }

    pub fn attach_pty(&mut self, pty: Pty, cx: &mut Context<Self>) {
        let pty = Arc::new(pty);
        self.pty = Some(pty.clone());
        self.pump_events(pty, cx);
    }

    pub fn title(&self) -> String {
        self.title.clone()
    }

    fn send(&self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if let Some(pty) = self.pty.clone() {
            cx.spawn(async move |_this, _cx| {
                let _ = pty.write(&bytes).await;
            })
            .detach();
        }
    }

    fn resize_to(&mut self, cols: usize, rows: usize, cx: &mut Context<Self>) {
        if cols == self.cols && rows == self.rows {
            return;
        }
        self.cols = cols;
        self.rows = rows;
        self.reset_blink();
        self.engine.resize(cols, rows);
        let pty = self.pty.clone();
        cx.spawn(async move |_this, _cx| {
            if let Some(pty) = pty {
                let _ = pty.resize(cols as u16, rows as u16).await;
            }
        })
        .detach();
    }

    fn pump_events(&self, pty: Arc<Pty>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                // Stop as soon as the view is gone; the weak handle fails to
                // upgrade and the loop must not keep the PTY (and its SSH
                // channel) alive.
                if this.upgrade().is_none() {
                    break;
                }
                let Some(chunk) = pty.recv().await else {
                    break;
                };
                let updated = this.update(cx, |this, cx| {
                    this.blink_epoch = Instant::now();
                    this.engine.advance(&chunk);
                    for event in this.engine.events.drain() {
                        match event {
                            Event::PtyWrite(text) => this.send(text.into_bytes(), cx),
                            Event::Title(title) => {
                                this.title = title;
                                cx.notify();
                            }
                            Event::Wakeup | Event::Bell => cx.notify(),
                            _ => {}
                        }
                    }
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
    }
}

impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        _range: std::ops::Range<usize>,
        _adjusted_range: &mut Option<std::ops::Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        None
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        None
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {}

    fn replace_text_in_range(
        &mut self,
        _range: Option<std::ops::Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.send(text.as_bytes().to_vec(), cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<std::ops::Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<std::ops::Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.send(new_text.as_bytes().to_vec(), cx);
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: std::ops::Range<usize>,
        _element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        None
    }

    fn character_index_for_point(
        &mut self,
        _point: gpui_kit::gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl gpui_kit::gpui::IntoElement {
        let focus = self.focus.clone();
        let view = cx.weak_entity();
        let focused = self.focus.is_focused(window);
        let border = cx.theme().border;
        let accent = cx.theme().accent;
        div()
            // The terminal occupies this element, not the whole window. Derive the
            // grid size from the painted child's bounds so the PTY matches what the
            // element actually renders. A one-frame lag is fine.
            .on_children_prepainted(move |bounds: Vec<Bounds<Pixels>>, window, cx| {
                let Some(bounds) = bounds.first() else { return };
                let (cell_width, line_height) = cell_size(window, cx);
                let cols =
                    (f32::from(bounds.size.width) / f32::from(cell_width)).max(1.) as usize;
                let rows =
                    (f32::from(bounds.size.height) / f32::from(line_height)).max(1.) as usize;
                // gpui-fast retains this view: updating the entity during paint
                // marks it as written and forces another frame. Read first and
                // only touch the PTY when the grid actually changed.
                let current = view.read_with(&*cx, |this, _| (this.cols, this.rows));
                if current.is_ok_and(|(current_cols, current_rows)| {
                    current_cols != cols || current_rows != rows
                }) {
                    let _ = view.update(cx, |this, cx| this.resize_to(cols, rows, cx));
                }
            })
            .id("terminal-view")
            .size_full()
            .font_family(TERMINAL_FONT_FAMILY)
            .text_size(px(TERMINAL_FONT_SIZE))
            .p(px(12.))
            .cursor_text()
            .border_1()
            .border_color(if focused { accent } else { border })
            .overflow_hidden()
            .track_focus(&focus)
            .key_context("Terminal")
            .on_key_down(cx.listener(|this: &mut Self, event: &KeyDownEvent, _window, cx| {
                this.reset_blink();
                if let Some(bytes) = keys::encode_key(&event.keystroke, this.engine.mode()) {
                    this.send(bytes, cx);
                    // Root binds Tab for focus traversal; while the terminal
                    // has focus, Tab belongs to the shell (completion).
                    if event.keystroke.key == "tab" {
                        cx.stop_propagation();
                    }
                }
            }))
            .on_mouse_down(
                gpui_kit::gpui::MouseButton::Left,
                cx.listener(|this: &mut Self, event: &MouseDownEvent, window, cx| {
                    this.focus.focus(window, cx);
                    this.reset_blink();
                    let (cell_width, line_height) = cell_size(window, cx);
                    let col = (f32::from(event.position.x) / f32::from(cell_width)).max(0.) as usize;
                    let row = (f32::from(event.position.y) / f32::from(line_height)).max(0.) as usize;
                    let mode = this.engine.mode();
                    if mode.intersects(TermMode::MOUSE_MODE) {
                        let button = match event.button {
                            MouseButton::Left => 0,
                            MouseButton::Middle => 1,
                            MouseButton::Right => 2,
                            _ => 0,
                        };
                        if let Some(bytes) = keys::encode_mouse_press(col, row, button, true, mode) {
                            this.send(bytes, cx);
                        }
                    }
                    cx.notify();
                }),
            )
            .on_scroll(cx.listener(|this: &mut Self, event: &ScrollEvent, window, cx| {
                let lines = match event.delta {
                    ScrollDelta::Lines(lines) => lines.y,
                    ScrollDelta::Pixels(pixels) => {
                        let (_, line_height) = cell_size(window, cx);
                        f32::from(pixels.y) / f32::from(line_height)
                    }
                };
                if this.engine.mode().contains(TermMode::ALTERNATE_SCROLL) {
                    if lines > 0. {
                        this.send(b"\x1b[A".to_vec(), cx);
                    } else {
                        this.send(b"\x1b[B".to_vec(), cx);
                    }
                } else {
                    this.engine.scroll(-lines as i32);
                    cx.notify();
                }
            }))
            .child(TerminalElement {
                term: self.engine.term.clone(),
                focus,
                view: cx.entity(),
                cursor_visible: cursor_visible(self.blink_epoch.elapsed()),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn cursor_blinks_on_and_off_every_530ms() {
        assert!(cursor_visible(Duration::ZERO));
        assert!(cursor_visible(Duration::from_millis(529)));
        assert!(!cursor_visible(Duration::from_millis(530)));
        assert!(!cursor_visible(Duration::from_millis(1059)));
        assert!(cursor_visible(Duration::from_millis(1060)));
    }
}
