//! Read-only, virtualized log viewer tab.

use std::{ops::Range, sync::Arc};

use gpui_kit::gpui::prelude::*;
use gpui_kit::gpui::{
    Context, Entity, EventEmitter, HighlightStyle, Render, ScrollDelta, ScrollStrategy,
    ScrollEvent, StyledText, UniformListScrollHandle, Window, div, px,
};
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::{ActiveTheme, IconName, h_flex, v_flex};
use tokio_util::sync::CancellationToken;

use crate::{
    editor::{
        Document, HighlightContext, LineHighlighter, SearchMatch, TailAction, compile_regex,
        document::{LOAD_CONCURRENCY, plan_tail_action, ranges_for}, find_matches,
    },
    ssh::{SftpClient, sftp::TransferProgress},
};

/// Upper bound for the horizontal sizing hint. A pathological single line must
/// not force the virtualized list to measure an unbounded width.
const MAX_WIDTH_ITEM: usize = 20_000;
/// Maximum number of search hits kept in memory.
const SEARCH_CAP: usize = 10_000;

fn visible_lines(line_count: usize, viewport_lines: usize, top: usize) -> Range<usize> {
    let start = top.min(line_count);
    start..(start + viewport_lines.max(1)).min(line_count)
}

fn follow_after_scroll(follow: bool, lines: i32) -> bool {
    lines >= 0 && follow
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

/// Compile and run a search, turning an invalid pattern into a displayable
/// error instead of panicking. Kept pure so it can run on a blocking thread.
fn search_document(
    document: &Document,
    query: &str,
    cap: usize,
) -> Result<Vec<SearchMatch>, String> {
    let regex = compile_regex(query).map_err(|error| error.to_string())?;
    find_matches(document, &regex, cap).map_err(|error| error.to_string())
}

struct HighlightedLine {
    text: String,
    spans: Vec<(Range<usize>, HighlightStyle)>,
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
    highlighter: Arc<dyn LineHighlighter>,
    context: HighlightContext,
    search_input: Entity<InputState>,
    matches: Vec<SearchMatch>,
    current_match: Option<usize>,
    search_generation: u64,
    /// Errors are queued here (async bodies have no `Window`) and flushed as
    /// toasts at the top of `render`.
    pending_notices: Vec<Notification>,
    progress: Option<TransferProgress>,
    load_cancel: Option<CancellationToken>,
    load_generation: u64,
    loaded: bool,
    scroll: UniformListScrollHandle,
    follow: bool,
}

impl EditorView {
    pub fn new(
        client: SftpClient,
        path: String,
        highlighter: Arc<dyn LineHighlighter>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("Tìm kiếm (regex)"));
        cx.subscribe_in(&search_input, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                let query = this.search_input.read(cx).value().to_string();
                this.run_search(query, window, cx);
            }
        })
        .detach();
        let mut this = Self {
            client,
            document: Arc::new(Document::new(path.clone())),
            highlighter,
            context: HighlightContext::default(),
            search_input,
            matches: Vec::new(),
            current_match: None,
            search_generation: 0,
            pending_notices: Vec::new(),
            progress: None,
            load_cancel: None,
            load_generation: 0,
            loaded: false,
            scroll: UniformListScrollHandle::new(),
            follow: false,
        };
        this.load(path, cx);
        this.start_tail(cx);
        this
    }

    pub fn path(&self) -> &str {
        &self.document.path
    }

    pub fn set_follow(&mut self, follow: bool, cx: &mut Context<Self>) {
        self.follow = follow;
        Arc::make_mut(&mut self.document).follow = follow;
        if follow {
            self.scroll_to_last();
        }
        cx.notify();
    }

    fn scroll_to_last(&self) {
        let count = self.document.line_count();
        self.scroll
            .scroll_to_item(count.saturating_sub(1), ScrollStrategy::Bottom);
    }

    /// Queue an error toast. The id is fixed, so a failing tail poll replaces
    /// the previous message instead of stacking one toast per second.
    fn notify_error(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.pending_notices.push(
            Notification::error(message.into())
                .title("Lỗi editor")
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
                        this.context = HighlightContext::default();
                        this.loaded = true;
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
                            this.context = HighlightContext::default();
                            this.scroll_to_last();
                            cx.notify();
                        }
                        Ok(Ok(TailPoll::Appended { writes, total })) => {
                            let document = Arc::make_mut(&mut this.document);
                            for (offset, bytes) in writes {
                                document.append_chunk(offset, &bytes);
                            }
                            document.total_len = total;
                            this.scroll_to_last();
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
        cx.spawn(async move |this, cx| {
            let result = tokio::task::spawn_blocking(move || {
                search_document(document.as_ref(), &query, SEARCH_CAP)
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                if this.search_generation != generation {
                    return;
                }
                match result {
                    Ok(Ok(matches)) => {
                        this.current_match = (!matches.is_empty()).then_some(0);
                        if let Some(hit) = matches.first() {
                            this.scroll.scroll_to_item(hit.line, ScrollStrategy::Center);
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
        let current = self.current_match.unwrap_or(0) as isize;
        let next = (current + delta).rem_euclid(self.matches.len() as isize) as usize;
        self.current_match = Some(next);
        self.scroll
            .scroll_to_item(self.matches[next].line, ScrollStrategy::Center);
        cx.notify();
    }

    fn highlight_line(
        &mut self,
        line: usize,
        match_spans: &[(Range<usize>, HighlightStyle)],
    ) -> HighlightedLine {
        let text = self.document.line_str(line).unwrap_or_default();
        let mut spans = self.highlighter.highlight(&text, &mut self.context);
        for (range, style) in match_spans {
            spans.push((range.clone(), *style));
        }
        HighlightedLine { text, spans }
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
        let rows = (f32::from(window.viewport_size().height) / f32::from(window.line_height()))
            .max(1.) as usize
            + 2;
        let top = self.scroll.0.borrow().base_handle.logical_scroll_top().0;
        let range = visible_lines(self.document.line_count(), rows, top);
        let has_current = self.current_match.is_some();
        let visible_matches = if has_current {
            matches_in_range(&self.matches, range.clone())
        } else {
            Vec::new()
        };
        let mut lines = Vec::with_capacity(range.len());
        for ix in range.clone() {
            let mut match_spans = Vec::new();
            for (match_index, hit) in &visible_matches {
                if hit.line == ix {
                    match_spans.push((
                        hit.start..hit.end,
                        HighlightStyle {
                            background_color: Some(
                                if Some(*match_index) == self.current_match {
                                    cx.theme().warning
                                } else {
                                    cx.theme().muted_foreground
                                },
                            ),
                            ..Default::default()
                        },
                    ));
                }
            }
            lines.push(self.highlight_line(ix, &match_spans));
        }

        let progress = self.progress;
        let cancel = self.load_cancel.clone();
        let path = self.document.path.clone();
        let line_count = self.document.line_count();
        let total_len = self.document.total_len;
        let match_label = if self.matches.is_empty() {
            "Không có kết quả tìm kiếm".to_string()
        } else {
            format!(
                "Kết quả {}/{}",
                self.current_match.map(|index| index + 1).unwrap_or(0),
                self.matches.len()
            )
        };
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;

        let mut root = v_flex()
            .id("editor-view")
            .debug_selector(|| "#editor-view".to_string())
            .size_full()
            .gap_2()
            .p(px(16.))
            .child(
                h_flex()
                    .gap_2()
                    .child(Input::new(&self.search_input))
                    .child(
                        Button::new("editor-prev")
                            .icon(IconName::ChevronUp)
                            .tooltip("Kết quả trước")
                            .on_click(cx.listener(|this, _, _, cx| this.step_match(-1, cx))),
                    )
                    .child(
                        Button::new("editor-next")
                            .icon(IconName::ChevronDown)
                            .tooltip("Kết quả sau")
                            .on_click(cx.listener(|this, _, _, cx| this.step_match(1, cx))),
                    )
                    .child(
                        Button::new("editor-follow")
                            .label(if self.follow { "Follow: on" } else { "Follow: off" })
                            .on_click(cx.listener(|this, _, _, cx| {
                                let follow = !this.follow;
                                this.set_follow(follow, cx);
                            })),
                    ),
            )
            .child(
                v_flex()
                    .id("editor-list")
                    .debug_selector(|| "#editor-list".to_string())
                    .flex_1()
                    .overflow_hidden()
                    .child(
                        gpui_kit::gpui::uniform_list("editor-lines", line_count, move |visible, _window, _cx| {
                            visible
                                .map(|ix| {
                                    let line = &lines[ix - range.start];
                                    h_flex()
                                        .gap(px(12.))
                                        .px(px(12.))
                                        .items_center()
                                        .child(
                                            div()
                                                .w(px(48.))
                                                .text_right()
                                                .text_xs()
                                                .text_color(muted)
                                                .child(format!("{}", ix + 1)),
                                        )
                                        .child(
                                            StyledText::new(line.text.clone())
                                                .with_highlights(line.spans.iter().cloned()),
                                        )
                                })
                                .collect::<Vec<_>>()
                        })
                        .track_scroll(&self.scroll)
                        .with_horizontal_sizing_behavior(
                            gpui_kit::gpui::ListHorizontalSizingBehavior::Unconstrained,
                        )
                        .with_width_from_item(Some(
                            self.document.index.longest_line.min(MAX_WIDTH_ITEM),
                        ))
                        .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                            let lines = match event.delta {
                                ScrollDelta::Lines(lines) => lines.y,
                                ScrollDelta::Pixels(pixels) => {
                                    f32::from(pixels.y) / f32::from(window.line_height())
                                }
                            };
                            if this.follow {
                                this.follow = follow_after_scroll(this.follow, -lines as i32);
                                Arc::make_mut(&mut this.document).follow = this.follow;
                                cx.notify();
                            }
                        })),
                    ),
            );

        if let Some(progress) = progress {
            let mut row = h_flex()
                .gap_2()
                .child(format!("{}/{}", progress.done, progress.total));
            if let Some(token) = cancel {
                row = row.child(
                    Button::new("editor-cancel")
                        .label("Huỷ").cursor_pointer()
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
                        .child(format!("{line_count} dòng · {total_len} bytes")),
                )
                .child(div().text_xs().text_color(cx.theme().foreground).child(match_label)),
        );
        root
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_lines_are_bounded() {
        // A 100 000-line document with a 40-line viewport decodes at most 40.
        let range = visible_lines(100_000, 40, 0);
        assert_eq!(range, 0..40);
        assert_eq!(range.len(), 40);

        // Near the end the range is clamped instead of running past the file.
        assert_eq!(visible_lines(100_000, 40, 99_990), 99_990..100_000);
        assert!(visible_lines(100_000, 40, 100_000).is_empty());
        assert!(visible_lines(0, 40, 0).is_empty());

        // No scroll position ever yields more than one viewport of lines.
        for top in [0, 1, 37, 12_345, 99_999, 100_000, 200_000] {
            assert!(visible_lines(100_000, 40, top).len() <= 40);
        }
    }

    #[test]
    fn follow_turns_off_on_scroll_up() {
        assert!(follow_after_scroll(true, 0));
        assert!(follow_after_scroll(true, 5));
        assert!(!follow_after_scroll(true, -1));
        assert!(!follow_after_scroll(false, 5));
    }

    #[test]
    fn invalid_regex_is_reported_instead_of_panicking() {
        let document = Document::from_bytes("/tmp/app.log", b"alpha\nbeta\n");

        // `[` used to panic via `compile_regex(...).unwrap()`.
        let error = search_document(&document, "[", 100).expect_err("invalid regex must error");
        assert!(!error.is_empty());

        // Valid expressions still search normally.
        let matches = search_document(&document, "alpha", 100).expect("valid regex");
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
}
