//! Read-only, virtualized log viewer tab.

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, RwLock,
    },
};

use gpui_kit::base::{Scrollbar, ScrollbarMode};
use gpui_kit::Focusable;
use gpui_kit::gpui::prelude::*;
use gpui_kit::gpui::{
    AnyElement, ClipboardItem, Context, Entity, EventEmitter, HighlightStyle, Hsla,
    KeyDownEvent, Keystroke, ListAlignment, ListState, ModifiersChangedEvent, Render,
    ScrollDelta, ScrollStrategy, ScrollEvent, UniformListScrollHandle, Window, div, list, px,
    transparent_black,
};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::separator::Separator;
use gpui_kit::component::{ActiveTheme, Icon, IconName, h_flex, v_flex};
use tokio_util::sync::CancellationToken;

use super::editor_actions::{
    EditorAddCursorAbove, EditorAddCursorBelow, EditorAddNextOccurrence, EditorClearSearch,
    EditorCopySelection, EditorFocusSearch, EditorPageDown, EditorPageUp, EditorSelectAll,
    EditorSelectAllOccurrences, EditorZoomIn, EditorZoomOut, OpenJsonPreview, ToggleSoftWrap,
    editor_key_bindings,
};
use super::editor_caret::{
    CaretSelection, Cursors, TextPoint, add_cursor_vertical as push_cursor_vertical,
    caret_offsets_on_line, clamp_offset, copy_text, find_all_occurrences, find_next_occurrence,
    move_document_end, move_document_start, occurrence_seed, ordered_span,
    selection_ranges_on_line, word_range_at,
};
use super::editor_line::{EditorLineText, EditorPointerState};
use super::file_icons::is_log_file;
use crate::{
    editor::{
        Document, HighlightColors, HighlightContext, LineHighlighter, LogLevel, RowMap,
        SearchMatch, TailAction, compile_search_pattern,
        document::{LOAD_CONCURRENCY, plan_tail_action, ranges_for},
        find_json_spans, find_matches, line_level,
    },
    settings::Settings,
    ssh::{SftpClient, sftp::TransferProgress},
};

/// Upper bound for the horizontal sizing hint. A pathological single line must
/// not force the virtualized list to measure an unbounded width.
const MAX_WIDTH_ITEM: usize = 20_000;
/// Maximum number of search hits kept in memory.
const SEARCH_CAP: usize = 10_000;
/// Default page size before the list reports an item height.
const DEFAULT_PAGE_LINES: usize = 24;
const JSON_SPAN_CACHE_CAP: usize = 2_048;
const JSON_LINK_WASH_DARK: f32 = 0.35;
const JSON_LINK_WASH_LIGHT: f32 = 0.22;

/// One painted row. Highlighting happens here, per row, because the list decides
/// which rows are on screen: a window precomputed from the previous scroll
/// offset can be far off and used to index past the end of its slice (a crash
/// on large files).
const ROW_WASH_STRONG_DARK: f32 = 0.28;
const ROW_WASH_STRONG_LIGHT: f32 = 0.14;
const ROW_WASH_MEDIUM_DARK: f32 = 0.22;
const ROW_WASH_MEDIUM_LIGHT: f32 = 0.12;
const ROW_WASH_SUBTLE: f32 = 0.06;

/// Background wash and optional left accent for severity rows.
fn row_tint(
    level: Option<LogLevel>,
    danger: Hsla,
    warning: Hsla,
    info: Hsla,
    muted: Hsla,
    is_dark: bool,
) -> (Hsla, Option<Hsla>) {
    let strong = if is_dark {
        ROW_WASH_STRONG_DARK
    } else {
        ROW_WASH_STRONG_LIGHT
    };
    let medium = if is_dark {
        ROW_WASH_MEDIUM_DARK
    } else {
        ROW_WASH_MEDIUM_LIGHT
    };
    match level {
        Some(LogLevel::Error | LogLevel::Critical) => (danger.opacity(strong), None),
        Some(LogLevel::Warn) => (warning.opacity(medium), None),
        Some(LogLevel::Info) => (transparent_black(), None),
        Some(LogLevel::Notice) => (info.opacity(ROW_WASH_SUBTLE), Some(info)),
        Some(LogLevel::Debug | LogLevel::Trace) => {
            (muted.opacity(ROW_WASH_SUBTLE), Some(muted))
        }
        None => (transparent_black(), None),
    }
}

/// Short label of the filter chip a severity bucket belongs to.
fn level_chip_label(level: LogLevel) -> &'static str {
    match level {
        LogLevel::Trace => "TRACE",
        LogLevel::Debug => "DEBUG",
        LogLevel::Info | LogLevel::Notice => "INFO",
        LogLevel::Warn => "WARN",
        LogLevel::Error | LogLevel::Critical => "ERROR",
    }
}

fn level_chip_color(level: LogLevel, danger: Hsla, warning: Hsla, info: Hsla, muted: Hsla) -> Hsla {
    match level {
        LogLevel::Trace | LogLevel::Debug => muted,
        LogLevel::Info | LogLevel::Notice => info,
        LogLevel::Warn => warning,
        LogLevel::Error | LogLevel::Critical => danger,
    }
}

/// Footer line count: unchanged when nothing is filtered or collapsed.
fn count_label(visible: usize, total: usize) -> String {
    if visible == total {
        format!("{total} lines")
    } else {
        format!("{visible} of {total} lines")
    }
}

struct HighlightCandidate {
    range: Range<usize>,
    style: HighlightStyle,
    priority: u8,
}

/// Search hits must win over syntax colouring; [`SelectableText`] needs ordered,
/// non-overlapping UTF-8 ranges.
fn merge_line_highlights(
    syntax: Vec<(Range<usize>, HighlightStyle)>,
    search: &[(Range<usize>, HighlightStyle)],
) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut candidates = Vec::with_capacity(syntax.len() + search.len());
    for (range, style) in syntax {
        candidates.push(HighlightCandidate {
            range,
            style,
            priority: 1,
        });
    }
    for (range, style) in search {
        candidates.push(HighlightCandidate {
            range: range.clone(),
            style: *style,
            priority: 10,
        });
    }
    candidates.sort_by(|a, b| {
        b.priority
            .cmp(&a.priority)
            .then(a.range.start.cmp(&b.range.start))
            .then((b.range.end - b.range.start).cmp(&(a.range.end - a.range.start)))
    });

    let mut selected: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    for candidate in candidates {
        if candidate.range.start >= candidate.range.end {
            continue;
        }
        let overlaps = selected.iter().any(|(range, _)| {
            candidate.range.start < range.end && range.start < candidate.range.end
        });
        if !overlaps {
            selected.push((candidate.range, candidate.style));
        }
    }
    selected.sort_by_key(|(range, _)| (range.start, range.end));
    selected
}

#[allow(clippy::too_many_arguments)]
fn line_row(
    doc_line: usize,
    hidden: usize,
    expanded: bool,
    document: &Document,
    highlighter: &dyn LineHighlighter,
    highlight_colors: HighlightColors,
    match_styles: &HashMap<usize, Vec<(Range<usize>, HighlightStyle)>>,
    cursors: &Cursors,
    pointer: EditorPointerState,
    editor: Entity<EditorView>,
    selection_color: Hsla,
    caret_color: Hsla,
    muted: Hsla,
    danger: Hsla,
    warning: Hsla,
    info: Hsla,
    is_dark: bool,
    json_hover_span: Option<Range<usize>>,
    link_color: Hsla,
    wrap: bool,
    _reveal_match: Option<Range<usize>>,
) -> impl IntoElement {
    let text = document.line_str(doc_line).unwrap_or_default();
    let level = line_level(&text);
    let previous_level = doc_line
        .checked_sub(1)
        .and_then(|prev| document.line_str(prev))
        .as_deref()
        .and_then(line_level);
    let mut row_ctx = HighlightContext {
        colors: highlight_colors,
        previous_level,
    };
    let syntax = highlighter.highlight(&text, &mut row_ctx);
    let search = match_styles.get(&doc_line).map(Vec::as_slice).unwrap_or(&[]);
    let spans = merge_line_highlights(syntax, search);
    let line_selections = selection_ranges_on_line(document, cursors, doc_line);
    let carets = caret_offsets_on_line(cursors, doc_line);
    let line = EditorLineText::new(
        ("editor-line", doc_line),
        doc_line,
        text.clone(),
        pointer,
        {
            let editor = editor.clone();
            move |line, offset, click_count, shift, alt, secondary, window, cx| {
                editor.update(cx, |view, cx| {
                    view.on_line_press(
                        line,
                        offset,
                        click_count,
                        shift,
                        alt,
                        secondary,
                        window,
                        cx,
                    )
                });
            }
        },
        {
            let editor = editor.clone();
            move |line, offset, window, cx| {
                editor.update(cx, |view, cx| view.on_line_drag(line, offset, window, cx));
            }
        },
        {
            let editor = editor.clone();
            move |cx| {
                editor.update(cx, |view, _| view.on_line_release());
            }
        },
    )
    .on_hover({
        let editor = editor.clone();
        move |line, offset, _window, cx| {
            editor.update(cx, |view, cx| view.on_line_hover(line, offset, cx));
        }
    })
    .highlights(spans)
    .link_range(json_hover_span, link_color)
    .selection_ranges(line_selections)
    .caret_offsets(carets)
    .selection_color(selection_color)
    .caret_color(caret_color);
    let (row_bg, accent) = row_tint(level, danger, warning, info, muted, is_dark);
    let mut row = h_flex().w_full().gap(px(12.)).px(px(12.)).bg(row_bg);
    row = if wrap {
        row.items_start()
    } else {
        row.items_center()
    };
    if let Some(color) = accent {
        row = row.border_l(px(3.)).border_color(color);
    }
    row = row
        .child(
            div()
                .w(px(48.))
                .flex_shrink_0()
                .text_right()
                .text_xs()
                .text_color(muted)
                .child(format!("{}", doc_line + 1)),
        )
        .child(
            div()
                .when(wrap, |d| d.flex_1().min_w_0().whitespace_normal())
                .when(!wrap, |d| d.overflow_hidden().whitespace_nowrap())
                .cursor_text()
                .child(line),
        );
    if hidden > 0 {
        let editor = editor.clone();
        row = row.child(
            div()
                .id(("group-toggle", doc_line))
                .flex_shrink_0()
                .text_xs()
                .text_color(muted)
                .cursor_pointer()
                .hover(|style| style.text_color(caret_color))
                .child(format!(
                    "{} {hidden} lines",
                    if expanded { "▾" } else { "▸" }
                ))
                .on_click(move |_, _, cx| {
                    editor.update(cx, |view, cx| view.toggle_group(doc_line, cx));
                }),
        );
    }
    row
}

fn span_at_offset(spans: &[Range<usize>], offset: usize) -> Option<Range<usize>> {
    spans
        .iter()
        .find(|span| span.start <= offset && offset < span.end)
        .cloned()
}

fn follow_after_scroll(follow: bool, lines: i32) -> bool {
    lines >= 0 && follow
}

/// Bounds for Ctrl +/- and Ctrl+wheel zoom in the editor.
const MIN_ZOOM_FONT_SIZE: f32 = 8.0;
const MAX_ZOOM_FONT_SIZE: f32 = 32.0;

pub(crate) fn zoomed_font_size(base: f32, steps: i32) -> f32 {
    if steps == 0 {
        return base;
    }
    (base + steps as f32).clamp(MIN_ZOOM_FONT_SIZE, MAX_ZOOM_FONT_SIZE)
}

/// Matches inside `range`, paired with their index in the *full* match list.
/// The index is what the current-match highlight must use: enumerating the
/// filtered subset would renumber matches and highlight the wrong hit.
fn matches_in_range(matches: &[SearchMatch], range: Range<usize>) -> Vec<(usize, SearchMatch)> {
    matches
        .iter()
        .enumerate()
        .filter(|(_, hit)| range.contains(&hit.line))
        .map(|(index, hit)| (index, *hit))
        .collect()
}

/// Step through search hits in list order, skipping hits on lines hidden by
/// the row mapping. Wraps around; `None` when no hit is visible.
fn next_visible_match(
    matches: &[SearchMatch],
    current: Option<usize>,
    delta: isize,
    is_visible: impl Fn(usize) -> bool,
) -> Option<usize> {
    let len = matches.len() as isize;
    if len == 0 {
        return None;
    }
    let start = current
        .map(|index| index as isize)
        .unwrap_or(if delta >= 0 { len - 1 } else { 0 });
    (1..=len)
        .map(|step| (start + delta * step).rem_euclid(len) as usize)
        .find(|&index| is_visible(matches[index].line))
}

/// Compile and run a search, turning an invalid pattern into a displayable
/// error instead of panicking. Kept pure so it can run on a blocking thread.
fn search_document(
    document: &Document,
    query: &str,
    use_regex: bool,
    cap: usize,
) -> Result<Vec<SearchMatch>, String> {
    let regex = compile_search_pattern(query, use_regex).map_err(|error| error.to_string())?;
    find_matches(document, &regex, cap).map_err(|error| error.to_string())
}

/// One SFTP tail poll. Appended data is applied in place so the whole document
/// is never cloned just to append a few kilobytes.
enum TailPoll {
    None,
    Appended {
        writes: Vec<(u64, Vec<u8>)>,
        total: u64,
    },
    Reloaded(Document),
}

pub struct EditorView {
    client: SftpClient,
    document: Arc<Document>,
    /// Visible-row mapping (level filter + stack groups) over `document`.
    /// Retained render closures share it, so updates swap it under a lock
    /// instead of cloning the whole map per frame.
    rows: Arc<RwLock<RowMap>>,
    rows_generation: u64,
    /// A background row rebuild is in flight; tail appends wait for its swap.
    rows_pending: bool,
    highlighter: Arc<dyn LineHighlighter>,
    search_input: Entity<InputState>,
    matches: Vec<SearchMatch>,
    current_match: Option<usize>,
    search_generation: u64,
    search_regex: bool,
    /// Errors are queued here (async bodies have no `Window`) and flushed as
    /// toasts at the top of `render`.
    pending_notices: Vec<Notification>,
    progress: Option<TransferProgress>,
    load_cancel: Option<CancellationToken>,
    load_generation: u64,
    loaded: bool,
    scroll: UniformListScrollHandle,
    /// Wrapped mode uses a measured list instead of the uniform one.
    list_state: ListState,
    soft_wrap: bool,
    follow: bool,
    pane_focus: gpui_kit::gpui::FocusHandle,
    scroll_top_line: usize,
    viewport_lines: usize,
    cursors: Cursors,
    /// Bumped on every cursor change so background occurrence scans can drop
    /// results that no longer match the current cursor set.
    cursor_epoch: u64,
    pointer: EditorPointerState,
    read_only: bool,
    /// Whether the file is a log: only then the level filter chips are shown.
    is_log: bool,
    /// Transient Ctrl +/- zoom steps on top of the configured font size.
    zoom_steps: i32,
    json_spans: HashMap<usize, Arc<[Range<usize>]>>,
    json_pending: HashSet<usize>,
    json_epoch: u64,
    json_modifier: bool,
    hover: Option<TextPoint>,
    pending_json_open: Option<(usize, Range<usize>)>,
}

impl EditorView {
    pub fn new(
        client: SftpClient,
        path: String,
        highlighter: Arc<dyn LineHighlighter>,
        read_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        cx.subscribe_in(&search_input, window, move |this, _, event: &InputEvent, window, cx| {
            match event {
                InputEvent::Change => {
                    let query = this.search_input.read(cx).value().to_string();
                    this.run_search(query, window, cx);
                }
                InputEvent::PressEnter { .. } => {
                    if this.matches.is_empty() {
                        let query = this.search_input.read(cx).value().to_string();
                        this.run_search(query, window, cx);
                    } else {
                        this.step_match(1, cx);
                    }
                }
                _ => {}
            }
        })
        .detach();
        cx.bind_keys(editor_key_bindings(true));
        let pane_focus = cx.focus_handle();
        let is_log = is_log_file(path.rsplit('/').next().unwrap_or(""));
        let mut this = Self {
            client,
            document: Arc::new(Document::new(path.clone())),
            rows: Arc::new(RwLock::new(RowMap::new())),
            rows_generation: 0,
            rows_pending: false,
            highlighter,
            search_input,
            matches: Vec::new(),
            current_match: None,
            search_generation: 0,
            search_regex: false,
            pending_notices: Vec::new(),
            progress: None,
            load_cancel: None,
            load_generation: 0,
            loaded: false,
            scroll: UniformListScrollHandle::new(),
            list_state: ListState::new(0, ListAlignment::Top, px(600.)).measure_all(),
            soft_wrap: false,
            follow: false,
            pane_focus,
            scroll_top_line: 0,
            viewport_lines: DEFAULT_PAGE_LINES,
            cursors: Cursors::default(),
            cursor_epoch: 0,
            pointer: EditorPointerState::default(),
            read_only,
            is_log,
            zoom_steps: 0,
            json_spans: HashMap::new(),
            json_pending: HashSet::new(),
            json_epoch: 0,
            json_modifier: false,
            hover: None,
            pending_json_open: None,
        };
        if Settings::load().editor_collapse_stack_traces {
            this.rows_write().set_collapse(true);
        }
        this.load(path, cx);
        this.start_tail(cx);
        this
    }

    pub fn path(&self) -> &str {
        &self.document.path
    }

    pub fn pane_focus(&self) -> gpui_kit::gpui::FocusHandle {
        self.pane_focus.clone()
    }

    pub fn set_follow(&mut self, follow: bool, cx: &mut Context<Self>) {
        self.follow = follow;
        Arc::make_mut(&mut self.document).follow = follow;
        if follow {
            self.scroll_to_last();
        }
        cx.notify();
    }

    fn rows_read(&self) -> std::sync::RwLockReadGuard<'_, RowMap> {
        self.rows
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn rows_write(&self) -> std::sync::RwLockWriteGuard<'_, RowMap> {
        self.rows
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Number of rows the list shows: document lines minus filtered and
    /// collapsed ones.
    fn visible_count(&self) -> usize {
        self.rows_read().len()
    }

    fn scroll_to_last(&self) {
        let count = self.visible_count();
        if self.soft_wrap {
            self.list_state.scroll_to_end();
        } else {
            self.scroll
                .scroll_to_item(count.saturating_sub(1), ScrollStrategy::Bottom);
        }
    }

    /// Reveal a document line in whichever list mode is active.
    fn scroll_to_line(&self, line: usize, strategy: ScrollStrategy) {
        let row = self.rows_read().row_for_line(line);
        if self.soft_wrap {
            self.list_state.scroll_to_reveal_item(row);
        } else {
            self.scroll.scroll_to_item(row, strategy);
        }
    }

    fn toggle_soft_wrap(&mut self, cx: &mut Context<Self>) {
        self.soft_wrap = !self.soft_wrap;
        // Exact row heights are required for wrapped rows; a reset schedules
        // the measure-all pass on the next layout.
        self.list_state.reset(self.visible_count());
        cx.notify();
    }

    /// Ctrl +/- zoom: a transient offset over the configured font size.
    fn zoom(&mut self, steps: i32, cx: &mut Context<Self>) {
        let base = Settings::load().editor_font_size_px();
        let next = self.zoom_steps.saturating_add(steps);
        // Stop at the clamp instead of piling up invisible steps that would
        // have to be undone before the size moves again.
        if zoomed_font_size(base, next) != zoomed_font_size(base, self.zoom_steps) {
            self.zoom_steps = next;
            if self.soft_wrap {
                self.list_state.remeasure();
            }
            cx.notify();
        }
    }

    /// Re-sync the wrapped list and the scroll cursor with the row count.
    fn sync_list_state(&mut self) {
        self.cursor_epoch = self.cursor_epoch.wrapping_add(1);
        let count = self.visible_count();
        if self.soft_wrap {
            self.list_state.reset(count);
        }
        self.scroll_top_line = self.scroll_top_line.min(count.saturating_sub(1));
        if self.follow {
            self.scroll_to_last();
        }
    }

    /// Rebuild the row mapping on a blocking thread; a stale result is dropped
    /// by the generation check. The identity mapping (no filter, no collapse)
    /// is O(1) and stays on the foreground.
    fn rebuild_rows(&mut self, cx: &mut Context<Self>) {
        self.rows_generation = self.rows_generation.wrapping_add(1);
        let generation = self.rows_generation;
        let mut map = self.rows_read().snapshot_for_rebuild();
        if map.would_be_identity() {
            map.rebuild(&self.document);
            *self.rows_write() = map;
            self.rows_pending = false;
            self.sync_list_state();
            cx.notify();
            return;
        }
        self.rows_pending = true;
        let document = self.document.clone();
        cx.spawn(async move |this, cx| {
            let built = tokio::task::spawn_blocking(move || {
                map.rebuild(&document);
                map
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                if this.rows_generation != generation {
                    return;
                }
                if let Ok(mut map) = built {
                    // The document may have grown while the map was built.
                    map.append(&this.document);
                    // Re-apply expand/collapse clicks made in the meantime.
                    let live = this.rows_read().expanded().clone();
                    map.merge_expanded(&this.document, &live);
                    *this.rows_write() = map;
                    this.rows_pending = false;
                    this.sync_list_state();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn set_level_filter(&mut self, level: LogLevel, cx: &mut Context<Self>) {
        {
            let mut rows = self.rows_write();
            let mut filter = rows.filter();
            filter.toggle(level);
            rows.set_filter(filter);
        }
        self.rebuild_rows(cx);
    }

    fn set_collapse(&mut self, on: bool, cx: &mut Context<Self>) {
        self.rows_write().set_collapse(on);
        // Remember the toggle so the next file opens folded too.
        let mut settings = Settings::load();
        settings.editor_collapse_stack_traces = on;
        let _ = settings.save();
        self.rebuild_rows(cx);
    }

    fn toggle_group(&mut self, line: usize, cx: &mut Context<Self>) {
        self.rows_write().toggle_expanded(&self.document, line);
        self.sync_list_state();
        cx.notify();
    }

    fn invalidate_json_cache(&mut self) {
        self.json_spans.clear();
        self.json_pending.clear();
        self.json_epoch = self.json_epoch.wrapping_add(1);
    }

    fn invalidate_json_line(&mut self, line: usize) {
        self.json_spans.remove(&line);
        self.json_pending.remove(&line);
    }

    fn ensure_json_spans(&mut self, line: usize, cx: &mut Context<Self>) {
        if self.json_spans.contains_key(&line) || self.json_pending.contains(&line) {
            return;
        }
        if self.json_spans.len() >= JSON_SPAN_CACHE_CAP {
            self.json_spans.clear();
        }
        self.json_pending.insert(line);
        let epoch = self.json_epoch;
        let text = self.document.line_str(line).unwrap_or_default();
        cx.spawn(async move |this, cx| {
            let result = tokio::task::spawn_blocking(move || find_json_spans(&text)).await;
            let _ = this.update(cx, |this, cx| {
                this.json_pending.remove(&line);
                if this.json_epoch != epoch {
                    return;
                }
                if let Ok(spans) = result {
                    this.json_spans.insert(line, Arc::from(spans));
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn json_title(&self, line: usize) -> String {
        let path = self.document.path.clone();
        let name = path
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or("log");
        format!("{name}:{line} · JSON")
    }

    fn open_json_span(
        &mut self,
        line: usize,
        span: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(text) = self.document.line_str(line) else {
            return;
        };
        let Some(slice) = text.get(span.clone()) else {
            return;
        };
        let title = self.json_title(line);
        let source: Arc<str> = Arc::from(slice);
        self.pane_focus.dispatch_action(
            &OpenJsonPreview { title: title.into(), source },
            window,
            cx,
        );
    }

    fn try_open_json_at(
        &mut self,
        line: usize,
        offset: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(spans) = self.json_spans.get(&line) {
            if let Some(span) = span_at_offset(spans, offset) {
                self.open_json_span(line, span, window, cx);
                return;
            }
        }
        let epoch = self.json_epoch;
        let text = self.document.line_str(line).unwrap_or_default();
        cx.spawn(async move |this, cx| {
            let spans =
                tokio::task::spawn_blocking(move || find_json_spans(&text))
                    .await
                    .unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                if this.json_epoch != epoch {
                    return;
                }
                let hit = span_at_offset(&spans, offset);
                this.json_spans.insert(line, Arc::from(spans));
                if let Some(span) = hit {
                    this.pending_json_open = Some((line, span));
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Queue an error toast. The id is fixed, so a failing tail poll replaces
    /// the previous message instead of stacking one toast per second.
    fn notify_error(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.pending_notices.push(
            Notification::error(message.into())
                .title("Editor error")
                .id1::<EditorView>("editor-error"),
        );
        cx.notify();
    }

    fn load(&mut self, path: String, cx: &mut Context<Self>) {
        if let Some(token) = self.load_cancel.take() {
            token.cancel();
        }
        self.load_generation = self.load_generation.wrapping_add(1);
        let generation = self.load_generation;
        let cancel = CancellationToken::new();
        self.load_cancel = Some(cancel.clone());
        self.progress = Some(TransferProgress { done: 0, total: 0 });
        self.loaded = false;

        let client = self.client.clone();
        let (progress_tx, mut progress_rx) = tokio::sync::mpsc::unbounded_channel();

        // Drain progress on the foreground so the UI thread never blocks on IO.
        cx.spawn(async move |this, cx| {
            while let Some(progress) = progress_rx.recv().await {
                let _ = this.update(cx, |this, cx| {
                    if this.load_generation == generation && this.load_cancel.is_some() {
                        this.progress = Some(progress);
                        cx.notify();
                    }
                });
            }
        })
        .detach();

        cx.spawn(async move |this, cx| {
            let result = tokio::spawn(async move {
                Document::load(
                    &client,
                    &path,
                    move |progress| {
                        let _ = progress_tx.send(progress);
                    },
                    cancel,
                )
                .await
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                if this.load_generation != generation {
                    return;
                }
                this.progress = None;
                this.load_cancel = None;
                match result {
                    Ok(Ok(document)) => {
                        let mut document = document;
                        document.follow = this.follow;
                        this.document = Arc::new(document);
                        this.loaded = true;
                        this.invalidate_json_cache();
                        this.rebuild_rows(cx);
                    }
                    Ok(Err(error)) => this.notify_error(error.to_string(), cx),
                    Err(error) => this.notify_error(error.to_string(), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn start_tail(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                let snapshot = this.update(cx, |this, _| {
                    (this.follow && this.loaded)
                        .then(|| (this.document.path.clone(), this.document.buffered_end()))
                });
                let Ok(snapshot) = snapshot else { break };
                let Some((path, buffered_end)) = snapshot else {
                    continue;
                };

                let client = client.clone();
                let polled = tokio::spawn(async move {
                    let metadata = client.metadata(&path).await?;
                    match plan_tail_action(buffered_end, metadata.len) {
                        None => Ok::<_, anyhow::Error>(TailPoll::None),
                        Some(TailAction::Reload) => {
                            let document =
                                Document::load(&client, &path, |_| {}, CancellationToken::new())
                                    .await?;
                            Ok(TailPoll::Reloaded(document))
                        }
                        Some(TailAction::Read { offset, len }) => {
                            let ranges = ranges_for(offset, len as u64);
                            let chunks = client
                                .read_ranges_parallel(&path, &ranges, LOAD_CONCURRENCY)
                                .await?;
                            let writes = ranges
                                .into_iter()
                                .zip(chunks)
                                .map(|((offset, _), bytes)| (offset, bytes))
                                .collect();
                            Ok(TailPoll::Appended {
                                writes,
                                total: metadata.len,
                            })
                        }
                    }
                })
                .await;

                let updated = this.update(cx, |this, cx| {
                    if !this.follow {
                        return;
                    }
                    match polled {
                        Ok(Ok(TailPoll::None)) => {}
                        Ok(Ok(TailPoll::Reloaded(document))) => {
                            let mut document = document;
                            document.follow = this.follow;
                            this.document = Arc::new(document);
                            this.invalidate_json_cache();
                            this.rebuild_rows(cx);
                            this.scroll_to_last();
                            cx.notify();
                        }
                        Ok(Ok(TailPoll::Appended { writes, total })) => {
                            let last_line = this.document.line_count().saturating_sub(1);
                            this.invalidate_json_line(last_line);
                            let old_row_count = this.visible_count();
                            let document = Arc::make_mut(&mut this.document);
                            for (offset, bytes) in writes {
                                document.append_chunk(offset, &bytes);
                            }
                            document.total_len = total;
                            if !this.rows_pending {
                                this.rows_write().append(&this.document);
                            }
                            if this.soft_wrap {
                                if !this.rows_pending {
                                    let new_count = this.visible_count();
                                    if new_count >= old_row_count {
                                        if new_count > old_row_count {
                                            this.list_state.splice(
                                                old_row_count..old_row_count,
                                                new_count - old_row_count,
                                            );
                                        }
                                        if new_count > 0 {
                                            let start = old_row_count
                                                .saturating_sub(1)
                                                .min(new_count - 1);
                                            this.list_state.remeasure_items(start..new_count);
                                        }
                                        this.scroll_to_last();
                                    } else {
                                        this.sync_list_state();
                                    }
                                }
                            } else {
                                this.scroll_to_last();
                            }
                            cx.notify();
                        }
                        Ok(Err(error)) => {
                            this.notify_error(error.to_string(), cx);
                        }
                        Err(error) => {
                            this.notify_error(error.to_string(), cx);
                        }
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn run_search(&mut self, query: String, _window: &mut Window, cx: &mut Context<Self>) {
        self.search_generation = self.search_generation.wrapping_add(1);
        let generation = self.search_generation;
        if query.trim().is_empty() {
            self.matches.clear();
            self.current_match = None;
            cx.notify();
            return;
        }

        let document = self.document.clone();
        let use_regex = self.search_regex;
        cx.spawn(async move |this, cx| {
            let result = tokio::task::spawn_blocking(move || {
                search_document(document.as_ref(), &query, use_regex, SEARCH_CAP)
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                if this.search_generation != generation {
                    return;
                }
                match result {
                    Ok(Ok(matches)) => {
                        let first_visible = matches
                            .iter()
                            .position(|hit| this.rows_read().is_visible(hit.line));
                        this.current_match = first_visible;
                        if let Some(hit) = first_visible.and_then(|index| matches.get(index)) {
                            this.scroll_to_line(hit.line, ScrollStrategy::Center);
                        }
                        this.matches = matches;
                    }
                    Ok(Err(error)) => {
                        this.matches.clear();
                        this.current_match = None;
                        this.notify_error(error, cx);
                    }
                    Err(error) => {
                        this.matches.clear();
                        this.current_match = None;
                        this.notify_error(error.to_string(), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn step_match(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.matches.is_empty() {
            return;
        }
        let Some(next) = next_visible_match(&self.matches, self.current_match, delta, |line| {
            self.rows_read().is_visible(line)
        }) else {
            return;
        };
        self.current_match = Some(next);
        self.scroll_to_line(self.matches[next].line, ScrollStrategy::Center);
        cx.notify();
    }

    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.matches.clear();
        self.current_match = None;
        cx.notify();
    }

    fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_input
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
    }

    fn estimate_viewport_lines(&mut self, window: &Window) {
        let line_height = f32::from(window.line_height()).max(1.);
        let approx = (f32::from(window.viewport_size().height) / line_height).floor() as usize;
        self.viewport_lines = approx.clamp(8, 200);
    }

    fn scroll_by_page(&mut self, direction: isize, window: &Window, cx: &mut Context<Self>) {
        self.estimate_viewport_lines(window);
        let page = self.viewport_lines.max(1);
        if self.soft_wrap {
            let distance = window.line_height() * page as f32 * direction as f32;
            self.list_state.scroll_by(distance);
            self.scroll_top_line = self.list_state.logical_scroll_top().item_ix;
        } else {
            let max = self.visible_count().saturating_sub(1);
            let next = if direction < 0 {
                self.scroll_top_line.saturating_sub(page)
            } else {
                (self.scroll_top_line + page).min(max)
            };
            self.scroll_top_line = next;
            self.scroll.scroll_to_item(next, ScrollStrategy::Top);
        }
        if direction < 0 {
            self.follow = follow_after_scroll(self.follow, -1);
            Arc::make_mut(&mut self.document).follow = self.follow;
        }
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn on_line_press(
        &mut self,
        line: usize,
        offset: usize,
        click_count: usize,
        shift: bool,
        alt: bool,
        secondary: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if secondary {
            self.try_open_json_at(line, offset, window, cx);
            return;
        }
        self.pane_focus.focus(window, cx);
        let head = clamp_offset(
            &self.document,
            TextPoint {
                line,
                offset,
            },
        );
        if alt {
            self.cursors.add_collapsed(head);
            self.mark_cursors_changed();
            self.scroll_to_cursor();
            cx.notify();
            return;
        }
        if click_count >= 2 {
            // Double click: select the word under the cursor.
            let text = self.document.line_str(line).unwrap_or_default();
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
            self.scroll_to_cursor();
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
        self.scroll_to_cursor();
        cx.notify();
    }

    fn on_line_drag(
        &mut self,
        line: usize,
        offset: usize,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(active) = self.cursors.active().copied() else {
            return;
        };
        let head = clamp_offset(
            &self.document,
            TextPoint {
                line,
                offset,
            },
        );
        self.cursors.replace_active(CaretSelection {
            anchor: active.selection.anchor,
            head,
        });
        self.mark_cursors_changed();
        self.scroll_to_cursor();
        cx.notify();
    }

    fn on_line_release(&mut self) {}

    fn on_line_hover(&mut self, line: usize, offset: usize, cx: &mut Context<Self>) {
        let point = TextPoint { line, offset };
        if self.hover == Some(point) {
            return;
        }
        self.hover = Some(point);
        if self.json_modifier {
            self.ensure_json_spans(line, cx);
        }
        cx.notify();
    }

    fn clear_hover(&mut self, cx: &mut Context<Self>) {
        if self.hover.is_some() {
            self.hover = None;
            cx.notify();
        }
    }

    fn mark_cursors_changed(&mut self) {
        self.cursor_epoch = self.cursor_epoch.wrapping_add(1);
    }

    fn scroll_to_cursor(&self) {
        let Some(active) = self.cursors.active() else {
            return;
        };
        self.scroll_to_line(active.selection.head.line, ScrollStrategy::Center);
    }

    fn handle_caret_key(&mut self, stroke: &Keystroke, cx: &mut Context<Self>) -> bool {
        // Navigation is always allowed: read-only only forbids changing the
        // document content, and this view has no editing path.
        let extend = stroke.modifiers.shift;
        let had_cursors = !self.cursors.is_empty();
        if !had_cursors {
            self.cursors = Cursors::single(TextPoint { line: 0, offset: 0 });
        }
        let is_mac = cx.platform_info().is_mac();
        let moved = self
            .cursors
            .move_all(&self.document, stroke, is_mac, extend);
        if !moved {
            if !had_cursors {
                self.cursors = Cursors::default();
            }
            return false;
        }
        self.mark_cursors_changed();
        self.scroll_to_cursor();
        cx.notify();
        true
    }

    fn copy_caret_selection(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(text) = copy_text(&self.document, &self.cursors) else {
            return false;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        true
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        let anchor = move_document_start();
        let head = move_document_end(&self.document);
        self.cursors
            .set_single_selection(CaretSelection { anchor, head });
        self.mark_cursors_changed();
        self.scroll_to_cursor();
        cx.notify();
    }

    fn add_next_occurrence(&mut self, cx: &mut Context<Self>) {
        let Some(seed) = occurrence_seed(&self.document, &self.cursors) else {
            return;
        };
        if !seed.selected {
            self.cursors.replace_active(seed.selection);
            self.mark_cursors_changed();
            self.scroll_to_cursor();
            cx.notify();
            return;
        }
        let Some(active) = self.cursors.active() else {
            return;
        };
        let from = ordered_span(active.selection).1;
        let document = self.document.clone();
        let existing = self.cursors.clone();
        let rows = self.rows.clone();
        let epoch = self.cursor_epoch;
        cx.spawn(async move |this, cx| {
            let found = tokio::task::spawn_blocking(move || {
                let visible = move |line| {
                    rows.read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .is_visible(line)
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
                    this.scroll_to_cursor();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn select_all_occurrences(&mut self, cx: &mut Context<Self>) {
        let Some(seed) = occurrence_seed(&self.document, &self.cursors) else {
            return;
        };
        let seed_start = ordered_span(seed.selection).0;
        let document = self.document.clone();
        let rows = self.rows.clone();
        let epoch = self.cursor_epoch;
        cx.spawn(async move |this, cx| {
            let found = tokio::task::spawn_blocking(move || {
                let visible = move |line| {
                    rows.read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .is_visible(line)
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
                    this.scroll_to_cursor();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn add_cursor_above(&mut self, cx: &mut Context<Self>) {
        if push_cursor_vertical(&self.document, &mut self.cursors, -1) {
            self.mark_cursors_changed();
            self.scroll_to_cursor();
            cx.notify();
        }
    }

    fn add_cursor_below(&mut self, cx: &mut Context<Self>) {
        if push_cursor_vertical(&self.document, &mut self.cursors, 1) {
            self.mark_cursors_changed();
            self.scroll_to_cursor();
            cx.notify();
        }
    }

    fn download(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let path = self.document.path.clone();
        let name = path
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .filter(|segment| !segment.is_empty())
            .unwrap_or("download")
            .to_string();
        cx.spawn(async move |this, cx| {
            let picked = rfd::AsyncFileDialog::new()
                .set_file_name(&name)
                .save_file()
                .await;
            let Some(local) = picked else {
                return;
            };
            let done = Arc::new(AtomicU64::new(0));
            let token = CancellationToken::new();
            let progress = move |p: TransferProgress| done.store(p.done, Ordering::Relaxed);
            let result = tokio::spawn(async move {
                client
                    .download(&path, local.path(), progress, token)
                    .await
            })
            .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(Ok(())) => {}
                Ok(Err(err)) => this.notify_error(err.to_string(), cx),
                Err(err) => this.notify_error(err.to_string(), cx),
            });
        })
        .detach();
    }

}

impl EventEmitter<()> for EditorView {}

impl Render for EditorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl gpui_kit::gpui::IntoElement {
        if !self.pending_notices.is_empty() {
            let notices = std::mem::take(&mut self.pending_notices);
            cx.defer_in(window, move |_, window, cx| {
                for notice in notices {
                    window.push_notification(notice, cx);
                }
            });
        }
        if let Some((line, span)) = self.pending_json_open.take() {
            cx.defer_in(window, move |this, window, cx| {
                this.open_json_span(line, span, window, cx);
            });
        }
        let line_count = self.document.line_count();
        let row_count = self.visible_count();
        let (level_filter, collapse_rows) = {
            let rows = self.rows_read();
            (rows.filter(), rows.collapse())
        };
        let theme = cx.theme();
        let is_dark = theme.is_dark();
        let danger = theme.danger;
        let warning = theme.warning;
        let info = theme.info;
        let match_other = warning.opacity(if is_dark { 0.35 } else { 0.25 });
        let match_current = warning.opacity(if is_dark { 0.65 } else { 0.45 });

        let mut match_styles: HashMap<usize, Vec<(Range<usize>, HighlightStyle)>> = HashMap::new();
        if !self.matches.is_empty() {
            for (match_index, hit) in matches_in_range(&self.matches, 0..line_count) {
                match_styles.entry(hit.line).or_default().push((
                    hit.start..hit.end,
                    HighlightStyle {
                        background_color: Some(if Some(match_index) == self.current_match {
                            match_current
                        } else {
                            match_other
                        }),
                        ..Default::default()
                    },
                ));
            }
        }
        let current_hit = self
            .current_match
            .and_then(|index| self.matches.get(index).copied());
        let document = self.document.clone();
        let highlighter = self.highlighter.clone();
        let highlight_colors = HighlightColors::default();
        let scroll = self.scroll.clone();
        let editor = cx.entity();
        let cursors = self.cursors.clone();
        let pointer = self.pointer.clone();
        let selection_color = theme.tokens.selection.color;
        let caret_color = theme.foreground;

        let progress = self.progress;
        let cancel = self.load_cancel.clone();
        let path = self.document.path.clone();
        let total_len = self.document.total_len;
        let has_matches = !self.matches.is_empty();
        let match_label = has_matches.then(|| {
            format!(
                "Match {}/{}",
                self.current_match.map(|index| index + 1).unwrap_or(0),
                self.matches.len()
            )
        });
        let muted = theme.muted_foreground;
        let border = theme.border;
        let background = theme.background;
        let search_regex = self.search_regex;
        let follow = self.follow;
        let soft_wrap = self.soft_wrap;
        let json_modifier = self.json_modifier;
        let hover = self.hover;
        let json_spans = self.json_spans.clone();
        let link_color = info.opacity(if is_dark {
            JSON_LINK_WASH_DARK
        } else {
            JSON_LINK_WASH_LIGHT
        });

        let mut toolbar = h_flex()
            .gap_2()
            .items_center()
            .px(px(12.))
            .py(px(8.))
            .border_b_1()
            .border_color(border)
            .child(div().flex_1().min_w_0().child(Input::new(&self.search_input)))
            .child(
                Button::new("editor-search-regex")
                    .icon(IconName::Replace)
                    .tooltip(if search_regex {
                        "Regex on — click to search as plain text"
                    } else {
                        "Regex off — click to search with an expression"
                    })
                    .when(!search_regex, |button| button.ghost())
                    .cursor_pointer()
                    .compact()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.search_regex = !this.search_regex;
                        let query = this.search_input.read(cx).value().to_string();
                        this.run_search(query, window, cx);
                    })),
            );
        if has_matches {
            toolbar = toolbar
                .child(
                    Button::new("editor-prev")
                        .icon(IconName::ChevronUp)
                        .tooltip("Previous match")
                        .outline()
                        .cursor_pointer()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| this.step_match(-1, cx))),
                )
                .child(
                    Button::new("editor-next")
                        .icon(IconName::ChevronDown)
                        .tooltip("Next match")
                        .outline()
                        .cursor_pointer()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| this.step_match(1, cx))),
                );
            if let Some(label) = match_label {
                toolbar = toolbar.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().foreground)
                        .child(label),
                );
            }
        }
        if self.read_only {
            toolbar = toolbar.child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child("Read-only"),
            );
        }
        if self.is_log {
            let mut level_chips = h_flex().items_center().gap(px(2.));
            for (index, level) in [
                LogLevel::Trace,
                LogLevel::Debug,
                LogLevel::Info,
                LogLevel::Warn,
                LogLevel::Error,
            ]
            .into_iter()
            .enumerate()
            {
                let enabled = level_filter.contains(level);
                let color = level_chip_color(level, danger, warning, info, muted);
                level_chips = level_chips.child(
                    div()
                        .id(("editor-level", index))
                        .cursor_pointer()
                        .rounded(px(3.))
                        .px(px(4.))
                        .py(px(1.))
                        .text_xs()
                        .when(enabled, |chip| chip.text_color(color).bg(color.opacity(0.12)))
                        .when(!enabled, |chip| chip.text_color(muted.opacity(0.6)))
                        .hover(|chip| chip.bg(color.opacity(0.08)))
                        .child(level_chip_label(level))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.set_level_filter(level, cx)),
                        ),
                );
            }
            toolbar = toolbar.child(level_chips);
        }
        toolbar = toolbar
            .child(
                div()
                    .h(px(24.))
                    .w(px(8.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .child(Separator::vertical()),
            )
            .child(
                Button::new("editor-follow")
                    .icon(Icon::default().data(include_bytes!(
                        "../../assets/icons/circle-fading-play.svg"
                    )))
                    .tooltip(if follow { "Following" } else { "Follow tail" })
                    .when(!follow, |button| button.ghost())
                    .cursor_pointer()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_follow(!this.follow, cx);
                    })),
            )
            .child(
                Button::new("editor-wrap")
                    .icon(Icon::default().data(include_bytes!("../../assets/icons/text-wrap.svg")))
                    .tooltip("Toggle soft wrap (Alt+Z)")
                    .when(!soft_wrap, |button| button.ghost())
                    .cursor_pointer()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_soft_wrap(cx))),
            )
            .child(
                Button::new("editor-collapse")
                    .icon(if collapse_rows {
                        Icon::default().data(include_bytes!(
                            "../../assets/icons/list-chevrons-down-up.svg"
                        ))
                    } else {
                        Icon::default().data(include_bytes!(
                            "../../assets/icons/list-chevrons-up-down.svg"
                        ))
                    })
                    .tooltip(if collapse_rows {
                        "Showing every line — click to collapse stack traces"
                    } else {
                        "Collapse stack traces into one row"
                    })
                    .when(!collapse_rows, |button| button.ghost())
                    .cursor_pointer()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        let on = !this.rows_read().collapse();
                        this.set_collapse(on, cx);
                    })),
            )
            .child(
                Button::new("editor-download")
                    .icon(gpui_kit::assets::IconName::Download)
                    .tooltip("Download")
                    .outline()
                    .cursor_pointer()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| this.download(cx))),
            );

        let rows = self.rows.clone();
        let render_row = move |ix: usize| -> AnyElement {
            let (doc_line, hidden, expanded) = rows
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .row(ix)
                .map(|row| (row.line(), row.hidden(), row.expanded()))
                .unwrap_or((ix, 0, false));
            let reveal_match = current_hit
                .filter(|hit| hit.line == doc_line)
                .map(|hit| hit.start..hit.end);
            let json_hover_span = json_modifier
                .then(|| {
                    let point = hover?;
                    if point.line != doc_line {
                        return None;
                    }
                    json_spans
                        .get(&doc_line)
                        .and_then(|spans| span_at_offset(spans, point.offset))
                })
                .flatten();
            line_row(
                doc_line,
                hidden,
                expanded,
                &document,
                highlighter.as_ref(),
                highlight_colors,
                &match_styles,
                &cursors,
                pointer.clone(),
                editor.clone(),
                selection_color,
                caret_color,
                muted,
                danger,
                warning,
                info,
                is_dark,
                json_hover_span,
                link_color,
                soft_wrap,
                reveal_match,
            )
            .into_any_element()
        };
        let list: AnyElement = if soft_wrap {
            let state = self.list_state.clone();
            list(state, move |ix, _, _| render_row(ix))
                .flex_1()
                .into_any_element()
        } else {
        let mut list = gpui_kit::gpui::uniform_list("editor-lines", row_count, move |visible, _window, _cx| {
            visible.map(&render_row).collect::<Vec<_>>()
        })
        .flex_1()
        .track_scroll(&scroll)
        .with_horizontal_sizing_behavior(
            gpui_kit::gpui::ListHorizontalSizingBehavior::Unconstrained,
        );
        if line_count > 0 {
            let width_item = self
                .document
                .index
                .longest_line
                .min(line_count - 1)
                .min(MAX_WIDTH_ITEM);
            list = list.with_width_from_item(Some(width_item));
        }
        list.on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
            let lines = match event.delta {
                ScrollDelta::Lines(lines) => lines.y,
                ScrollDelta::Pixels(pixels) => {
                    f32::from(pixels.y) / f32::from(window.line_height())
                }
            };
            if lines < 0. {
                this.scroll_top_line =
                    this.scroll_top_line.saturating_sub((-lines) as usize);
            } else if lines > 0. {
                let max = this.visible_count().saturating_sub(1);
                this.scroll_top_line =
                    (this.scroll_top_line + lines as usize).min(max);
            }
            if this.follow {
                this.follow = follow_after_scroll(this.follow, -lines as i32);
                Arc::make_mut(&mut this.document).follow = this.follow;
                cx.notify();
            }
        }))
        .into_any_element()
        };

        let font_settings = Settings::load();
        let font_size = zoomed_font_size(font_settings.editor_font_size_px(), self.zoom_steps);
        let mut root = v_flex()
            .id("editor-view")
            .debug_selector(|| "#editor-view".to_string())
            .size_full()
            .min_h_0()
            .font_family(font_settings.editor_font_family())
            .text_size(px(font_size))
            .font_weight(font_settings.editor_font_weight.to_gpui())
            .line_height(px(font_size * font_settings.editor_line_height.factor()))
            .track_focus(&self.pane_focus)
            .key_context("Editor")
            .on_action(cx.listener(|this, _: &EditorFocusSearch, window, cx| {
                this.focus_search(window, cx);
            }))
            .on_action(cx.listener(|this, _: &EditorClearSearch, window, cx| {
                this.clear_search(window, cx);
            }))
            .on_action(cx.listener(|this, _: &EditorPageUp, window, cx| {
                this.scroll_by_page(-1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &EditorPageDown, window, cx| {
                this.scroll_by_page(1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &EditorCopySelection, _, cx| {
                if !this.copy_caret_selection(cx) {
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
            .on_action(cx.listener(|this, _: &ToggleSoftWrap, _, cx| this.toggle_soft_wrap(cx)))
            .on_action(cx.listener(|this, _: &EditorZoomIn, _, cx| this.zoom(1, cx)))
            .on_action(cx.listener(|this, _: &EditorZoomOut, _, cx| this.zoom(-1, cx)))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if this.handle_caret_key(&event.keystroke, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_modifiers_changed(cx.listener(|this, event: &ModifiersChangedEvent, _, cx| {
                let secondary = event.modifiers.secondary(cx);
                if this.json_modifier != secondary {
                    this.json_modifier = secondary;
                    if secondary {
                        if let Some(point) = this.hover {
                            this.ensure_json_spans(point.line, cx);
                        }
                    }
                    cx.notify();
                }
            }))
            .child(toolbar)
            .child(
                v_flex()
                    .id("editor-list")
                    .debug_selector(|| "#editor-list".to_string())
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .bg(background)
                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                        if !hovered {
                            this.clear_hover(cx);
                        }
                    }))
                    .child(list)
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .child(if soft_wrap {
                                Scrollbar::vertical(&self.list_state)
                                    .mode(ScrollbarMode::Always)
                                    .into_any_element()
                            } else {
                                Scrollbar::vertical(&self.scroll)
                                    .mode(ScrollbarMode::Always)
                                    .into_any_element()
                            }),
                    )
                    .when(!soft_wrap, |this| {
                        this.child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .child(
                                    Scrollbar::horizontal(&self.scroll)
                                        .mode(ScrollbarMode::Always),
                                ),
                        )
                    }),
            );

        if let Some(progress) = progress {
            let mut row = h_flex()
                .gap_2()
                .px(px(12.))
                .py(px(4.))
                .child(format!("{}/{}", progress.done, progress.total));
            if let Some(token) = cancel {
                row = row.child(
                    Button::new("editor-cancel")
                        .label("Cancel").cursor_pointer()
                        .on_click(cx.listener(move |_, _, _, _| token.cancel())),
                );
            }
            root = root.child(row);
        }
        root = root.child(
            h_flex()
                .items_center()
                .gap(px(12.))
                .px(px(12.))
                .py(px(6.))
                .border_t_1()
                .border_color(border)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .text_color(muted)
                        .child(path),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(format!(
                            "{} · {total_len} bytes",
                            count_label(row_count, line_count)
                        )),
                ),
        );
        root
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_render_at_any_scroll_offset() {
        // The list asks for the rows its own offset put on screen, which can be
        // far past a window estimated before layout. Indexing a precomputed
        // slice crashed the app on large files.
        let body: Vec<u8> = (0..2000)
            .flat_map(|line| format!("line {line}\n").into_bytes())
            .collect();
        let document = Document::from_bytes("/tmp/big.log", &body);
        for ix in [0, 44, 1247, 1999] {
            assert!(document.line_str(ix).is_some());
        }
    }

    #[test]
    fn zoomed_font_size_clamps_to_readable_range() {
        assert_eq!(zoomed_font_size(13.0, 0), 13.0);
        assert_eq!(zoomed_font_size(13.0, 1), 14.0);
        assert_eq!(zoomed_font_size(13.0, -2), 11.0);
        assert_eq!(zoomed_font_size(13.0, 100), MAX_ZOOM_FONT_SIZE);
        assert_eq!(zoomed_font_size(13.0, -100), MIN_ZOOM_FONT_SIZE);
        // An unzoomed view keeps whatever size the settings file has.
        assert_eq!(zoomed_font_size(96.0, 0), 96.0);
    }

    #[test]
    fn follow_turns_off_on_scroll_up() {
        assert!(follow_after_scroll(true, 0));
        assert!(follow_after_scroll(true, 5));
        assert!(!follow_after_scroll(true, -1));
        assert!(!follow_after_scroll(false, 5));
    }

    #[test]
    fn count_label_reports_filtered_rows() {
        assert_eq!(count_label(10, 10), "10 lines");
        assert_eq!(count_label(3, 10), "3 of 10 lines");
    }

    #[test]
    fn match_navigation_skips_hidden_lines() {
        let matches = vec![
            SearchMatch {
                line: 0,
                start: 0,
                end: 1,
            },
            SearchMatch {
                line: 4,
                start: 0,
                end: 1,
            },
            SearchMatch {
                line: 9,
                start: 0,
                end: 1,
            },
        ];
        let visible = |line: usize| line != 4;
        assert_eq!(next_visible_match(&matches, Some(0), 1, visible), Some(2));
        assert_eq!(next_visible_match(&matches, Some(2), 1, visible), Some(0));
        assert_eq!(next_visible_match(&matches, Some(0), -1, visible), Some(2));
        assert_eq!(next_visible_match(&matches, None, 1, visible), Some(0));
        assert_eq!(next_visible_match(&matches, Some(1), 1, visible), Some(2));
        assert_eq!(next_visible_match(&matches, Some(1), 1, |_| false), None);
    }

    #[test]
    fn invalid_regex_is_reported_instead_of_panicking() {
        let document = Document::from_bytes("/tmp/app.log", b"alpha\nbeta\n");

        // `[` used to panic via `compile_regex(...).unwrap()`.
        let error =
            search_document(&document, "[", true, 100).expect_err("invalid regex must error");
        assert!(!error.is_empty());

        // Valid expressions still search normally.
        let matches = search_document(&document, "alpha", false, 100).expect("valid search");
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].line, 0);
    }

    #[test]
    fn current_match_index_is_global_across_filtered_ranges() {
        let matches = vec![
            SearchMatch {
                line: 0,
                start: 0,
                end: 1,
            },
            SearchMatch {
                line: 0,
                start: 2,
                end: 3,
            },
            SearchMatch {
                line: 5,
                start: 0,
                end: 1,
            },
            SearchMatch {
                line: 9,
                start: 1,
                end: 2,
            },
        ];

        let visible = matches_in_range(&matches, 5..10);
        assert_eq!(visible.len(), 2);
        // Filtering to the visible range must not renumber matches: the first
        // visible match is still index 2 in the full list.
        assert_eq!(visible[0].0, 2);
        assert_eq!(visible[1].0, 3);

        assert!(matches_in_range(&matches, 1..5).is_empty());
    }

    fn assert_highlight_spans_well_formed(line: &str, spans: &[(Range<usize>, HighlightStyle)]) {
        let len = line.len();
        for (i, (range, _)) in spans.iter().enumerate() {
            assert!(range.start <= range.end, "empty or inverted range at {i}");
            assert!(range.end <= len, "range {range:?} past line length {len}");
            assert!(
                line.is_char_boundary(range.start) && line.is_char_boundary(range.end),
                "range {range:?} not on char boundaries"
            );
            if i > 0 {
                let prev = &spans[i - 1].0;
                assert!(
                    prev.end <= range.start,
                    "overlapping spans: {:?} and {:?}",
                    prev,
                    range
                );
            }
        }
    }

    #[test]
    fn merged_highlights_on_long_json_log_line_are_well_formed() {
        use crate::editor::{HighlightColors, LogHighlighter};

        let line = concat!(
            "2026-03-15T14:22:01.891Z ERROR app=payments request_id=\"7f3c9a2e\" ",
            "status=500 body={\"level\":\"ERROR\",\"message\":\"timeout\",\"retry\":true,\"count\":42,",
            "\"url\":\"https://example.com/api/v1/transfer?from=acct&to=acct&amount=999999\"}"
        );
        let highlighter = LogHighlighter::new();
        let colors = HighlightColors::default();
        let mut row_ctx = HighlightContext {
            colors,
            previous_level: Some(crate::editor::LogLevel::Info),
        };
        let syntax = highlighter.highlight(line, &mut row_ctx);
        let search = vec![
            (
                line.find("timeout").unwrap()..line.find("timeout").unwrap() + "timeout".len(),
                HighlightStyle {
                    background_color: Some(gpui_kit::gpui::hsla(50., 0.8, 0.5, 1.)),
                    ..Default::default()
                },
            ),
            (
                line.find("500").unwrap()..line.find("500").unwrap() + 3,
                HighlightStyle {
                    background_color: Some(gpui_kit::gpui::hsla(50., 0.8, 0.5, 1.)),
                    ..Default::default()
                },
            ),
        ];
        let merged = merge_line_highlights(syntax, &search);
        assert!(!merged.is_empty());
        assert_highlight_spans_well_formed(line, &merged);
    }
}
