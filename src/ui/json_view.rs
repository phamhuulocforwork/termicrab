//! JSON preview (tab and popup): one formatted text view with fold chevrons,
//! indent guides, and optional soft wrap.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use gpui_kit::base::{Scrollbar, ScrollbarMode};
use gpui_kit::gpui::prelude::*;
use gpui_kit::gpui::{
    AnyElement, ClipboardItem, Context, HighlightStyle, Hsla, KeyDownEvent, ListAlignment,
    ListState, Pixels, Render, ScrollDelta, ScrollEvent, ScrollStrategy, SharedString, TextRun,
    UniformListScrollHandle, Window, div, list, px, uniform_list,
};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, Icon, IconName, h_flex, v_flex};
use serde_json::Value;

use super::editor_actions::{
    EditorAddCursorAbove, EditorAddCursorBelow, EditorAddNextOccurrence, EditorCopySelection,
    EditorPageDown, EditorPageUp, EditorSelectAll, EditorSelectAllOccurrences, EditorZoomIn,
    EditorZoomOut, ToggleSoftWrap, editor_key_bindings,
};
use super::editor_caret::{
    CaretSelection, Cursors, TextPoint, add_cursor_vertical as push_cursor_vertical,
    caret_offsets_on_line, clamp_offset, copy_text, find_all_occurrences, find_next_occurrence,
    move_document_end, move_document_start, occurrence_seed, ordered_span,
    selection_ranges_on_line, word_range_at,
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
    cursors: Cursors,
    /// Bumped on cursor changes so background occurrence scans can drop stale
    /// results.
    cursor_epoch: u64,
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
            list_state: ListState::new(0, ListAlignment::Top, px(600.)).measure_all(),
            scroll_top_line: 0,
            cursors: Cursors::default(),
            cursor_epoch: 0,
            pointer: EditorPointerState::default(),
            zoom_steps: 0,
        };
        cx.bind_keys(editor_key_bindings(false));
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
            if self.soft_wrap {
                self.list_state.remeasure();
            }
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
        // Exact row heights are required for wrapped rows; a reset schedules
        // the measure-all pass on the next layout.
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
        self.cursor_epoch = self.cursor_epoch.wrapping_add(1);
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
        alt: bool,
        _secondary: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(document) = self.document.as_ref() else {
            return;
        };
        self.pane_focus.focus(window, cx);
        let head = clamp_offset(document, TextPoint { line, offset });
        if alt {
            self.cursors.add_collapsed(head);
            self.mark_cursors_changed();
            self.unfold_line(head.line);
            self.scroll_to_doc_line(head.line, ScrollStrategy::Center);
            cx.notify();
            return;
        }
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
            self.cursors
                .set_single_selection(CaretSelection { anchor, head });
            self.mark_cursors_changed();
            self.unfold_line(line);
            cx.notify();
            return;
        }
        if shift {
            let anchor = self
                .cursors
                .active()
                .map(|cursor| cursor.selection.anchor)
                .unwrap_or(head);
            self.cursors
                .replace_active(CaretSelection { anchor, head });
        } else {
            self.cursors.set_single(head);
        }
        self.mark_cursors_changed();
        self.unfold_line(head.line);
        self.scroll_to_doc_line(head.line, ScrollStrategy::Center);
        cx.notify();
    }

    fn on_line_drag(&mut self, line: usize, offset: usize, cx: &mut Context<Self>) {
        let Some(document) = self.document.as_ref() else {
            return;
        };
        let Some(active) = self.cursors.active().copied() else {
            return;
        };
        let head = clamp_offset(document, TextPoint { line, offset });
        self.cursors.replace_active(CaretSelection {
            anchor: active.selection.anchor,
            head,
        });
        self.mark_cursors_changed();
        cx.notify();
    }

    fn mark_cursors_changed(&mut self) {
        self.cursor_epoch = self.cursor_epoch.wrapping_add(1);
    }

    fn handle_caret_key(&mut self, stroke: &gpui_kit::gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        let Some(document) = self.document.clone() else {
            return false;
        };
        let extend = stroke.modifiers.shift;
        let had_cursors = !self.cursors.is_empty();
        if !had_cursors {
            self.cursors = Cursors::single(TextPoint { line: 0, offset: 0 });
        }
        let is_mac = cx.platform_info().is_mac();
        let moved = self
            .cursors
            .move_all(&document, stroke, is_mac, extend);
        if !moved {
            if !had_cursors {
                self.cursors = Cursors::default();
            }
            return false;
        }
        let lines: Vec<usize> = self
            .cursors
            .iter()
            .map(|cursor| cursor.selection.head.line)
            .collect();
        for line in lines {
            self.unfold_line(line);
        }
        self.mark_cursors_changed();
        if let Some(active) = self.cursors.active() {
            self.scroll_to_doc_line(active.selection.head.line, ScrollStrategy::Center);
        }
        cx.notify();
        true
    }

    fn copy_selection(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(document) = self.document.as_ref() else {
            return false;
        };
        let Some(text) = copy_text(document, &self.cursors) else {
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
        self.cursors
            .set_single_selection(CaretSelection { anchor, head });
        self.mark_cursors_changed();
        self.scroll_to_doc_line(head.line, ScrollStrategy::Center);
        cx.notify();
    }

    fn add_next_occurrence(&mut self, cx: &mut Context<Self>) {
        let Some(document) = self.document.clone() else {
            return;
        };
        let Some(seed) = occurrence_seed(&document, &self.cursors) else {
            return;
        };
        if !seed.selected {
            self.cursors.replace_active(seed.selection);
            self.mark_cursors_changed();
            self.reveal_active_cursor(cx);
            return;
        }
        let Some(active) = self.cursors.active().copied() else {
            return;
        };
        let from = ordered_span(active.selection).1;
        let existing = self.cursors.clone();
        let visible_lines = self.visible.clone();
        let epoch = self.cursor_epoch;
        cx.spawn(async move |this, cx| {
            let found = tokio::task::spawn_blocking(move || {
                let visible = move |line: usize| {
                    visible_lines
                        .binary_search_by_key(&line, |line| line.doc_line)
                        .is_ok()
                };
                find_next_occurrence(&document, &seed.text, from, &existing, visible)
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                if this.cursor_epoch != epoch {
                    return;
                }
                if let Ok(Some(selection)) = found {
                    this.cursors.add_selection(selection);
                    this.mark_cursors_changed();
                    this.reveal_active_cursor(cx);
                }
            });
        })
        .detach();
    }

    fn select_all_occurrences(&mut self, cx: &mut Context<Self>) {
        let Some(document) = self.document.clone() else {
            return;
        };
        let Some(seed) = occurrence_seed(&document, &self.cursors) else {
            return;
        };
        let seed_start = ordered_span(seed.selection).0;
        let visible_lines = self.visible.clone();
        let epoch = self.cursor_epoch;
        cx.spawn(async move |this, cx| {
            let found = tokio::task::spawn_blocking(move || {
                let visible = move |line: usize| {
                    visible_lines
                        .binary_search_by_key(&line, |line| line.doc_line)
                        .is_ok()
                };
                find_all_occurrences(&document, &seed.text, visible)
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                if this.cursor_epoch != epoch {
                    return;
                }
                if let Ok(selections) = found {
                    if selections.is_empty() {
                        return;
                    }
                    let active = selections
                        .iter()
                        .position(|selection| ordered_span(*selection).0 == seed_start)
                        .unwrap_or(0);
                    this.cursors.replace_with(selections, active);
                    this.mark_cursors_changed();
                    this.reveal_active_cursor(cx);
                }
            });
        })
        .detach();
    }

    fn add_cursor_above(&mut self, cx: &mut Context<Self>) {
        let Some(document) = self.document.as_ref() else {
            return;
        };
        if push_cursor_vertical(document, &mut self.cursors, -1) {
            self.mark_cursors_changed();
            self.reveal_active_cursor(cx);
        }
    }

    fn add_cursor_below(&mut self, cx: &mut Context<Self>) {
        let Some(document) = self.document.as_ref() else {
            return;
        };
        if push_cursor_vertical(document, &mut self.cursors, 1) {
            self.mark_cursors_changed();
            self.reveal_active_cursor(cx);
        }
    }

    fn reveal_active_cursor(&mut self, cx: &mut Context<Self>) {
        if let Some(active) = self.cursors.active() {
            let line = active.selection.head.line;
            self.unfold_line(line);
            self.scroll_to_doc_line(line, ScrollStrategy::Center);
        }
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
            cursors: self.cursors.clone(),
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
    cursors: Cursors,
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
        let mut line_selections =
            selection_ranges_on_line(&self.document, &self.cursors, doc_line);
        let mut carets = caret_offsets_on_line(&self.cursors, doc_line);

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
            line_selections = line_selections.into_iter().filter_map(shift).collect();
            carets = carets
                .into_iter()
                .map(|offset| offset.saturating_sub(stripped))
                .collect();
        }
        let text = SharedString::from(full_text[stripped..].to_string());

        let press_entity = self.entity.clone();
        let drag_entity = self.entity.clone();
        let line_el = EditorLineText::new(
            ("json-line", doc_line),
            doc_line,
            text,
            self.pointer.clone(),
            move |line, offset, click_count, shift, alt, secondary, window, cx| {
                press_entity.update(cx, |view, cx| {
                    view.on_line_press(
                        line,
                        offset + stripped,
                        click_count,
                        shift,
                        alt,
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
        .selection_ranges(line_selections)
        .caret_offsets(carets)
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
            .on_action(cx.listener(|this, _: &EditorAddNextOccurrence, _, cx| {
                this.add_next_occurrence(cx);
            }))
            .on_action(cx.listener(|this, _: &EditorSelectAllOccurrences, _, cx| {
                this.select_all_occurrences(cx);
            }))
            .on_action(cx.listener(|this, _: &EditorAddCursorAbove, _, cx| {
                this.add_cursor_above(cx);
            }))
            .on_action(cx.listener(|this, _: &EditorAddCursorBelow, _, cx| {
                this.add_cursor_below(cx);
            }))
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
    use gpui_kit::gpui::{
        Bounds, Entity, Modifiers, ScrollDelta, TestAppContext, VisualTestContext, WindowBounds,
        WindowOptions, point, size,
    };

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

    async fn open_json_view_cx(
        cx: &TestAppContext,
        source: Arc<str>,
        window_size: (f32, f32),
    ) -> (Entity<JsonView>, &'static mut VisualTestContext) {
        let (window, view) = cx.update(|cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.), px(0.)),
                    size(px(window_size.0), px(window_size.1)),
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| JsonView::new(source.clone(), window, cx))
            })
            .expect("open test window")
        });
        let cx = VisualTestContext::from_window(window, cx).into_mut();
        for _ in 0..200 {
            cx.run_until_parked();
            if view.read_with(cx, |view, _| !view.visible.is_empty()) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        assert!(
            view.read_with(cx, |view, _| !view.visible.is_empty()),
            "JSON preview must finish formatting in the test window"
        );
        (view, cx)
    }

    #[tokio::test]
    async fn wrapped_sustained_wheel_scrolls_reach_the_end() {
        let _guard = tokio::runtime::Handle::current().enter();
        let cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let entries = (0..160)
            .map(|ix| format!("\"{ix}\": \"{}\"", "wrapped value ".repeat(8)))
            .collect::<Vec<_>>()
            .join(",\n");
        let source: Arc<str> = Arc::from(format!("{{{entries}}}"));
        let (view, cx) = open_json_view_cx(&cx, source, (800., 280.)).await;
        view.update(cx, |view, cx| {
            view.soft_wrap = true;
            view.list_state.reset(view.visible.len());
            cx.notify();
        });
        cx.run_until_parked();
        let draw = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        draw(cx);
        let bounds = cx
            .debug_bounds("#json-preview-list")
            .expect("preview list must be rendered");
        let center = point(
            bounds.left() + bounds.size.width * 0.5,
            bounds.top() + bounds.size.height * 0.5,
        );
        let mut last_top = 0;
        for _ in 0..180 {
            cx.simulate_event(ScrollEvent {
                position: center,
                delta: ScrollDelta::Pixels(point(px(0.), px(-80.))),
                ..Default::default()
            });
            draw(cx);
            let top = view.read_with(cx, |view, _| view.list_state.logical_scroll_top().item_ix);
            assert!(
                top >= last_top,
                "scrolling down must not jump backwards (was {last_top}, now {top})"
            );
            last_top = top;
        }
        let (total, end) = view.read_with(cx, |view, _| {
            (view.list_state.item_count(), view.list_state.is_scrolled_to_end())
        });
        assert!(
            last_top > total / 2,
            "sustained wheel scrolling must progress to the end, stopped at row {last_top} of {total}"
        );
        assert_eq!(end, Some(true), "wheel must reach the exact bottom");
    }

    #[tokio::test]
    async fn ctrl_end_reveals_the_last_line_in_one_action() {
        let _guard = tokio::runtime::Handle::current().enter();
        let cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let entries = (0..120)
            .map(|ix| format!("\"{ix}\": \"{}\"", "wrapped value ".repeat(8)))
            .collect::<Vec<_>>()
            .join(",\n");
        let source: Arc<str> = Arc::from(format!("{{{entries}}}"));
        let (view, cx) = open_json_view_cx(&cx, source, (800., 280.)).await;
        view.update(cx, |view, cx| {
            view.soft_wrap = true;
            view.list_state.reset(view.visible.len());
            cx.notify();
        });
        cx.run_until_parked();
        // A width change drops measured heights and starts a deferred
        // remeasure pass; Ctrl+End must still reveal the last row at once.
        cx.update(|window, _| window.resize(size(px(520.), px(280.))));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.pane_focus.focus(window, cx);
            });
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("ctrl-end");
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let (last_visible, total, top) = view.read_with(cx, |view, _| {
            let count = view.list_state.item_count();
            let viewport = view.list_state.viewport_bounds();
            let bounds = view.list_state.bounds_for_item(count.saturating_sub(1));
            let visible = bounds.is_some_and(|bounds| {
                bounds.bottom() <= viewport.bottom() + px(1.)
                    && bounds.bottom() >= viewport.top() - px(1.)
            });
            (
                visible,
                count,
                view.list_state.logical_scroll_top().item_ix,
            )
        });
        assert!(
            last_visible,
            "Ctrl+End must show the last row immediately (top row {top} of {total})"
        );
    }

    #[tokio::test]
    async fn wrapped_wheel_scrolls_past_the_first_screen() {
        let _guard = tokio::runtime::Handle::current().enter();
        let cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let source = (0..300)
            .map(|ix| format!("\"{ix}\": \"{}\"", "wrapped value ".repeat(8)))
            .collect::<Vec<_>>()
            .join(",\n");
        let source: Arc<str> = Arc::from(format!("{{{source}}}"));
        let (window, view) = cx.update(|cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.), px(0.)),
                    size(px(420.), px(240.)),
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| JsonView::new(source.clone(), window, cx))
            })
            .expect("open test window")
        });
        let cx = VisualTestContext::from_window(window, &cx).into_mut();
        for _ in 0..200 {
            cx.run_until_parked();
            if view.read_with(cx, |view, _| !view.visible.is_empty()) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        assert!(
            view.read_with(cx, |view, _| !view.visible.is_empty()),
            "JSON preview must finish formatting in the test window"
        );
        view.update(cx, |view, cx| {
            view.soft_wrap = true;
            view.list_state.reset(view.visible.len());
            cx.notify();
        });
        cx.run_until_parked();
        let draw = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        draw(cx);
        let bounds = cx
            .debug_bounds("#json-preview-list")
            .expect("preview list must be rendered");
        let center = point(
            bounds.left() + bounds.size.width * 0.5,
            bounds.top() + bounds.size.height * 0.5,
        );
        cx.simulate_event(ScrollEvent {
            position: center,
            delta: ScrollDelta::Pixels(point(px(0.), px(-1_000_000.))),
            ..Default::default()
        });
        draw(cx);
        let (top, total) = view.read_with(cx, |view, _| {
            (
                view.list_state.logical_scroll_top().item_ix,
                view.list_state.item_count(),
            )
        });
        assert!(
            top > total / 2,
            "wheel must scroll to the last screen of wrapped rows, stopped at row {top} of {total}"
        );
    }

    #[tokio::test]
    async fn json_view_editor_shortcuts_select_occurrences_and_copy_lines() {
        let _guard = tokio::runtime::Handle::current().enter();
        let cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let source: Arc<str> = Arc::from(r#"{"a":"alpha","b":"alpha"}"#);
        let (window, view) = cx.update(|cx| {
            gpui_kit::open_window(
                gpui_kit::gpui::WindowOptions::default(),
                cx,
                |window, cx| cx.new(|cx| JsonView::new(source.clone(), window, cx)),
            )
            .expect("open test window")
        });
        let cx = VisualTestContext::from_window(window, &cx).into_mut();
        for _ in 0..200 {
            cx.run_until_parked();
            if view.read_with(cx, |view, _| !view.visible.is_empty()) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let list_bounds = cx
            .debug_bounds("#json-preview-list")
            .expect("preview list must be rendered");
        let settings = Settings::load();
        let line_height =
            settings.editor_font_size_px() * settings.editor_line_height.factor();
        let click_x = list_bounds.left() + px(120.);
        cx.simulate_click(
            point(click_x, list_bounds.top() + px(line_height * 1.5)),
            Modifiers::default(),
        );
        cx.simulate_click(
            point(click_x, list_bounds.top() + px(line_height * 2.5)),
            Modifiers {
                alt: true,
                ..Default::default()
            },
        );
        assert_eq!(
            view.read_with(cx, |view, _| view.cursors.len()),
            2,
            "Alt+click must add a cursor without clearing the clicked cursor"
        );

        let line_text = view
            .read_with(cx, |view, _| {
                view.document
                    .as_ref()
                    .and_then(|document| document.line_str(1))
            })
            .expect("formatted JSON line");
        let word_start = line_text.find("alpha").expect("alpha on line 1");
        let word_end = word_start + "alpha".len();
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.cursors =
                    Cursors::single(TextPoint { line: 1, offset: word_start + 1 });
                view.mark_cursors_changed();
                view.pane_focus.focus(window, cx);
                cx.notify();
            });
        });
        cx.run_until_parked();

        cx.simulate_keystrokes("ctrl-d");
        assert_eq!(
            ordered_span(
                view.read_with(cx, |view, _| view.cursors.active().unwrap().selection)
            ),
            (
                TextPoint {
                    line: 1,
                    offset: word_start,
                },
                TextPoint {
                    line: 1,
                    offset: word_end,
                },
            )
        );
        cx.simulate_keystrokes("ctrl-d");
        for _ in 0..200 {
            cx.run_until_parked();
            if view.read_with(cx, |view, _| view.cursors.len() == 2) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        assert_eq!(view.read_with(cx, |view, _| view.cursors.len()), 2);

        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.cursors =
                    Cursors::single(TextPoint { line: 1, offset: word_start + 1 });
                view.mark_cursors_changed();
                view.pane_focus.focus(window, cx);
                cx.notify();
            });
        });
        cx.simulate_keystrokes("ctrl-shift-l");
        for _ in 0..200 {
            cx.run_until_parked();
            if view.read_with(cx, |view, _| view.cursors.len() == 2) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        assert_eq!(view.read_with(cx, |view, _| view.cursors.len()), 2);

        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.cursors =
                    Cursors::single(TextPoint { line: 1, offset: word_start + 1 });
                view.mark_cursors_changed();
                view.pane_focus.focus(window, cx);
                cx.notify();
            });
        });
        cx.simulate_keystrokes("ctrl-c");
        let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
        assert_eq!(copied.as_deref(), Some(line_text.as_str()));

        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.cursors =
                    Cursors::single(TextPoint { line: 1, offset: word_start + 1 });
                view.mark_cursors_changed();
                view.pane_focus.focus(window, cx);
                cx.notify();
            });
        });
        cx.simulate_keystrokes("ctrl-alt-down");
        assert_eq!(view.read_with(cx, |view, _| view.cursors.len()), 2);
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
