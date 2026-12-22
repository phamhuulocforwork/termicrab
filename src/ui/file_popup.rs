//! Floating preview window for the SFTP tree: a draggable, resizable panel that
//! stays on top of the browser so the tree keeps working behind it.
//!
//! Text files get the read-only `EditorView` (highlight, search, tail); anything
//! else gets a "cannot preview" note with a download button.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme, Sizable, h_flex, v_flex};
use gpui_kit::gpui::{
    AppContext, Bounds, Context, CursorStyle, DragMoveEvent, Entity, InteractiveElement,
    IntoElement, MouseButton, MouseDownEvent, ParentElement, Pixels, Point, Render, Size,
    StatefulInteractiveElement, Styled, Window, div, px, svg,
};

use crate::editor::LogHighlighter;
use crate::ssh::{FileMeta, SftpClient};
use crate::ui::editor_actions::OpenJsonPreview;
use crate::ui::editor_view::EditorView;
use crate::ui::file_icons::{file_icon, file_kind, icon_color, icon_path, is_text_previewable};
use crate::ui::json_view::JsonView;
use crate::ui::sftp_view::{SftpView, format_size};

/// Default and minimum sizes, in pixels.
const DEFAULT_SIZE: (f32, f32) = (720., 480.);
const MIN_SIZE: (f32, f32) = (360., 240.);
/// Offset between cascaded popup origins, in pixels.
const CASCADE_OFFSET: f32 = 24.;
/// How much of the popup must stay on screen, so it can always be grabbed back.
const KEEP_VISIBLE: f32 = 96.;
const TITLE_BAR_HEIGHT: f32 = 32.;

/// Payload for the title-bar move and the corner resize gestures. It carries
/// the popup that started the drag: `on_drag_move` fires for every listener in
/// the window, so each popup must ignore drags its siblings started.
#[derive(Clone, Copy)]
pub struct PopupDrag {
    serial: usize,
    resize: bool,
}

impl PopupDrag {
    /// Whether this payload is the given gesture of the popup with `serial`.
    fn owns(self, serial: usize, resize: bool) -> bool {
        self.serial == serial && self.resize == resize
    }
}

/// Empty element drawn under the cursor while dragging.
struct PopupGhost;

impl Render for PopupGhost {
    fn render(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
    }
}

pub enum PopupBody {
    Text(Entity<EditorView>),
    Json(Entity<JsonView>),
    Binary,
}

pub struct FilePopup {
    owner: Entity<SftpView>,
    /// Layer id: keeps each popup's element state separate from its siblings'.
    serial: usize,
    entry: FileMeta,
    body: PopupBody,
    /// Top-left corner in window coordinates.
    origin: Point<Pixels>,
    size: Size<Pixels>,
    /// Pointer position and origin when a title-bar drag started.
    drag: Option<(Point<Pixels>, Point<Pixels>)>,
    /// Pointer position and size when a resize drag started.
    resize: Option<(Point<Pixels>, Size<Pixels>)>,
    /// Pane the popup fills while maximized, in window coordinates. The owner
    /// writes this cell every frame; the popup only reads it, so maximize
    /// tracks the pane without updating either entity during render.
    content_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    maximized: bool,
    /// Geometry to come back to when the popup is restored.
    restore: Option<(Point<Pixels>, Size<Pixels>)>,
}

impl FilePopup {
    pub fn new(
        owner: Entity<SftpView>,
        entry: FileMeta,
        body: PopupBody,
        content_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
        serial: usize,
        window: &mut Window,
    ) -> Self {
        let viewport = window.viewport_size();
        let size = clamp_size(
            Size::new(px(DEFAULT_SIZE.0), px(DEFAULT_SIZE.1)),
            viewport,
        );
        // Cascade successive popups so a new one does not sit exactly behind
        // the previous one.
        let offset = (serial % 8) as f32 * CASCADE_OFFSET;
        let origin = clamp_origin(
            Point::new(
                px((f32::from(viewport.width) - f32::from(size.width)) * 0.5 + offset),
                px((f32::from(viewport.height) - f32::from(size.height)) * 0.5 + offset),
            ),
            size,
            viewport,
        );
        Self {
            owner,
            serial,
            entry,
            body,
            origin,
            size,
            drag: None,
            resize: None,
            content_bounds,
            maximized: false,
            restore: None,
        }
    }

    /// Stable layer id of this popup.
    pub fn serial(&self) -> usize {
        self.serial
    }

    /// Top-left corner where the popup is drawn, taking maximize into account.
    pub fn origin(&self) -> Point<Pixels> {
        self.placement().0
    }

    /// Popup geometry for this frame: maximized fills the content pane,
    /// otherwise the stored floating rectangle.
    fn placement(&self) -> (Point<Pixels>, Size<Pixels>) {
        placement_of(
            self.maximized,
            self.content_bounds.get(),
            self.origin,
            self.size,
        )
    }

    pub fn toggle_maximize(&mut self, cx: &mut Context<Self>) {
        if self.maximized {
            if let Some((origin, size)) = self.restore.take() {
                self.origin = origin;
                self.size = size;
            }
            self.maximized = false;
        } else {
            self.restore = Some((self.origin, self.size));
            self.maximized = true;
        }
        // A drag started before the toggle would fight the new geometry.
        self.drag = None;
        self.resize = None;
        cx.notify();
    }

    /// Hand the open editor over to a tab, leaving the popup empty.
    pub fn take_editor(&mut self) -> Option<Entity<EditorView>> {
        match std::mem::replace(&mut self.body, PopupBody::Binary) {
            PopupBody::Text(editor) => Some(editor),
            _ => None,
        }
    }

    /// Bring this popup to the front of the stack.
    fn raise(&self, cx: &mut Context<Self>) {
        let owner = self.owner.clone();
        let id = cx.entity().entity_id();
        owner.update(cx, |this, cx| this.raise_popup(id, cx));
    }

    /// Close, maximize and "open as tab" buttons, right-aligned in the title bar.
    fn title_actions(
        &self,
        previewable: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut actions = h_flex().gap(px(2.));
        if previewable {
            actions = actions.child(
                Button::new("file-popup-to-tab")
                    .icon(IconName::ExternalLink)
                    .tooltip("Open in tab")
                    .ghost()
                    .cursor_pointer()
                    .compact()
                    .on_click(cx.listener(|this: &mut Self, _, _, cx| {
                        let owner = this.owner.clone();
                        let id = cx.entity().entity_id();
                        let title = this.entry.name.clone();
                        match &this.body {
                            PopupBody::Text(_) => {
                                let Some(editor) = this.take_editor() else {
                                    return;
                                };
                                let entry = this.entry.clone();
                                owner.update(cx, |this, cx| {
                                    this.open_preview_in_tab(id, entry, editor, cx)
                                });
                            }
                            PopupBody::Json(view) => {
                                let view = view.clone();
                                let source = view.read(cx).source();
                                this.body = PopupBody::Binary;
                                owner.update(cx, |this, cx| {
                                    this.open_json_in_tab(title, source, cx)
                                });
                            }
                            PopupBody::Binary => {}
                        }
                    })),
            );
        }
        let maximized = self.maximized;
        actions
            .child(
                Button::new("file-popup-maximize")
                    .icon(if maximized {
                        IconName::Minimize2
                    } else {
                        IconName::Maximize2
                    })
                    .tooltip(if maximized { "Restore" } else { "Maximize" })
                    .ghost()
                    .cursor_pointer()
                    .compact()
                    .on_click(cx.listener(|this: &mut Self, _, _, cx| this.toggle_maximize(cx))),
            )
            .child(
                Button::new("file-popup-close")
                    .icon(IconName::Close)
                    .tooltip("Close")
                    .ghost()
                    .cursor_pointer()
                    .compact()
                    .on_click(cx.listener(|this: &mut Self, _, _, cx| {
                        let owner = this.owner.clone();
                        let id = cx.entity().entity_id();
                        owner.update(cx, |this, cx| this.close_preview(id, cx));
                    })),
            )
            .id("file-popup-actions")
            // Stop the press here so a button never starts a title-bar drag of
            // the whole window.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this: &mut Self, _, _, cx| {
                    this.raise(cx);
                    cx.stop_propagation();
                }),
            )
    }

    fn start_drag(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        if self.maximized {
            return;
        }
        self.drag = Some((position, self.origin));
        cx.notify();
    }

    fn drag_to(&mut self, position: Point<Pixels>, viewport: Size<Pixels>, cx: &mut Context<Self>) {
        let Some((from, origin)) = self.drag else {
            return;
        };
        let moved = Point::new(
            px(f32::from(origin.x) + f32::from(position.x) - f32::from(from.x)),
            px(f32::from(origin.y) + f32::from(position.y) - f32::from(from.y)),
        );
        self.origin = clamp_origin(moved, self.size, viewport);
        cx.notify();
    }

    fn start_resize(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        if self.maximized {
            return;
        }
        self.resize = Some((position, self.size));
        cx.notify();
    }

    fn resize_to(&mut self, position: Point<Pixels>, viewport: Size<Pixels>, cx: &mut Context<Self>) {
        let Some((from, size)) = self.resize else {
            return;
        };
        let grown = Size::new(
            px(f32::from(size.width) + f32::from(position.x) - f32::from(from.x)),
            px(f32::from(size.height) + f32::from(position.y) - f32::from(from.y)),
        );
        self.size = clamp_size(grown, viewport);
        cx.notify();
    }
}

pub(crate) fn popup_body_for<C: 'static>(
    entry: FileMeta,
    client: SftpClient,
    read_only: bool,
    window: &mut Window,
    cx: &mut Context<C>,
) -> PopupBody {
    if is_json_file(&entry.name)
        && entry.len <= crate::ui::json_view::JSON_PREVIEW_MAX
        && is_text_previewable(&entry.name, entry.len)
    {
        let view = cx.new(|cx| {
            JsonView::from_client(client, entry.path.clone().into(), window, cx)
        });
        PopupBody::Json(view)
    } else if is_text_previewable(&entry.name, entry.len) {
        let editor = cx.new(|cx| {
            EditorView::new(
                client,
                entry.path.clone(),
                Arc::new(LogHighlighter::new()),
                read_only,
                window,
                cx,
            )
        });
        PopupBody::Text(editor)
    } else {
        PopupBody::Binary
    }
}

fn is_json_file(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("json"))
}

fn placement_of(
    maximized: bool,
    content_bounds: Option<Bounds<Pixels>>,
    origin: Point<Pixels>,
    size: Size<Pixels>,
) -> (Point<Pixels>, Size<Pixels>) {
    match (maximized, content_bounds) {
        (true, Some(bounds)) => (bounds.origin, bounds.size),
        _ => (origin, size),
    }
}

fn clamp_origin(origin: Point<Pixels>, size: Size<Pixels>, viewport: Size<Pixels>) -> Point<Pixels> {
    let min_x = KEEP_VISIBLE - f32::from(size.width);
    let max_x = (f32::from(viewport.width) - KEEP_VISIBLE).max(min_x);
    let max_y = (f32::from(viewport.height) - TITLE_BAR_HEIGHT).max(0.);
    Point::new(
        px(f32::from(origin.x).max(min_x).min(max_x)),
        px(f32::from(origin.y).max(0.).min(max_y)),
    )
}

fn clamp_size(size: Size<Pixels>, viewport: Size<Pixels>) -> Size<Pixels> {
    Size::new(
        px(f32::from(size.width)
            .max(MIN_SIZE.0)
            .min(f32::from(viewport.width))),
        px(f32::from(size.height)
            .max(MIN_SIZE.1)
            .min(f32::from(viewport.height))),
    )
}

impl Render for FilePopup {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (popover, title_bar, border, muted, foreground) = (
            theme.popover,
            theme.title_bar,
            theme.border,
            theme.muted_foreground,
            theme.foreground,
        );
        let kind = file_kind(&self.entry.name, false);
        let tint = icon_color(kind, foreground, muted);
        let icon = icon_path(&self.entry.name, false, false);
        let (_, size) = self.placement();
        let previewable = matches!(self.body, PopupBody::Text(_) | PopupBody::Json(_));

        let header = h_flex()
            .id("file-popup-title")
            .debug_selector(|| "#file-popup-title".to_string())
            .h(px(TITLE_BAR_HEIGHT))
            .flex_shrink_0()
            .items_center()
            .gap(px(8.))
            .px(px(8.))
            .bg(title_bar)
            .border_b_1()
            .border_color(border)
            .cursor_pointer()
            .child(file_icon(icon, tint))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .child(self.entry.name.clone()),
            )
            .child(self.title_actions(previewable, cx))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this: &mut Self, event: &MouseDownEvent, _window, cx| {
                    this.start_drag(event.position, cx);
                }),
            )
            .on_drag(
                PopupDrag {
                    serial: self.serial,
                    resize: false,
                },
                |_, _, _, cx| cx.new(|_| PopupGhost),
            )
            .on_drag_move::<PopupDrag>(cx.listener(
                |this: &mut Self, event: &DragMoveEvent<PopupDrag>, window, cx| {
                    if !event
                        .dragged_item()
                        .downcast_ref::<PopupDrag>()
                        .is_some_and(|drag| drag.owns(this.serial, false))
                    {
                        return;
                    }
                    let viewport = window.viewport_size();
                    this.drag_to(event.event.position, viewport, cx);
                },
            ));

        let inner: gpui_kit::gpui::AnyElement = match &self.body {
            PopupBody::Text(editor) => editor.clone().into_any_element(),
            PopupBody::Json(view) => view.clone().into_any_element(),
            PopupBody::Binary => {
                let owner = self.owner.clone();
                let entry = self.entry.clone();
                v_flex()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(
                        svg()
                            .path(icon_path(&self.entry.name, false, false))
                            .size(px(40.))
                            .text_color(tint),
                    )
                    .child(div().text_sm().child("Can't preview this file"))
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(format!("{} · {}", self.entry.name, format_size(self.entry.len))),
                    )
                    .child(
                        Button::new("file-popup-download")
                            .label("Download")
                            .icon(IconName::Download)
                            .small()
                            .on_click(move |_, _, cx| {
                                let entry = entry.clone();
                                owner.update(cx, |this, cx| this.download(entry.clone(), cx));
                            }),
                    )
                    .into_any_element()
            }
        };
        // The editor fills its parent, so the body must own a definite height.
        let body = div()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .child(inner);

        let grip = div()
            .id("file-popup-resize")
            .debug_selector(|| "#file-popup-resize".to_string())
            .absolute()
            .right(px(0.))
            .bottom(px(0.))
            .w(px(16.))
            .h(px(16.))
            // The bottom-right corner grows down-right, so it wants the
            // nwse-resize cursor (the other diagonal is for the top-right and
            // bottom-left corners).
            .cursor(CursorStyle::ResizeUpLeftDownRight)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this: &mut Self, event: &MouseDownEvent, _window, cx| {
                    this.start_resize(event.position, cx);
                }),
            )
            .on_drag(
                PopupDrag {
                    serial: self.serial,
                    resize: true,
                },
                |_, _, _, cx| cx.new(|_| PopupGhost),
            )
            .on_drag_move::<PopupDrag>(cx.listener(
                |this: &mut Self, event: &DragMoveEvent<PopupDrag>, window, cx| {
                    if !event
                        .dragged_item()
                        .downcast_ref::<PopupDrag>()
                        .is_some_and(|drag| drag.owns(this.serial, true))
                    {
                        return;
                    }
                    let viewport = window.viewport_size();
                    this.resize_to(event.event.position, viewport, cx);
                },
            ));

        let mut surface = v_flex()
            .id("file-popup")
            .debug_selector(|| "#file-popup".to_string())
            .relative()
            .w(size.width)
            .h(size.height)
            .bg(popover)
            .border_1()
            .border_color(border)
            .rounded_lg()
            .overflow_hidden()
            // Clicks, hover and wheel inside the popup must not reach the tree
            // drawn behind it (`HitboxBehavior::BlockMouse`).
            .occlude()
            // Any press anywhere on the surface brings this popup to the front.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this: &mut Self, _, _, cx| this.raise(cx)),
            )
            // The JSON span action is normally handled by the workspace, but
            // this popup is drawn deferred: take it here, hand the tab request
            // to the browser, and stop it so the workspace does not open a
            // second tab.
            .on_action(cx.listener(
                |this: &mut Self, action: &OpenJsonPreview, _window, cx| {
                    let owner = this.owner.clone();
                    let id = cx.entity().entity_id();
                    let title = action.title.to_string();
                    let source = action.source.clone();
                    cx.stop_propagation();
                    owner.update(cx, |this, cx| {
                        this.open_json_in_tab(title, source, cx);
                        this.close_preview(id, cx);
                    });
                },
            ))
            .child(header)
            .child(body);
        if !self.maximized {
            surface = surface.child(grip);
        }
        surface
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::gpui::{anchored, deferred, point};

    fn viewport() -> Size<Pixels> {
        Size::new(px(1280.), px(800.))
    }

    #[test]
    fn dragging_keeps_part_of_the_window_on_screen() {
        let size = Size::new(px(720.), px(480.));
        let far_left = clamp_origin(point(px(-5000.), px(-5000.)), size, viewport());
        assert!(f32::from(far_left.x) >= KEEP_VISIBLE - 720.);
        assert_eq!(f32::from(far_left.y), 0.);

        let far_right = clamp_origin(point(px(5000.), px(5000.)), size, viewport());
        assert_eq!(f32::from(far_right.x), 1280. - KEEP_VISIBLE);
        assert_eq!(f32::from(far_right.y), 800. - TITLE_BAR_HEIGHT);
    }


    #[test]
    fn maximizing_fills_the_browser_pane_and_restoring_undoes_it() {
        let origin = point(px(40.), px(60.));
        let size = Size::new(px(720.), px(480.));
        let pane = Bounds {
            origin: point(px(120.), px(90.)),
            size: Size::new(px(900.), px(700.)),
        };

        let (maximized, maximized_size) =
            placement_of(true, Some(pane), origin, size);
        assert_eq!(f32::from(maximized.x), 120.);
        assert_eq!(f32::from(maximized.y), 90.);
        assert_eq!(f32::from(maximized_size.width), 900.);
        assert_eq!(f32::from(maximized_size.height), 700.);

        // Restoring must not leak the pane geometry into the floating rect.
        let (restored, restored_size) = placement_of(false, Some(pane), origin, size);
        assert_eq!(f32::from(restored.x), 40.);
        assert_eq!(f32::from(restored.y), 60.);
        assert_eq!(f32::from(restored_size.width), 720.);

        // Before the first prepaint there is no pane to maximize into.
        let (fallback, fallback_size) = placement_of(true, None, origin, size);
        assert_eq!(f32::from(fallback.x), 40.);
        assert_eq!(f32::from(fallback_size.width), 720.);
    }

    struct HitProbe {
        under: std::rc::Rc<std::cell::Cell<usize>>,
        over: std::rc::Rc<std::cell::Cell<usize>>,
    }

    impl Render for HitProbe {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let under = self.under.clone();
            let over = self.over.clone();
            div()
                .id("probe-root")
                .size_full()
                .relative()
                .child(
                    div()
                        .id("probe-under")
                        .absolute()
                        .left(px(0.))
                        .top(px(0.))
                        .w(px(600.))
                        .h(px(400.))
                        .on_click(move |_, _, _| under.set(under.get() + 1)),
                )
                .child(
                    deferred(
                        anchored()
                            .position(point(px(100.), px(100.)))
                            .child(
                                div()
                                    .id("probe-over")
                                    .w(px(200.))
                                    .h(px(150.))
                                    .occlude()
                                    .on_click(move |_, _, _| over.set(over.get() + 1)),
                            ),
                    )
                    .with_priority(1),
                )
        }
    }

    #[tokio::test]
    async fn popup_surface_swallows_clicks_instead_of_leaking_them() {
        use gpui_kit::gpui::{
            Modifiers, TestAppContext, VisualTestContext, WindowOptions, point,
        };
        let app = TestAppContext::single();
        app.update(gpui_kit::component::init);
        let under = std::rc::Rc::new(std::cell::Cell::new(0));
        let over = std::rc::Rc::new(std::cell::Cell::new(0));
        let (under_for_view, over_for_view) = (under.clone(), over.clone());
        let (window, _view) = app.update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| {
                cx.new(|_| HitProbe {
                    under: under_for_view.clone(),
                    over: over_for_view.clone(),
                })
            })
            .expect("open test window")
        });
        let cx = VisualTestContext::from_window(window, &app).into_mut();
        cx.run_until_parked();

        // Inside the popup: only the popup reacts.
        cx.simulate_click(point(px(150.), px(130.)), Modifiers::default());
        assert_eq!(over.get(), 1, "the popup itself must receive the click");
        assert_eq!(under.get(), 0, "clicks must not reach the element behind");

        // Outside the popup: the element behind still works.
        cx.simulate_click(point(px(20.), px(20.)), Modifiers::default());
        assert_eq!(under.get(), 1);
        assert_eq!(over.get(), 1);
    }

    #[test]
    fn a_popup_only_follows_its_own_drag() {
        let title_drag = PopupDrag {
            serial: 2,
            resize: false,
        };
        assert!(title_drag.owns(2, false));
        assert!(
            !title_drag.owns(3, false),
            "a sibling popup must ignore this drag"
        );
        assert!(!title_drag.owns(2, true), "a title drag must not resize");
    }

    #[test]
    fn resizing_respects_minimums_and_the_viewport() {
        let shrunk = clamp_size(Size::new(px(10.), px(10.)), viewport());
        assert_eq!(f32::from(shrunk.width), MIN_SIZE.0);
        assert_eq!(f32::from(shrunk.height), MIN_SIZE.1);

        let huge = clamp_size(Size::new(px(9000.), px(9000.)), viewport());
        assert_eq!(f32::from(huge.width), 1280.);
        assert_eq!(f32::from(huge.height), 800.);
    }
}

