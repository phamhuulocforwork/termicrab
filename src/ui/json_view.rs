//! JSON preview (tab and popup): one formatted text view with fold chevrons,
//! indent guides, and optional soft wrap.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use gpui_kit::base::{Scrollbar, ScrollbarMode};
use gpui_kit::gpui::prelude::*;
use gpui_kit::gpui::{
    AnyElement, ClipboardItem, Context, HighlightStyle, Hsla, KeyBinding, KeyDownEvent,
    ListAlignment, ListState, Pixels, Render, ScrollDelta, ScrollEvent, ScrollStrategy,
    SharedString, TextRun, UniformListScrollHandle, Window, div, list, px, uniform_list,
};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, Icon, IconName, h_flex, v_flex};
use serde_json::Value;

use super::editor_actions::{
    EditorCopySelection, EditorPageDown, EditorPageUp, EditorSelectAll, EditorZoomIn,
    EditorZoomOut, ToggleSoftWrap,
};
use super::editor_caret::{
    CaretSelection, TextPoint, caret_head_for_keystroke, caret_offset_on_line, clamp_offset,
    copy_between, move_document_end, move_document_start, selection_range_on_line, word_range_at,
};
use super::editor_line::{EditorLineText, EditorPointerState};
use crate::editor::{Document, FoldRange, HighlightColors, JsonToken, format_json};
use crate::settings::{JsonIndent, JsonPreviewSettings, Settings};
use crate::ssh::sftp::SftpClient;

/// Popup previews read the whole file: JSON cannot be parsed incrementally.
pub const JSON_PREVIEW_MAX: u64 = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VisibleLine {
    pub doc_line: usize,
    pub folded: bool,
}

/// Collapse folded ranges: a folded value keeps its opening line and hides
/// everything through its closing line.
fn compute_visible(
    line_count: usize,
    folds: &[FoldRange],
    folded: &HashSet<String>,
) -> Vec<VisibleLine> {
    let mut starts: HashMap<usize, &FoldRange> = HashMap::new();
    for fold in folds {
        if fold.end_line > fold.start_line {
            starts.entry(fold.start_line).or_insert(fold);
        }
    }
    let mut visible = Vec::new();
    let mut line = 0;
    while line < line_count {
        if let Some(fold) = starts.get(&line) {
            if folded.contains(&fold.pointer) {
                visible.push(VisibleLine {
                    doc_line: line,
                    folded: true,
                });
                line = fold.end_line + 1;
                continue;
            }
        }
        visible.push(VisibleLine {
            doc_line: line,
            folded: false,
        });
        line += 1;
    }
    visible
}

type JsonLineTokenMap = Arc<Vec<Vec<(Range<usize>, JsonToken)>>>;

pub struct JsonView {
    original_source: Arc<str>,
    parsed: Option<Arc<Value>>,
    parse_error: Option<String>,
    prefs: JsonPreviewSettings,
    document: Option<Arc<Document>>,
    tokens: Option<JsonLineTokenMap>,
    folds: Arc<Vec<FoldRange>>,
    folded: HashSet<String>,
    visible: Arc<Vec<VisibleLine>>,
    format_generation: u64,
    formatting: bool,
    parsing: bool,
    loading: bool,
    compact: bool,
    soft_wrap: bool,
    pane_focus: gpui_kit::gpui::FocusHandle,
    scroll: UniformListScrollHandle,
    list_state: ListState,
    scroll_top_line: usize,
    caret: Option<CaretSelection>,
    preferred_column: usize,
    pointer: EditorPointerState,
    /// Transient Ctrl +/- zoom steps on top of the configured font size.
    zoom_steps: i32,
}

impl JsonView {
    pub fn new(source: Arc<str>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut view = Self::build(Arc::from(""), false, cx);
        view.original_source = source;
        view.start_parse(cx);
        view
    }

    /// Popup variant: no settings sidebar or footer, just a slim toolbar.
    pub fn compact(source: Arc<str>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut view = Self::build(Arc::from(""), true, cx);
        view.original_source = source;
        view.start_parse(cx);
        view
    }

    /// Popup variant that reads the file through the SFTP connection.
    pub fn from_client(
        client: SftpClient,
        path: SharedString,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self::build(Arc::from(""), true, cx);
        view.load_from_client(client, path, cx);
        view
    }

    fn build(source: Arc<str>, compact: bool, cx: &mut Context<Self>) -> Self {
        let settings = Settings::load();
        let prefs = settings.json_preview.clone();
        let soft_wrap = false;
        let view = Self {
            original_source: source,
            parsed: None,
            parse_error: None,
            prefs,
            document: None,
            tokens: None,
            folds: Arc::new(Vec::new()),
            folded: HashSet::new(),
            visible: Arc::new(Vec::new()),
            format_generation: 0,
            formatting: false,
            parsing: true,
            loading: false,
            compact,
            soft_wrap,
            pane_focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            list_state: ListState::new(0, ListAlignment::Top, px(600.)),
            scroll_top_line: 0,
            caret: None,
            preferred_column: 0,
            pointer: EditorPointerState::default(),
            zoom_steps: 0,
        };
        cx.bind_keys([
            KeyBinding::new("pageup", EditorPageUp, Some("Editor")),
            KeyBinding::new("pagedown", EditorPageDown, Some("Editor")),
            KeyBinding::new("ctrl-c", EditorCopySelection, Some("Editor")),
            KeyBinding::new("cmd-c", EditorCopySelection, Some("Editor")),
            KeyBinding::new("ctrl-a", EditorSelectAll, Some("Editor")),
            KeyBinding::new("cmd-a", EditorSelectAll, Some("Editor")),
            KeyBinding::new("alt-z", ToggleSoftWrap, Some("Editor")),
            KeyBinding::new("ctrl-=", EditorZoomIn, Some("Editor")),
            KeyBinding::new("ctrl-+", EditorZoomIn, Some("Editor")),
            KeyBinding::new("ctrl--", EditorZoomOut, Some("Editor")),
        ]);
        view
    }

    pub fn pane_focus(&self) -> gpui_kit::gpui::FocusHandle {
        self.pane_focus.clone()
    }

    fn zoom(&mut self, steps: i32, cx: &mut Context<Self>) {
        let base = Settings::load().editor_font_size_px();
        let next = self.zoom_steps.saturating_add(steps);
        // Stop at the clamp instead of piling up invisible steps that would
        // have to be undone before the size moves again.
        if super::editor_view::zoomed_font_size(base, next)
            != super::editor_view::zoomed_font_size(base, self.zoom_steps)
        {
            self.zoom_steps = next;
            cx.notify();
        }
    }

    /// Current JSON text, for callers that open it in a tab.
    pub fn source(&self) -> Arc<str> {
        self.original_source.clone()
    }

    fn load_from_client(
        &mut self,
        client: SftpClient,
        path: SharedString,
        cx: &mut Context<Self>,
    ) {
        self.loading = true;
        cx.spawn(async move |this, cx| {
            let bytes = match client.metadata(&path).await {
                Ok(meta) => {
                    let len = meta.len.min(JSON_PREVIEW_MAX) as usize;
                    client.read_range(&path, 0, len).await
                }
                Err(err) => Err(err),
            };
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                match bytes {
                    Ok(bytes) => {
                        let text = String::from_utf8_lossy(&bytes).into_owned();
                        this.original_source = Arc::from(text.as_str());
                        this.start_parse(cx);
                    }
                    Err(err) => {
                        this.parse_error = Some(err.to_string());
                        this.parsing = false;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn persist_prefs(&self) {
        let mut settings = Settings::load();
        settings.json_preview = self.prefs.clone();
        let _ = settings.save();
    }

    fn set_prefs(&mut self, prefs: JsonPreviewSettings, cx: &mut Context<Self>) {
        self.prefs = prefs;
        self.persist_prefs();
        self.rebuild_output(cx);
    }

    fn toggle_soft_wrap(&mut self, cx: &mut Context<Self>) {
        self.soft_wrap = !self.soft_wrap;
        // The wrapped list measures items itself; reset so heights are fresh.
        self.list_state.reset(self.visible.len());
        cx.notify();
    }

    fn start_parse(&mut self, cx: &mut Context<Self>) {
        self.parsing = true;
        self.parse_error = None;
        let source = self.original_source.clone();
        cx.spawn(async move |this, cx| {
            let result = tokio::task::spawn_blocking(move || {
                let v: Value = serde_json::from_str(&source)?;
                Ok::<_, serde_json::Error>(Arc::new(v))
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.parsing = false;
                match result {
                    Ok(Ok(value)) => {
                        this.parse_error = None;
                        this.parsed = Some(value);
                        this.rebuild_output(cx);
                    }
                    Ok(Err(err)) => {
                        this.parse_error = Some(err.to_string());
                        this.parsed = None;
                        this.document = Some(Arc::new(Document::from_bytes(
                            "json-preview",
                            this.original_source.as_bytes(),
                        )));
                        this.tokens = Some(Arc::new(Vec::new()));
                        this.folds = Arc::new(Vec::new());
                        this.rebuild_visible();
                    }
                    Err(err) => {
                        this.parse_error = Some(err.to_string());
                        this.formatting = false;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn rebuild_output(&mut self, cx: &mut Context<Self>) {
        let Some(value) = self.parsed.clone() else {
            return;
        };
        self.format_generation = self.format_generation.wrapping_add(1);
        let generation = self.format_generation;
        self.formatting = true;
        let prefs = self.prefs.clone();
        cx.spawn(async move |this, cx| {
            let built = tokio::task::spawn_blocking(move || {
                let formatted = format_json(&value, &prefs);
                let doc = Document::from_bytes("json-preview", formatted.text.as_bytes());
                (
                    Arc::new(doc),
                    Arc::new(formatted.tokens),
                    Arc::new(formatted.folds),
                )
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                if this.format_generation != generation {
                    return;
                }
                this.formatting = false;
                if let Ok((doc, tokens, folds)) = built {
                    this.document = Some(doc);
                    this.tokens = Some(tokens);
                    this.folds = folds;
                    this.rebuild_visible();
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn rebuild_visible(&mut self) {
        let line_count = self
            .document
            .as_ref()
            .map(|doc| doc.line_count())
            .unwrap_or(0);
        self.visible = Arc::new(compute_visible(line_count, &self.folds, &self.folded));
        self.list_state.reset(self.visible.len());
    }

    fn visible_index_of(&self, doc_line: usize) -> Option<usize> {
        let ix = self
            .visible
            .partition_point(|line| line.doc_line < doc_line);
        self.visible
            .get(ix)
            .filter(|line| line.doc_line == doc_line)
            .map(|_| ix)
    }

    /// Unfold every collapsed range that hides `doc_line`.
    fn unfold_line(&mut self, doc_line: usize) {
        let hidden_by: Vec<String> = self
            .folds
            .iter()
            .filter(|fold| {
                self.folded.contains(&fold.pointer)
                    && fold.start_line < doc_line
                    && doc_line <= fold.end_line
            })
            .map(|fold| fold.pointer.clone())
            .collect();
        if hidden_by.is_empty() {
            return;
        }
        for pointer in hidden_by {
            self.folded.remove(&pointer);
        }
        self.rebuild_visible();
    }

    fn toggle_fold(&mut self, pointer: String, cx: &mut Context<Self>) {
        if !self.folded.remove(&pointer) {
            self.folded.insert(pointer);
        }
        self.rebuild_visible();
        cx.notify();
    }

    fn scroll_to_doc_line(&self, doc_line: usize, strategy: ScrollStrategy) {
        let Some(ix) = self.visible_index_of(doc_line) else {
            return;
        };
        if self.soft_wrap {
            self.list_state.scroll_to_reveal_item(ix);
        } else {
            self.scroll.scroll_to_item(ix, strategy);
        }
    }

    fn page_scroll(&mut self, direction: isize, window: &Window, cx: &mut Context<Self>) {
        let line_height = f32::from(window.line_height()).max(1.);
        let viewport = f32::from(window.viewport_size().height);
        let page = (viewport / line_height).floor().max(1.) as usize;
        let page = page.clamp(8, 200);
        if self.soft_wrap {
            self.list_state
                .scroll_by(px(direction as f32 * viewport));
            return;
        }
        let max = self.visible.len().saturating_sub(1);
        let next = if direction < 0 {
            self.scroll_top_line.saturating_sub(page)
        } else {
            (self.scroll_top_line + page).min(max)
        };
        self.scroll_top_line = next;
        self.scroll.scroll_to_item(next, ScrollStrategy::Top);
        cx.notify();
    }

    fn on_uniform_scroll(&mut self, event: &ScrollEvent, window: &Window) {
        let lines = match event.delta {
            ScrollDelta::Lines(lines) => lines.y,
            ScrollDelta::Pixels(pixels) => f32::from(pixels.y) / f32::from(window.line_height()),
        };
        let max = self.visible.len().saturating_sub(1);
        if lines < 0. {
            self.scroll_top_line = self.scroll_top_line.saturating_sub((-lines) as usize);
        } else if lines > 0. {
            self.scroll_top_line = (self.scroll_top_line + lines as usize).min(max);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn on_line_press(
        &mut self,
        line: usize,
        offset: usize,
        click_count: usize,
        shift: bool,
        _secondary: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(document) = self.document.as_ref() else {
            return;
        };
        self.pane_focus.focus(window, cx);
        let head = clamp_offset(document, TextPoint { line, offset });
        if click_count >= 2 {
            // Double click: select the word under the cursor.
            let text = document.line_str(line).unwrap_or_default();
            let word = word_range_at(&text, head.offset);
            let anchor = TextPoint {
                line,
                offset: word.start,
            };
            let head = TextPoint {
                line,
                offset: word.end,
            };
            self.caret = Some(CaretSelection { anchor, head });
            self.preferred_column = anchor.offset;
            self.unfold_line(line);
            cx.notify();
            return;
        }
        self.caret = Some(if shift {
            let anchor = self.caret.map(|s| s.anchor).unwrap_or(head);
            CaretSelection { anchor, head }
        } else {
            CaretSelection::collapsed_at(head)
        });
        self.preferred_column = head.offset;
        self.unfold_line(head.line);
        self.scroll_to_doc_line(head.line, ScrollStrategy::Center);
        cx.notify();
    }

    fn on_line_drag(&mut self, line: usize, offset: usize, cx: &mut Context<Self>) {
        let Some(document) = self.document.as_ref() else {
            return;
        };
        let Some(selection) = self.caret else {
            return;
        };
        let head = clamp_offset(document, TextPoint { line, offset });
        self.caret = Some(CaretSelection {
            anchor: selection.anchor,
            head,
        });
        self.preferred_column = head.offset;
        cx.notify();
    }

    fn handle_caret_key(&mut self, stroke: &gpui_kit::gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        let Some(document) = self.document.clone() else {
            return false;
        };
        let extend = stroke.modifiers.shift;
        let head = self.caret.map(|s| s.head).unwrap_or(TextPoint {
            line: 0,
            offset: 0,
        });
        let is_mac = cx.platform_info().is_mac();
        let Some(new_head) = caret_head_for_keystroke(
            &document,
            stroke,
            head,
            self.preferred_column,
            is_mac,
        ) else {
            return false;
        };
        let new_head = clamp_offset(&document, new_head);
        self.preferred_column = new_head.offset;
        self.caret = Some(if extend {
            let anchor = self.caret.map(|s| s.anchor).unwrap_or(new_head);
            CaretSelection { anchor, head: new_head }
        } else {
            CaretSelection::collapsed_at(new_head)
        });
        self.unfold_line(new_head.line);
        self.scroll_to_doc_line(new_head.line, ScrollStrategy::Center);
        cx.notify();
        true
    }

    fn copy_selection(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(document) = self.document.as_ref() else {
            return false;
        };
        let Some(selection) = self.caret else {
            return false;
        };
        let Some(text) = copy_between(document, selection) else {
            return false;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        true
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        let Some(document) = self.document.as_ref() else {
            return;
        };
        let anchor = move_document_start();
        let head = move_document_end(document);
        self.caret = Some(CaretSelection { anchor, head });
        self.preferred_column = head.offset;
        self.scroll_to_doc_line(head.line, ScrollStrategy::Center);
        cx.notify();
    }

    fn indent_width(&self) -> usize {
        match self.prefs.indent {
            JsonIndent::Two => 2,
            JsonIndent::Four => 4,
            JsonIndent::Tab => 1,
        }
    }

    fn token_style(token: JsonToken, colors: HighlightColors, muted: Hsla) -> HighlightStyle {
        HighlightStyle {
            color: Some(match token {
                JsonToken::Key => colors.key,
                JsonToken::String => colors.string,
                JsonToken::Number => colors.number,
                JsonToken::Bool => colors.boolean,
                JsonToken::Null => muted,
            }),
            ..Default::default()
        }
    }

    fn indent_buttons(&self, cx: &mut Context<Self>) -> AnyElement {
        let current = self.prefs.indent;
        h_flex()
            .gap_1()
            .children(
                [
                    (JsonIndent::Two, "2"),
                    (JsonIndent::Four, "4"),
                    (JsonIndent::Tab, "Tab"),
                ]
                .into_iter()
                .enumerate()
                .map(|(index, (indent, label))| {
                    Button::new(("json-indent", index))
                        .label(label)
                        .when(current != indent, |b| b.ghost())
                        .cursor_pointer()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let mut p = this.prefs.clone();
                            p.indent = indent;
                            this.set_prefs(p, cx);
                        }))
                        .into_any_element()
                }),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn line_render(
        &self,
        cx: &Context<Self>,
        colors: HighlightColors,
        muted: Hsla,
        selection_color: Hsla,
        caret_color: Hsla,
        foreground: Hsla,
        guide_color: Hsla,
    ) -> LineRender {
        let mut fold_at: HashMap<usize, FoldRange> = HashMap::new();
        for fold in self.folds.iter() {
            fold_at.entry(fold.start_line).or_insert_with(|| fold.clone());
        }
        LineRender {
            document: self
                .document
                .clone()
                .unwrap_or_else(|| Arc::new(Document::from_bytes("json-preview", b"Loading..."))),
            tokens: self.tokens.clone().unwrap_or_default(),
            visible: self.visible.clone(),
            fold_at: Arc::new(fold_at),
            folded: Arc::new(self.folded.clone()),
            caret: self.caret,
            colors,
            muted,
            selection_color,
            caret_color,
            foreground,
            guide_color,
            indent_width: self.indent_width(),
            wrap: self.soft_wrap,
            pointer: self.pointer.clone(),
            entity: cx.entity(),
        }
    }
}

/// Width of `text` in the current text style.
fn text_width(text: &str, window: &Window) -> Pixels {
    let style = window.text_style();
    let font_size = style.font_size.to_pixels(window.rem_size());
    let run = TextRun {
        len: text.len(),
        font: style.font(),
        color: style.color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_line(
            SharedString::from(text.to_string()),
            font_size,
            &[run],
            None,
        )
        .width
}

#[derive(Clone)]
struct LineRender {
    document: Arc<Document>,
    tokens: JsonLineTokenMap,
    visible: Arc<Vec<VisibleLine>>,
    fold_at: Arc<HashMap<usize, FoldRange>>,
    folded: Arc<HashSet<String>>,
    caret: Option<CaretSelection>,
    colors: HighlightColors,
    muted: Hsla,
    selection_color: Hsla,
    caret_color: Hsla,
    foreground: Hsla,
    guide_color: Hsla,
    indent_width: usize,
    wrap: bool,
    pointer: EditorPointerState,
    entity: gpui_kit::gpui::Entity<JsonView>,
}

impl LineRender {
    fn row(&self, ix: usize, window: &mut Window) -> AnyElement {
        let Some(visible) = self.visible.get(ix) else {
            return div().into_any_element();
        };
        let doc_line = visible.doc_line;
        let full_text = self.document.line_str(doc_line).unwrap_or_default();
        let line_tokens = self.tokens.get(doc_line).cloned().unwrap_or_default();
        let mut spans: Vec<(Range<usize>, HighlightStyle)> = line_tokens
            .into_iter()
            .map(|(range, token)| (range, JsonView::token_style(token, self.colors, self.muted)))
            .collect();
        let mut line_selection = self
            .caret
            .and_then(|s| selection_range_on_line(&self.document, s, doc_line));
        let mut caret_at = self.caret.and_then(|s| caret_offset_on_line(s, doc_line));

        // Soft wrap: strip the leading indentation and render it as a left
        // margin, so continuation rows align under the line's indent instead
        // of running under the indent guides at column 0.
        let stripped = if self.wrap {
            full_text.len() - full_text.trim_start().len()
        } else {
            0
        };
        let margin = if stripped > 0 {
            text_width(&full_text[..stripped], window)
        } else {
            px(0.)
        };
        if stripped > 0 {
            let shift = |range: Range<usize>| -> Option<Range<usize>> {
                let start = range.start.saturating_sub(stripped);
                let end = range.end.saturating_sub(stripped);
                (end > start).then_some(start..end)
            };
            spans = spans
                .into_iter()
                .filter_map(|(range, style)| shift(range).map(|range| (range, style)))
                .collect();
            line_selection = line_selection.and_then(shift);
            caret_at = caret_at.map(|offset| offset.saturating_sub(stripped));
        }
        let text = SharedString::from(full_text[stripped..].to_string());

        let press_entity = self.entity.clone();
        let drag_entity = self.entity.clone();
        let line_el = EditorLineText::new(
            ("json-line", doc_line),
            doc_line,
            text,
            self.pointer.clone(),
            move |line, offset, click_count, shift, secondary, window, cx| {
                press_entity.update(cx, |view, cx| {
                    view.on_line_press(
                        line,
                        offset + stripped,
                        click_count,
                        shift,
                        secondary,
                        window,
                        cx,
                    )
                });
            },
            move |line, offset, _window, cx| {
                drag_entity.update(cx, |view, cx| view.on_line_drag(line, offset + stripped, cx));
            },
            move |cx| {
                let _ = cx;
            },
        )
        .highlights(spans)
        .selection_range(line_selection)
        .caret_at(caret_at)
        .selection_color(self.selection_color)
        .caret_color(self.caret_color);
        let line_el = if stripped > 0 {
            line_el.indent_guides_stripped(
                self.indent_width,
                self.guide_color,
                stripped,
                margin / stripped as f32,
            )
        } else {
            line_el.indent_guides(self.indent_width, self.guide_color)
        };

        let chevron: AnyElement = match self.fold_at.get(&doc_line) {
            Some(fold) => {
                let is_folded = self.folded.contains(&fold.pointer);
                let pointer = fold.pointer.clone();
                let entity = self.entity.clone();
                let muted = self.muted;
                div()
                    .id(("json-fold", doc_line))
                    .size(px(18.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(move |style| style.bg(muted.opacity(0.15)))
                    .child(
                        Icon::new(if is_folded {
                            IconName::ChevronRight
                        } else {
                            IconName::ChevronDown
                        })
                        .text_color(muted)
                        .size(px(12.)),
                    )
                    .on_click(move |_, _, cx| {
                        let pointer = pointer.clone();
                        entity.update(cx, |view, cx| view.toggle_fold(pointer, cx));
                    })
                    .into_any_element()
            }
            None => div().w(px(18.)).flex_shrink_0().into_any_element(),
        };

        h_flex()
            .w_full()
            .px_3()
            .gap(px(8.))
            .items_start()
            .text_color(self.foreground)
            .child(
                div()
                    .w(px(48.))
                    .flex_shrink_0()
                    .text_right()
                    .text_xs()
                    .text_color(self.muted)
                    .child(format!("{}", doc_line + 1)),
            )
            .child(chevron)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when(!self.wrap, |d| d.overflow_hidden().whitespace_nowrap())
                    .when(stripped > 0, |d| d.ml(margin))
                    .cursor_text()
                    .child(line_el),
            )
            .when(visible.folded, |d| {
                d.child(div().text_color(self.muted).child("…"))
            })
            .into_any_element()
    }
}

impl Render for JsonView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let border = theme.border;
        let muted = theme.muted_foreground;
        let colors = HighlightColors::default();
        let selection_color = theme.tokens.selection.color;
        let caret_color = theme.foreground;
        let foreground = theme.foreground;
        let background = theme.background;

        let status = if self.loading {
            "Loading…".to_string()
        } else if self.parsing {
            "Parsing…".to_string()
        } else if self.formatting {
            "Formatting…".to_string()
        } else {
            self.parse_error.clone().unwrap_or_default()
        };

        let bytes = self.original_source.len();
        let footer_stats = match &self.document {
            Some(doc) => format!(
                "{bytes} bytes · {} lines · {} folds",
                doc.line_count(),
                self.folds.len()
            ),
            None => format!("{bytes} bytes"),
        };

        let prefs = self.prefs.clone();
        let indent_buttons = self.indent_buttons(cx);

        let wrap_button = Button::new("json-wrap")
            .icon(Icon::default().data(include_bytes!("../../assets/icons/text-wrap.svg")))
            .tooltip("Toggle soft wrap (Alt+Z)")
            .when(!self.soft_wrap, |button| button.ghost())
            .cursor_pointer()
            .compact()
            .on_click(cx.listener(|this, _, _, cx| this.toggle_soft_wrap(cx)))
            .into_any_element();

        let settings_panel = v_flex()
            .w(px(240.))
            .flex_shrink_0()
            .h_full()
            .border_l_1()
            .border_color(border)
            .p_3()
            .gap_3()
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui_kit::gpui::FontWeight::SEMIBOLD)
                    .child("Formatting"),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(div().text_xs().text_color(muted).child("Indentation"))
                    .child(indent_buttons),
            )
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_sm().child("Soft wrap"))
                    .child(
                        Switch::new("json-soft-wrap")
                            .checked(self.soft_wrap)
                            .on_click(cx.listener(|this, _checked: &bool, _, cx| {
                                this.toggle_soft_wrap(cx);
                            })),
                    ),
            )
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_sm().child("Sort keys"))
                    .child(
                        Switch::new("json-sort-keys")
                            .checked(prefs.sort_keys)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                let mut p = this.prefs.clone();
                                p.sort_keys = *checked;
                                this.set_prefs(p, cx);
                            })),
                    ),
            )
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_sm().child("URL decode"))
                    .child(
                        Switch::new("json-url-decode")
                            .checked(prefs.url_decode)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                let mut p = this.prefs.clone();
                                p.url_decode = *checked;
                                this.set_prefs(p, cx);
                            })),
                    ),
            );

        let body = self.preview_body(
            cx,
            colors,
            muted,
            selection_color,
            caret_color,
            foreground,
            border,
            background,
        );

        let footer = h_flex()
            .justify_between()
            .px_3()
            .py_1()
            .border_t_1()
            .border_color(border)
            .text_xs()
            .text_color(muted)
            .child(footer_stats)
            .child(status);

        let toolbar = h_flex()
            .px_3()
            .py_1()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(border)
            .child(wrap_button)
            .child(self.indent_buttons(cx));

        let content: AnyElement = if self.compact {
            v_flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .child(toolbar)
                .child(body)
                .into_any_element()
        } else {
            h_flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .child(
                    v_flex()
                        .flex_1()
                        .h_full()
                        .min_w_0()
                        .min_h_0()
                        .overflow_hidden()
                        .child(body)
                        .child(footer),
                )
                .child(settings_panel)
                .into_any_element()
        };

        let font_settings = Settings::load();
        let font_size = super::editor_view::zoomed_font_size(
            font_settings.editor_font_size_px(),
            self.zoom_steps,
        );
        v_flex()
            .id("json-view")
            .size_full()
            .min_h_0()
            .font_family(font_settings.editor_font_family())
            .text_size(px(font_size))
            .font_weight(font_settings.editor_font_weight.to_gpui())
            .line_height(px(font_size * font_settings.editor_line_height.factor()))
            .track_focus(&self.pane_focus)
            .key_context("Editor")
            .on_action(cx.listener(|this, _: &EditorPageUp, window, cx| {
                this.page_scroll(-1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &EditorPageDown, window, cx| {
                this.page_scroll(1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &EditorCopySelection, _, cx| {
                if !this.copy_selection(cx) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &EditorSelectAll, _, cx| this.select_all(cx)))
            .on_action(cx.listener(|this, _: &ToggleSoftWrap, _, cx| {
                this.toggle_soft_wrap(cx);
            }))
            .on_action(cx.listener(|this, _: &EditorZoomIn, _, cx| this.zoom(1, cx)))
            .on_action(cx.listener(|this, _: &EditorZoomOut, _, cx| this.zoom(-1, cx)))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if this.handle_caret_key(&event.keystroke, cx) {
                    cx.stop_propagation();
                }
            }))
            .child(content)
    }
}

impl JsonView {
    #[allow(clippy::too_many_arguments)]
    fn preview_body(
        &mut self,
        cx: &mut Context<Self>,
        colors: HighlightColors,
        muted: Hsla,
        selection_color: Hsla,
        caret_color: Hsla,
        foreground: Hsla,
        border: Hsla,
        background: Hsla,
    ) -> AnyElement {
        let render = self.line_render(
            cx,
            colors,
            muted,
            selection_color,
            caret_color,
            foreground,
            border,
        );
        let list: AnyElement = if self.soft_wrap {
            let state = self.list_state.clone();
            list(state, move |ix, window, _cx| render.row(ix, window))
                .flex_1()
                .into_any_element()
        } else {
            let count = render.visible.len();
            let width_item = self
                .document
                .as_ref()
                .map(|doc| doc.index.longest_line.min(doc.line_count().saturating_sub(1)))
                .unwrap_or(0);
            let scroll = self.scroll.clone();
            let mut list = uniform_list("json-raw-lines", count, move |visible, window, _cx| {
                visible
                    .map(|ix| render.row(ix, window))
                    .collect::<Vec<_>>()
            })
            .flex_1()
            .track_scroll(&scroll)
            .with_horizontal_sizing_behavior(
                gpui_kit::gpui::ListHorizontalSizingBehavior::Unconstrained,
            );
            if count > 0 {
                list = list.with_width_from_item(Some(width_item));
            }
            list.on_scroll(cx.listener(|this, event: &ScrollEvent, window, _cx| {
                this.on_uniform_scroll(event, window);
            }))
            .into_any_element()
        };

        let vertical: AnyElement = if self.soft_wrap {
            Scrollbar::vertical(&self.list_state)
                .mode(ScrollbarMode::Always)
                .into_any_element()
        } else {
            Scrollbar::vertical(&self.scroll)
                .mode(ScrollbarMode::Always)
                .into_any_element()
        };

        v_flex()
            .id("json-preview-list")
            .debug_selector(|| "#json-preview-list".to_string())
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .bg(background)
            .child(list)
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .child(vertical),
            )
            .when(!self.soft_wrap, |d| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .child(Scrollbar::horizontal(&self.scroll).mode(ScrollbarMode::Always)),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::gpui::{TestAppContext, VisualTestContext};

    fn fold(start_line: usize, end_line: usize, pointer: &str) -> FoldRange {
        FoldRange {
            start_line,
            end_line,
            pointer: pointer.to_string(),
        }
    }

    #[test]
    fn folded_ranges_collapse_into_the_opening_line() {
        let folds = vec![fold(1, 3, "/a"), fold(4, 7, "/c"), fold(0, 8, "")];
        let folded: HashSet<String> = ["/a".to_string()].into_iter().collect();
        let visible = compute_visible(9, &folds, &folded);
        let lines: Vec<(usize, bool)> = visible
            .iter()
            .map(|line| (line.doc_line, line.folded))
            .collect();
        assert_eq!(
            lines,
            vec![(0, false), (1, true), (4, false), (5, false), (6, false), (7, false), (8, false)]
        );
    }

    #[test]
    fn folded_parent_hides_nested_folds() {
        let folds = vec![fold(1, 3, "/a"), fold(0, 8, "")];
        let folded: HashSet<String> = ["".to_string()].into_iter().collect();
        let visible = compute_visible(9, &folds, &folded);
        assert_eq!(visible.len(), 1);
        assert!(visible[0].folded);
    }

    #[tokio::test]
    async fn preview_list_fills_the_pane_height() {
        let _guard = tokio::runtime::Handle::current().enter();
        let cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let (window, _view) = cx.update(|cx| {
            gpui_kit::open_window(gpui_kit::gpui::WindowOptions::default(), cx, |window, cx| {
                cx.new(|cx| JsonView::new(Arc::from(r#"{"a":1,"b":[1,2]}"#), window, cx))
            })
            .expect("open test window")
        });
        let cx = VisualTestContext::from_window(window, &cx).into_mut();
        cx.run_until_parked();

        let list = cx
            .debug_bounds("#json-preview-list")
            .expect("preview list must be rendered");
        assert!(
            list.size.height > px(200.),
            "preview list collapsed instead of filling the pane: {list:?}"
        );
    }
}
