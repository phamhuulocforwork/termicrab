//! Read-only, virtualized log viewer tab.

use std::{ops::Range, sync::Arc};

use gpui::prelude::*;
use gpui::{
    Context, Entity, EventEmitter, HighlightStyle, Render, ScrollDelta, ScrollStrategy,
    ScrollWheelEvent, StyledText, UniformListScrollHandle, Window, div,
};
use gpui_component::button::Button;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{ActiveTheme, h_flex, v_flex};
use tokio_util::sync::CancellationToken;

use crate::{
    editor::{
        Document, HighlightContext, LineHighlighter, SearchMatch, find_matches,
    },
    ssh::{SftpClient, sftp::TransferProgress},
};

fn visible_lines(line_count: usize, viewport_lines: usize, top: usize) -> Range<usize> {
    let start = top.min(line_count);
    start..(start + viewport_lines.max(1)).min(line_count)
}

fn follow_after_scroll(follow: bool, lines: i32) -> bool {
    if lines < 0 { false } else { follow }
}

struct HighlightedLine {
    text: String,
    spans: Vec<(Range<usize>, HighlightStyle)>,
}

pub struct EditorView {
    client: SftpClient,
    document: Document,
    highlighter: Arc<dyn LineHighlighter>,
    context: HighlightContext,
    search_input: Entity<InputState>,
    matches: Vec<SearchMatch>,
    current_match: Option<usize>,
    error: Option<String>,
    progress: Option<TransferProgress>,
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
            document: Document::new(path.clone()),
            highlighter,
            context: HighlightContext::default(),
            search_input,
            matches: Vec::new(),
            current_match: None,
            error: None,
            progress: None,
            scroll: UniformListScrollHandle::new(),
            follow: false,
        };
        this.load(path, cx);
        this
    }

    pub fn path(&self) -> &str {
        &self.document.path
    }

    pub fn set_follow(&mut self, follow: bool, cx: &mut Context<Self>) {
        self.follow = follow;
        self.document.follow = follow;
        if follow {
            let count = self.document.line_count();
            self.scroll.scroll_to_item(count.saturating_sub(1), ScrollStrategy::Bottom);
        }
        cx.notify();
    }

    fn load(&mut self, path: String, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let result = tokio::spawn(async move {
                Document::load(&client, &path, |_| {}, CancellationToken::new()).await
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(Ok(document)) => {
                        this.document = document;
                        this.error = None;
                        this.context = HighlightContext::default();
                        if this.follow {
                            this.start_tail(cx);
                        }
                    }
                    Ok(Err(err)) => this.error = Some(err.to_string()),
                    Err(err) => this.error = Some(err.to_string()),
                }
                this.progress = None;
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
                let document = match this.update(cx, |this, _| {
                    this.follow.then(|| this.document.clone())
                }) {
                    Ok(Some(document)) => document,
                    Ok(None) => continue,
                    Err(_) => break,
                };
                let client = client.clone();
                let result = tokio::spawn(async move {
                    let mut document = document;
                    document.poll_tail(&client).await.map(|update| (document, update))
                })
                .await;
                let _ = this.update(cx, |this, cx| {
                    if let Ok(Ok((document, _update))) = result {
                        this.document = document;
                        let count = this.document.line_count();
                        this.scroll.scroll_to_item(count.saturating_sub(1), ScrollStrategy::Bottom);
                        cx.notify();
                    } else if let Ok(Err(err)) = result {
                        this.error = Some(err.to_string());
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn run_search(&mut self, query: String, _window: &mut Window, cx: &mut Context<Self>) {
        if query.trim().is_empty() {
            self.matches.clear();
            self.current_match = None;
            cx.notify();
            return;
        }
        match find_matches(&self.document, &crate::editor::compile_regex(&query).unwrap(), 10_000) {
            Ok(matches) => {
                self.current_match = (!matches.is_empty()).then_some(0);
                if let Some(m) = matches.first() {
                    self.scroll.scroll_to_item(m.line, ScrollStrategy::Center);
                }
                self.matches = matches;
                self.error = None;
            }
            Err(err) => self.error = Some(err.to_string()),
        }
        cx.notify();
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

    fn highlight_line(&mut self, line: usize, match_spans: &[(Range<usize>, HighlightStyle)]) -> HighlightedLine {
        let text = self.document.line_str(line).unwrap_or_default();
        let mut spans = self.highlighter.highlight(&text, &mut self.context);
        for (range, style) in match_spans {
            spans.push((range.clone(), style.clone()));
        }
        HighlightedLine { text, spans }
    }
}

impl EventEmitter<()> for EditorView {}

impl Render for EditorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let rows = (f32::from(window.viewport_size().height) / f32::from(window.line_height()))
            .max(1.) as usize
            + 2;
        let top = self.scroll.0.borrow().base_handle.logical_scroll_top().0;
        let range = visible_lines(self.document.line_count(), rows, top);
        let has_current = self.current_match.is_some();
        let filter = |m: &&SearchMatch| has_current && m.line >= range.start && m.line < range.end;
        let mut lines = Vec::with_capacity(range.len());
        for ix in range.clone() {
            let mut match_spans = Vec::new();
            for (ix_match, m) in self.matches.iter().filter(filter).enumerate() {
                if m.line == ix {
                    match_spans.push((
                        m.start..m.end,
                        HighlightStyle {
                            background_color: Some(if Some(ix_match) == self.current_match {
                                cx.theme().warning
                            } else {
                                cx.theme().muted_foreground
                            }),
                            ..Default::default()
                        },
                    ));
                }
            }
            lines.push(self.highlight_line(ix, &match_spans));
        }

        let error = self.error.clone();
        let progress = self.progress.clone();
        let path = self.document.path.clone();
        let line_count = self.document.line_count();
        let total_len = self.document.total_len;

        v_flex()
            .id("editor-view")
            .size_full()
            .gap_2()
            .p_3()
            .child(
                h_flex()
                    .gap_2()
                    .child(Input::new(&self.search_input))
                    .child(
                        Button::new("editor-prev")
                            .label("Trước")
                            .on_click(cx.listener(|this, _, _, cx| this.step_match(-1, cx))),
                    )
                    .child(
                        Button::new("editor-next")
                            .label("Sau")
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
                    .flex_1()
                    .overflow_hidden()
                    .child(
                        gpui::uniform_list("editor-lines", line_count, move |visible, _window, _cx| {
                            visible
                                .map(|ix| {
                                    let line = &lines[ix - range.start];
                                    h_flex()
                                        .gap_2()
                                        .child(format!("{}", ix + 1))
                                        .child(
                                            StyledText::new(line.text.clone())
                                                .with_highlights(line.spans.iter().cloned()),
                                        )
                                })
                                .collect::<Vec<_>>()
                        })
                        .track_scroll(self.scroll.clone())
                        .with_horizontal_sizing_behavior(
                            gpui::ListHorizontalSizingBehavior::Unconstrained,
                        )
                        .with_width_from_item(Some(self.document.index.longest_line.min(line_count.saturating_sub(1))))
                        .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, window, cx| {
                            let lines = match event.delta {
                                ScrollDelta::Lines(lines) => lines.y,
                                ScrollDelta::Pixels(pixels) => {
                                    f32::from(pixels.y) / f32::from(window.line_height())
                                }
                            };
                            if this.follow {
                                this.follow = follow_after_scroll(this.follow, -lines as i32);
                                this.document.follow = this.follow;
                                cx.notify();
                            }
                        })),
                    ),
            )
            .when_some(error, |this, error| this.child(div().child(error)))
            .when_some(progress, |this, progress| {
                this.child(format!("{}/{}", progress.done, progress.total))
            })
            .child(format!("{} · {} dòng · {} bytes", path, line_count, total_len))
    }
}
