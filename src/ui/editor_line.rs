//! One virtualized log row: syntax highlights, caret, and pointer selection.

use std::ops::Range;
use std::rc::Rc;
use std::sync::{
    Arc, atomic::{AtomicBool, Ordering},
};

use gpui_kit::gpui::{
    App, BorderStyle, Bounds, Corners, CursorStyle, DispatchPhase, Edges, Element, ElementId,
    GlobalElementId, HighlightStyle, Hitbox, HitboxBehavior, Hsla, InspectorElementId, LayoutId,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point,
    SharedString, StyledText, Window, point, px, size, transparent_black,
};

/// Shared across visible rows so drag state is coherent between lines.
#[derive(Clone, Default)]
pub struct EditorPointerState {
    pub dragging: Arc<AtomicBool>,
}

/// Vertical rules marking each indentation level of a line.
#[derive(Clone, Copy)]
pub struct IndentGuides {
    /// Columns per indentation level.
    pub width: usize,
    pub color: Hsla,
    /// Leading columns of the original line, when the text handed to the
    /// element was stripped of its indentation (soft wrap).
    pub leading: Option<usize>,
    /// Columns stripped from the text before layout. Guides left of the
    /// layout bounds are placed inside the caller-provided left margin.
    pub offset: usize,
    /// Advance of one stripped column, used to place guides in the margin.
    pub space_width: Pixels,
}

type EditorLinePressFn = Rc<dyn Fn(usize, usize, usize, bool, bool, bool, &mut Window, &mut App)>;
type EditorLineDragFn = Rc<dyn Fn(usize, usize, &mut Window, &mut App)>;
type EditorLineHoverFn = Rc<dyn Fn(usize, usize, &mut Window, &mut App)>;

pub struct EditorLineText {
    id: ElementId,
    line_ix: usize,
    text: SharedString,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    selections: Vec<Range<usize>>,
    carets: Vec<usize>,
    selection_color: Hsla,
    caret_color: Hsla,
    link_range: Option<Range<usize>>,
    link_color: Hsla,
    indent_guides: Option<IndentGuides>,
    pointer: EditorPointerState,
    on_press: EditorLinePressFn,
    on_drag: EditorLineDragFn,
    on_release: Rc<dyn Fn(&mut App)>,
    on_hover: Option<EditorLineHoverFn>,
}

impl EditorLineText {
    pub fn new(
        id: impl Into<ElementId>,
        line_ix: usize,
        text: impl Into<SharedString>,
        pointer: EditorPointerState,
        on_press: impl Fn(usize, usize, usize, bool, bool, bool, &mut Window, &mut App) + 'static,
        on_drag: impl Fn(usize, usize, &mut Window, &mut App) + 'static,
        on_release: impl Fn(&mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            line_ix,
            text: text.into(),
            highlights: Vec::new(),
            selections: Vec::new(),
            carets: Vec::new(),
            selection_color: transparent_black(),
            caret_color: transparent_black(),
            link_range: None,
            link_color: transparent_black(),
            indent_guides: None,
            pointer,
            on_press: Rc::new(on_press),
            on_drag: Rc::new(on_drag),
            on_release: Rc::new(on_release),
            on_hover: None,
        }
    }

    pub fn highlights(mut self, spans: Vec<(Range<usize>, HighlightStyle)>) -> Self {
        self.highlights = spans;
        self
    }

    pub fn selection_ranges(mut self, ranges: Vec<Range<usize>>) -> Self {
        self.selections = ranges;
        self
    }

    pub fn caret_offsets(mut self, offsets: Vec<usize>) -> Self {
        self.carets = offsets;
        self
    }

    pub fn selection_color(mut self, color: Hsla) -> Self {
        self.selection_color = color;
        self
    }

    pub fn caret_color(mut self, color: Hsla) -> Self {
        self.caret_color = color;
        self
    }

    pub fn link_range(mut self, range: Option<Range<usize>>, color: Hsla) -> Self {
        self.link_range = range;
        self.link_color = color;
        self
    }

    pub fn indent_guides(mut self, width: usize, color: Hsla) -> Self {
        self.indent_guides = Some(IndentGuides {
            width,
            color,
            leading: None,
            offset: 0,
            space_width: px(0.),
        });
        self
    }

    /// Guides for a line whose leading indentation was stripped and rendered as
    /// a margin before this element.
    pub fn indent_guides_stripped(
        mut self,
        width: usize,
        color: Hsla,
        leading: usize,
        space_width: Pixels,
    ) -> Self {
        self.indent_guides = Some(IndentGuides {
            width,
            color,
            leading: Some(leading),
            offset: leading,
            space_width,
        });
        self
    }

    pub fn on_hover(
        mut self,
        handler: impl Fn(usize, usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_hover = Some(Rc::new(handler));
        self
    }

    fn build_styled(&self) -> StyledText {
        StyledText::new(self.text.clone()).with_highlights(self.highlights.clone())
    }
}

fn selection_quad_bounds(
    start: Point<Pixels>,
    end: Point<Pixels>,
    bounds: Bounds<Pixels>,
    line_height: Pixels,
) -> Vec<Bounds<Pixels>> {
    if start.y == end.y {
        return vec![Bounds::from_corners(
            start,
            Point::new(end.x, end.y + line_height),
        )];
    }

    let mut quads = vec![Bounds::from_corners(
        start,
        Point::new(bounds.right(), start.y + line_height),
    )];
    if end.y > start.y + line_height {
        quads.push(Bounds::from_corners(
            Point::new(bounds.left(), start.y + line_height),
            Point::new(bounds.right(), end.y),
        ));
    }
    quads.push(Bounds::from_corners(
        Point::new(bounds.left(), end.y),
        Point::new(end.x, end.y + line_height),
    ));
    quads
}

fn paint_selection(
    layout: &gpui_kit::gpui::TextLayout,
    range: Range<usize>,
    color: Hsla,
    window: &mut Window,
) {
    let (Some(start), Some(end)) = (
        layout.position_for_index(range.start),
        layout.position_for_index(range.end),
    ) else {
        return;
    };
    for bounds in selection_quad_bounds(start, end, layout.bounds(), layout.line_height()) {
        window.paint_quad(PaintQuad {
            bounds,
            background: color.into(),
            corner_radii: Corners::default(),
            border_widths: Edges::default(),
            border_color: transparent_black(),
            border_style: BorderStyle::default(),
        });
    }
}

fn paint_caret(
    layout: &gpui_kit::gpui::TextLayout,
    offset: usize,
    color: Hsla,
    window: &mut Window,
) {
    let Some(position) = layout.position_for_index(offset) else {
        return;
    };
    let line_height = layout.line_height();
    let bounds = Bounds::from_corners(
        position,
        Point::new(position.x + gpui_kit::gpui::px(1.), position.y + line_height),
    );
    window.paint_quad(PaintQuad {
        bounds,
        background: color.into(),
        corner_radii: Corners::default(),
        border_widths: Edges::default(),
        border_color: transparent_black(),
        border_style: BorderStyle::default(),
    });
}

fn offset_at(layout: &gpui_kit::gpui::TextLayout, event_position: Point<Pixels>) -> usize {
    layout
        .index_for_position(event_position)
        .unwrap_or_else(|index| index)
}

fn paint_indent_guides(
    layout: &gpui_kit::gpui::TextLayout,
    text_leading: usize,
    guides: IndentGuides,
    window: &mut Window,
) {
    if guides.width == 0 {
        return;
    }
    let bounds = layout.bounds();
    let leading = guides.leading.unwrap_or(text_leading);
    let mut level = 1;
    while level * guides.width < leading {
        let column = level * guides.width;
        let x = if column >= guides.offset {
            match layout.position_for_index(column - guides.offset) {
                Some(position) => position.x,
                None => break,
            }
        } else {
            bounds.left() - guides.space_width * (guides.offset - column) as f32
        };
        window.paint_quad(PaintQuad {
            bounds: Bounds::new(point(x, bounds.top()), size(px(1.), bounds.size.height)),
            background: guides.color.into(),
            corner_radii: Corners::default(),
            border_widths: Edges::default(),
            border_color: transparent_black(),
            border_style: BorderStyle::default(),
        });
        level += 1;
    }
}

impl Element for EditorLineText {
    /// Same `StyledText` through layout, prepaint, and paint so `with_highlights`
    /// runs are not dropped when `request_layout` consumes them.
    type RequestLayoutState = StyledText;
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut styled = self.build_styled();
        let (layout_id, ()) = styled.request_layout(global_id, inspector_id, window, cx);
        (layout_id, styled)
    }

    fn prepaint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        styled: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        styled.prepaint(global_id, inspector_id, bounds, &mut (), window, cx);
        // Hitboxes belong in prepaint. Mouse listeners are paint-only;
        // registering them here panics with "this method can only be called
        // during paint" the first time a preview row is drawn.
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        styled: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        styled.paint(
            global_id,
            inspector_id,
            bounds,
            &mut (),
            &mut (),
            window,
            cx,
        );
        let layout = styled.layout().clone();
        for range in &self.selections {
            paint_selection(&layout, range.clone(), self.selection_color, window);
        }
        for offset in &self.carets {
            paint_caret(&layout, *offset, self.caret_color, window);
        }
        if let Some(range) = self.link_range.clone() {
            paint_selection(&layout, range, self.link_color, window);
            window.set_cursor_style(CursorStyle::PointingHand, hitbox);
        }
        if let Some(guides) = self.indent_guides {
            let leading = self.text.len() - self.text.trim_start().len();
            paint_indent_guides(&layout, leading, guides, window);
        }

        let layout_press = layout.clone();
        let layout_drag = layout.clone();
        let line_ix = self.line_ix;
        let on_press = self.on_press.clone();
        let on_drag = self.on_drag.clone();
        let on_release = self.on_release.clone();
        let on_hover = self.on_hover.clone();
        let dragging_down = self.pointer.dragging.clone();
        let dragging_move = self.pointer.dragging.clone();
        let dragging_up = self.pointer.dragging.clone();
        let hitbox = hitbox.clone();

        window.on_mouse_event({
            let hitbox = hitbox.clone();
            move |event: &MouseDownEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                    return;
                }
                if !hitbox.is_hovered(window) {
                    return;
                }
                dragging_down.store(true, Ordering::Release);
                let offset = offset_at(&layout_press, event.position);
                let alt = event.modifiers.alt;
                let secondary = event.modifiers.secondary(cx);
                on_press(
                    line_ix,
                    offset,
                    event.click_count,
                    event.modifiers.shift,
                    alt,
                    secondary,
                    window,
                    cx,
                );
                window.refresh();
            }
        });

        window.on_mouse_event({
            let hitbox = hitbox.clone();
            let layout_hover = layout.clone();
            move |event: &MouseMoveEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble {
                    return;
                }
                if event.pressed_button.is_none() && hitbox.is_hovered(window) {
                    if let Some(handler) = on_hover.as_ref() {
                        let offset = offset_at(&layout_hover, event.position);
                        handler(line_ix, offset, window, cx);
                    }
                }
                if !dragging_move.load(Ordering::Acquire) {
                    return;
                }
                if event.pressed_button != Some(MouseButton::Left) {
                    return;
                }
                if !hitbox.is_hovered(window) {
                    return;
                }
                let offset = offset_at(&layout_drag, event.position);
                on_drag(line_ix, offset, window, cx);
                window.refresh();
            }
        });

        window.on_mouse_event(move |_: &MouseUpEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            if dragging_up.swap(false, Ordering::AcqRel) {
                on_release(cx);
                window.refresh();
            }
        });
    }
}
