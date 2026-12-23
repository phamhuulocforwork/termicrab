//! An interactive terminal tab: GPUI view around an alacritty grid and a PTY channel.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use alacritty_terminal::index::Side;
use alacritty_terminal::{event::Event, term::TermMode};
use gpui_kit::component::ActiveTheme;
use gpui_kit::gpui::{
    AppContext, Bounds, ClipboardItem, Context, DragMoveEvent, EntityInputHandler, EventEmitter,
    FocusHandle, InteractiveElement, KeyDownEvent, MouseButton, MouseDownEvent, ParentElement,
    Pixels, Point, Render, ScrollDelta, ScrollEvent, StatefulInteractiveElement, Styled,
    UTF16Selection, Window, div, px,
};
use crate::{
    ssh::Pty,
    terminal::{
        SelectionKind, TerminalEngine,
        element::{TerminalElement, cell_size},
        keys,
    },
};

/// Half of the cursor blink cycle, in milliseconds.
const BLINK_PERIOD_MS: u128 = 530;

gpui_kit::gpui::actions!(terminal, [TerminalTab, TerminalTabPrev, TerminalCtrlW]);

pub enum TerminalEvent {
    /// The remote shell closed the PTY channel (e.g. the user typed `exit`).
    PtyClosed,
}

impl EventEmitter<TerminalEvent> for TerminalView {}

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
    /// Top-left corner of the painted grid in window coordinates. Written from
    /// prepaint through a `Cell` so painting never marks the view as changed.
    grid_origin: Rc<Cell<Point<Pixels>>>,
    /// When the cursor blink cycle last restarted (on input or output).
    blink_epoch: Instant,
}

/// Payload that tells gpui a drag started in the terminal. The value is never
/// read; it only makes `on_drag_move` fire for pointer moves outside the view.
#[derive(Clone)]
struct SelectionDrag;

/// Empty element drawn under the cursor while dragging out a selection. The
/// selection itself is painted by the terminal element.
struct SelectionGhost;

impl Render for SelectionGhost {
    fn render(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> impl gpui_kit::gpui::IntoElement {
        div()
    }
}

impl TerminalView {
    pub fn pane_focus(&self) -> gpui_kit::gpui::FocusHandle {
        self.focus.clone()
    }

    pub fn new(engine: TerminalEngine, cx: &mut Context<Self>) -> Self {
        Self::spawn_blink(cx);
        Self {
            engine,
            pty: None,
            focus: cx.focus_handle(),
            title: "terminal".to_string(),
            cols: 80,
            rows: 24,
            grid_origin: Rc::new(Cell::new(Point::default())),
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

    /// Close the SSH channel behind this terminal and stop sending to it.
    /// Called when the tab is removed so the remote shell exits instead of
    /// leaking a server-side session.
    pub fn close_pty(&mut self, cx: &mut Context<Self>) {
        let Some(pty) = self.pty.take() else {
            return;
        };
        cx.spawn(async move |_this, _cx| {
            let _ = pty.close().await;
        })
        .detach();
    }

    pub fn title(&self) -> String {
        self.title.clone()
    }

    /// Send raw bytes to the remote shell (used by macros; not logged).
    pub fn write_to_pty(&self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        self.send(bytes, cx);
    }

    /// Whether the visible terminal screen contains `needle`.
    pub fn screen_contains(&self, needle: &str) -> bool {
        self.engine.visible_text().contains(needle)
    }

    fn send(&self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if let Some(pty) = self.pty.clone() {
            cx.spawn(async move |_this, _cx| {
                let _ = pty.write(&bytes).await;
            })
            .detach();
        }
    }

    /// Map a window-space pointer position onto a grid cell and the half of that
    /// cell it is over. The grid starts at the painted child, not at the window
    /// origin, so padding and the tab chrome are accounted for here.
    fn cell_at(
        &self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut gpui_kit::gpui::App,
    ) -> (usize, usize, Side) {
        let origin = self.grid_origin.get();
        let (cell_width, line_height) = cell_size(window, cx);
        let x = f32::from(position.x - origin.x).max(0.);
        let y = f32::from(position.y - origin.y).max(0.);
        let col = ((x / f32::from(cell_width)) as usize).min(self.cols.saturating_sub(1));
        let row = ((y / f32::from(line_height)) as usize).min(self.rows.saturating_sub(1));
        let inside = x - col as f32 * f32::from(cell_width);
        let side = if inside < f32::from(cell_width) / 2. {
            Side::Left
        } else {
            Side::Right
        };
        (col, row, side)
    }

    /// Ctrl+Shift+C: copy the selected cells. Nothing selected means nothing to
    /// copy, and the keystroke must not reach the shell as 0x03.
    fn copy_selection(&self, cx: &mut Context<Self>) {
        let Some(text) = self.engine.selected_text().filter(|text| !text.is_empty()) else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    /// Ctrl+Shift+V: paste, wrapped in bracketed-paste markers when the shell
    /// asked for them so multi-line text is not executed line by line.
    fn paste_clipboard(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        let bytes = if self.engine.mode().contains(TermMode::BRACKETED_PASTE) {
            let mut bytes = b"\x1b[200~".to_vec();
            bytes.extend_from_slice(text.as_bytes());
            bytes.extend_from_slice(b"\x1b[201~");
            bytes
        } else {
            text.into_bytes()
        };
        self.send(bytes, cx);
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
                    let _ = this.update(cx, |_view, cx| {
                        cx.emit(TerminalEvent::PtyClosed);
                    });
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
        let mouse_mode = self.engine.mode().intersects(TermMode::MOUSE_MODE);
        let grid_origin = self.grid_origin.clone();
        let terminal_settings = crate::settings::Settings::load();
        let terminal = div()
            // The terminal occupies this element, not the whole window. Derive the
            // grid size from the painted child's bounds so the PTY matches what the
            // element actually renders. A one-frame lag is fine.
            .on_children_prepainted(move |bounds: Vec<Bounds<Pixels>>, window, cx| {
                let Some(bounds) = bounds.first() else { return };
                grid_origin.set(bounds.origin);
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
            .font_family(terminal_settings.terminal_font_family())
            .font_weight(terminal_settings.terminal_font_weight.to_gpui())
            .text_size(px(terminal_settings.terminal_font_size_px()))
            .p(px(12.))
            .cursor_text()
            .border_1()
            .border_color(if focused { accent } else { border })
            .overflow_hidden()
            .track_focus(&focus)
            .key_context("Terminal")
            .on_key_down(cx.listener(|this: &mut Self, event: &KeyDownEvent, _window, cx| {
                this.reset_blink();
                let stroke = &event.keystroke;
                // Copy/paste must run before `encode_key`, which would turn
                // Ctrl+Shift+C into a plain Ctrl+C (0x03) and kill the shell.
                if stroke.modifiers.control && stroke.modifiers.shift {
                    match stroke.key.to_ascii_lowercase().as_str() {
                        "c" => {
                            this.copy_selection(cx);
                            cx.stop_propagation();
                            return;
                        }
                        "v" => {
                            this.paste_clipboard(cx);
                            cx.stop_propagation();
                            return;
                        }
                        _ => {}
                    }
                }
                if let Some(bytes) = keys::encode_key(&event.keystroke, this.engine.mode()) {
                    this.send(bytes, cx);
                }
            }))
            // The Root view binds Tab for focus traversal, and a matched binding
            // runs before `on_key_down`. A binding in the deeper "Terminal"
            // context wins there, so Tab reaches the shell for completion.
            .on_action(cx.listener(|this: &mut Self, _: &TerminalTab, _window, cx| {
                this.reset_blink();
                this.send(keys::tab_bytes(false).to_vec(), cx);
            }))
            .on_action(cx.listener(|this: &mut Self, _: &TerminalTabPrev, _window, cx| {
                this.reset_blink();
                this.send(keys::tab_bytes(true).to_vec(), cx);
            }))
            .on_action(cx.listener(|this: &mut Self, _: &TerminalCtrlW, _window, cx| {
                this.reset_blink();
                this.send(vec![0x17], cx);
            }))
            .on_mouse_down(
                gpui_kit::gpui::MouseButton::Left,
                cx.listener(|this: &mut Self, event: &MouseDownEvent, window, cx| {
                    this.focus.focus(window, cx);
                    this.reset_blink();
                    let (col, row, side) = this.cell_at(event.position, window, cx);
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
                    } else {
                        // Anchor a selection here; the drag below extends it.
                        // Multi-clicks snap the anchor to a word or line.
                        let kind = match event.click_count {
                            2 => SelectionKind::Word,
                            3 => SelectionKind::Line,
                            _ => SelectionKind::Simple,
                        };
                        this.engine.start_selection(col, row, side, kind);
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
            }));
        // Dragging is gpui's own gesture: it only starts after the pointer moves
        // past a few pixels and keeps delivering moves outside the element. Apps
        // that capture the mouse must keep getting clicks instead of a selection.
        let terminal = if mouse_mode {
            terminal
        } else {
            terminal
                .on_drag(SelectionDrag, |_, _, _, cx| cx.new(|_| SelectionGhost))
                .on_drag_move::<SelectionDrag>(cx.listener(
                    |this: &mut Self, event: &DragMoveEvent<SelectionDrag>, window, cx| {
                        let (col, row, side) = this.cell_at(event.event.position, window, cx);
                        this.engine.update_selection(col, row, side);
                        cx.notify();
                    },
                ))
        };
        terminal.child(TerminalElement {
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
    use gpui_kit::gpui::{
        Bounds, Entity, FocusHandle, KeyBinding, Modifiers, TestAppContext, VisualTestContext,
        WindowBounds, WindowOptions, point, size,
    };
    use std::time::Duration;

    #[test]
    fn cursor_blinks_on_and_off_every_530ms() {
        assert!(cursor_visible(Duration::ZERO));
        assert!(cursor_visible(Duration::from_millis(529)));
        assert!(!cursor_visible(Duration::from_millis(530)));
        assert!(!cursor_visible(Duration::from_millis(1059)));
        assert!(cursor_visible(Duration::from_millis(1060)));
    }

    fn open_terminal(
        cx: &mut TestAppContext,
    ) -> (Entity<TerminalView>, &'static mut VisualTestContext) {
        let (window, view) = cx.update(|cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.), px(0.)),
                    size(px(800.), px(600.)),
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |_window, cx| {
                cx.new(|cx| TerminalView::new(TerminalEngine::new(80, 24), cx))
            })
            .expect("open test window")
        });
        let cx = VisualTestContext::from_window(window, cx).into_mut();
        cx.run_until_parked();
        (view, cx)
    }

    /// Cell rect origin and size, read after the first paint so
    /// `grid_origin` is populated.
    fn grid_geometry(
        cx: &mut VisualTestContext,
        view: &Entity<TerminalView>,
    ) -> (Point<Pixels>, (Pixels, Pixels)) {
        cx.update(|window, cx| (view.read(cx).grid_origin.get(), cell_size(window, cx)))
    }

    #[tokio::test]
    async fn dragging_selects_the_cells_under_the_pointer() {
        let _guard = tokio::runtime::Handle::current().enter();
        let mut cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let (view, cx) = open_terminal(&mut cx);

        view.update(cx, |this, cx| {
            this.engine.advance(b"hello world");
            cx.notify();
        });
        cx.run_until_parked();

        let (origin, (cell_width, line_height)) = grid_geometry(cx, &view);
        let y = origin.y + line_height * 0.5;
        let start = Point::new(origin.x + cell_width * 0.25, y);
        let middle = Point::new(origin.x + cell_width * 1.5, y);
        let end = Point::new(origin.x + cell_width * 3.75, y);

        // The first move only crosses the drag threshold; the selection
        // follows the pointer from the second move on.
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(middle, Some(MouseButton::Left), Modifiers::default());
        cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());

        let text = cx.update(|_, cx| view.read(cx).engine.selected_text());
        assert_eq!(
            text.as_deref(),
            Some("hell"),
            "cells 0..=3 under the drag must be selected"
        );
    }

    #[tokio::test]
    async fn ctrl_shift_c_copies_the_selection() {
        let _guard = tokio::runtime::Handle::current().enter();
        let mut cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let (view, cx) = open_terminal(&mut cx);

        view.update(cx, |this, cx| {
            this.engine.advance(b"hello world");
            cx.notify();
        });
        cx.run_until_parked();

        let (origin, (cell_width, line_height)) = grid_geometry(cx, &view);
        let y = origin.y + line_height * 0.5;
        let start = Point::new(origin.x + cell_width * 0.25, y);
        let middle = Point::new(origin.x + cell_width * 1.5, y);
        let end = Point::new(origin.x + cell_width * 3.75, y);
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(middle, Some(MouseButton::Left), Modifiers::default());
        cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
        let selected = cx.update(|_, cx| view.read(cx).engine.selected_text());
        assert_eq!(selected.as_deref(), Some("hell"));

        cx.simulate_keystrokes("ctrl-shift-c");

        let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
        assert_eq!(copied.as_deref(), Some("hell"));
    }

    /// Stands in for `TerminalView` in the key-binding test: same key context,
    /// same actions, but records which one fired instead of writing to a PTY.
    struct TabProbe {
        focus: FocusHandle,
        fired: Rc<Cell<Option<bool>>>,
    }

    impl Render for TabProbe {
        fn render(
            &mut self,
            _window: &mut Window,
            cx: &mut Context<Self>,
        ) -> impl gpui_kit::gpui::IntoElement {
            div()
                .size_full()
                .track_focus(&self.focus)
                .key_context("Terminal")
                .on_action(cx.listener(|this: &mut Self, _: &TerminalTab, _window, cx| {
                    this.fired.set(Some(false));
                    cx.notify();
                }))
                .on_action(cx.listener(|this: &mut Self, _: &TerminalTabPrev, _window, cx| {
                    this.fired.set(Some(true));
                    cx.notify();
                }))
                .on_action(cx.listener(|this: &mut Self, _: &TerminalCtrlW, _window, cx| {
                    this.fired.set(Some(true));
                    cx.notify();
                }))
        }
    }

    /// Root binds Tab for focus traversal, and a matched binding runs before
    /// `on_key_down`. This proves a binding in the deeper "Terminal" context
    /// wins, so Tab reaches the shell instead of moving focus.
    #[tokio::test]
    async fn tab_dispatches_to_the_terminal_context_not_focus_traversal() {
        let _guard = tokio::runtime::Handle::current().enter();
        let cx = TestAppContext::single();
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            cx.bind_keys([
                KeyBinding::new("tab", TerminalTab, Some("Terminal")),
                KeyBinding::new("shift-tab", TerminalTabPrev, Some("Terminal")),
                KeyBinding::new("ctrl-w", TerminalCtrlW, Some("Terminal")),
            ]);
        });

        let fired = Rc::new(Cell::new(None));
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(0.), px(0.)),
                size(px(800.), px(600.)),
            ))),
            ..Default::default()
        };
        let (window, probe) = cx.update(|cx| {
            let fired = fired.clone();
            gpui_kit::open_window(options, cx, move |_window, cx| {
                cx.new(|cx| TabProbe {
                    focus: cx.focus_handle(),
                    fired,
                })
            })
            .expect("open test window")
        });
        let cx = VisualTestContext::from_window(window, &cx).into_mut();
        cx.run_until_parked();
        cx.update(|window, cx| {
            probe.update(cx, |this, cx| this.focus.focus(window, cx));
        });
        cx.run_until_parked();

        cx.simulate_keystrokes("tab");
        assert_eq!(fired.get(), Some(false), "Tab must fire TerminalTab");

        cx.simulate_keystrokes("shift-tab");
        assert_eq!(fired.get(), Some(true), "Shift+Tab must fire TerminalTabPrev");

        fired.set(None);
        cx.simulate_keystrokes("ctrl-w");
        assert_eq!(fired.get(), Some(true), "Ctrl+W must fire TerminalCtrlW in terminal");
    }
}
