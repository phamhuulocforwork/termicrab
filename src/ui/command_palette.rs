//! Generic command palette: filterable list of registered actions.

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, Icon, h_flex, v_flex};
use gpui_kit::Focusable;
use gpui_kit::gpui::prelude::*;
use gpui_kit::gpui::{
    Context, Entity, EventEmitter, FocusHandle, KeyDownEvent, Render, Window, div, px,
};

/// One row in the palette list.
#[derive(Clone)]
pub struct CommandPaletteEntry {
    pub id: String,
    pub label: String,
    pub icon: Option<IconName>,
    /// Optional right-aligned hint, e.g. the macro scope ("Global", host name).
    pub detail: Option<String>,
    pub enabled: bool,
}

/// What the palette is currently listing.
///
/// `Commands` is the Zed-style default: actions stay hidden until the query
/// starts with `>`. `Entries` is a plain filterable list (macros after
/// selecting "Run macro").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PaletteMode {
    Commands,
    Entries,
}

/// Registered command-palette actions. Settings can disable entries by id.
pub const PALETTE_ACTION_REGISTRY: &[(&str, &str)] = &[("run-macro", "Run macro")];

/// Registered workspace action (handler wired in `WorkspaceView`).
#[derive(Clone)]
pub struct PaletteAction {
    pub id: &'static str,
    pub label: &'static str,
    pub icon: Option<IconName>,
    pub enabled: bool,
}

impl PaletteAction {
    pub fn to_entry(self) -> CommandPaletteEntry {
        CommandPaletteEntry {
            id: self.id.to_string(),
            label: self.label.to_string(),
            icon: self.icon,
            detail: None,
            enabled: self.enabled,
        }
    }
}

pub enum CommandPaletteEvent {
    Cancel,
    Selected { id: String },
}

impl EventEmitter<CommandPaletteEvent> for CommandPalette {}

pub struct CommandPalette {
    entries: Vec<CommandPaletteEntry>,
    query_input: Entity<InputState>,
    /// Index into the filtered list (disabled rows included, so arrows always move).
    selected: usize,
    focus: FocusHandle,
    mode: PaletteMode,
}

/// Query used to match entries. In `Commands` mode actions are hidden until
/// the query starts with `>`; the marker itself is not matched.
fn effective_query(mode: PaletteMode, query: &str) -> Option<String> {
    match mode {
        PaletteMode::Commands => query.strip_prefix('>').map(|rest| rest.trim().to_string()),
        PaletteMode::Entries => Some(query.to_string()),
    }
}

/// Substring or ordered-subsequence match (light fuzzy filter).
pub fn fuzzy_match(query: &str, label: &str) -> bool {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return true;
    }
    let label = label.to_lowercase();
    if label.contains(&query) {
        return true;
    }
    let mut qi = query.chars();
    let mut next = qi.next();
    for ch in label.chars() {
        if Some(ch) == next {
            next = qi.next();
            if next.is_none() {
                return true;
            }
        }
    }
    false
}

impl CommandPalette {
    pub fn new(
        _title: impl Into<String>,
        entries: Vec<CommandPaletteEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = "Type > for commands…".to_string();
        let query_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let focus = cx.focus_handle();
        cx.subscribe_in(&query_input, window, |this, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.selected = 0;
                cx.notify();
            }
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.activate_selected(cx);
            }
        })
        .detach();
        Self {
            entries,
            query_input,
            selected: 0,
            focus,
            mode: PaletteMode::Commands,
        }
    }

    pub fn focus_query(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.query_input
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
    }

    pub fn configure(
        &mut self,
        title: impl Into<String>,
        entries: Vec<CommandPaletteEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title: String = title.into();
        self.entries = entries;
        self.selected = 0;
        self.mode = PaletteMode::Entries;
        self.query_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.set_placeholder(format!("Filter {}…", title.to_lowercase()), window, cx);
        });
        cx.notify();
    }

    fn filtered_indices(&self, cx: &Context<Self>) -> Vec<usize> {
        let query = self.query_input.read(cx).value();
        let Some(query) = effective_query(self.mode, &query) else {
            return Vec::new();
        };
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| fuzzy_match(&query, &entry.label))
            .map(|(index, _)| index)
            .collect()
    }

    fn clamp_selected(&mut self, cx: &Context<Self>) {
        let filtered = self.filtered_indices(cx);
        if filtered.is_empty() {
            self.selected = 0;
        } else if self.selected >= filtered.len() {
            self.selected = filtered.len() - 1;
        }
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let filtered = self.filtered_indices(cx);
        if filtered.is_empty() {
            return;
        }
        let len = filtered.len() as isize;
        self.selected = (self.selected as isize + delta).rem_euclid(len) as usize;
        cx.notify();
    }

    fn activate_selected(&mut self, cx: &mut Context<Self>) {
        let filtered = self.filtered_indices(cx);
        let Some(&entry_index) = filtered.get(self.selected) else {
            return;
        };
        self.activate_index(entry_index, cx);
    }

    fn activate_index(&mut self, entry_index: usize, cx: &mut Context<Self>) {
        if !self.entries.get(entry_index).is_some_and(|e| e.enabled) {
            return;
        }
        let id = self.entries[entry_index].id.clone();
        cx.emit(CommandPaletteEvent::Selected { id });
    }
}

impl Render for CommandPalette {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.clamp_selected(cx);
        let query = self.query_input.read(cx).value();
        let filtered = self.filtered_indices(cx);
        let highlighted_entry = filtered.get(self.selected).copied();

        let muted = cx.theme().muted_foreground;
        let foreground = cx.theme().foreground;
        let active_background = cx.theme().secondary;

        let empty_hint: Option<&'static str> = if filtered.is_empty() {
            match self.mode {
                PaletteMode::Commands if !query.trim_start().starts_with('>') => {
                    Some("Type > for commands")
                }
                PaletteMode::Commands => Some("No matching commands"),
                PaletteMode::Entries if self.entries.is_empty() => Some("No macros available"),
                PaletteMode::Entries => Some("No matching macros"),
            }
        } else {
            None
        };

        let rows = filtered.into_iter().map(|index| {
            let entry = &self.entries[index];
            let active = highlighted_entry == Some(index);
            let text_color = if entry.enabled { foreground } else { muted };
            h_flex()
                .id(("palette-row", index))
                .items_center()
                .justify_between()
                .gap(px(12.))
                .px(px(10.))
                .py(px(6.))
                .rounded(cx.theme().radius_lg)
                .cursor_pointer()
                .when(entry.enabled, |row| {
                    row.on_click(cx.listener(move |this, _, _, cx| {
                        this.activate_index(index, cx);
                    }))
                })
                .when(active, |row| row.bg(active_background))
                .text_sm()
                .text_color(text_color)
                .child(
                    h_flex()
                        .items_center()
                        .gap(px(8.))
                        .when_some(entry.icon, |row, icon| {
                            row.child(Icon::new(icon).size(px(14.)).text_color(text_color))
                        })
                        .child(entry.label.clone()),
                )
                .when_some(entry.detail.clone(), |row, detail| {
                    row.child(div().text_xs().text_color(muted).child(detail))
                })
                .into_any_element()
        });

        v_flex()
            .id("command-palette")
            .debug_selector(|| "#command-palette".to_string())
            .w_full()
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .rounded(cx.theme().radius_lg)
            .shadow_lg()
            .overflow_hidden()
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                match event.keystroke.key.as_str() {
                    "up" => {
                        this.move_selection(-1, cx);
                        cx.stop_propagation();
                    }
                    "down" => {
                        this.move_selection(1, cx);
                        cx.stop_propagation();
                    }
                    "escape" => {
                        cx.emit(CommandPaletteEvent::Cancel);
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(div().px(px(12.)).py(px(10.)).child(Input::new(&self.query_input)))
            .child(div().h(px(1.)).bg(cx.theme().border))
            .child(
                v_flex()
                    .p(px(6.))
                    .gap(px(2.))
                    .max_h(px(320.))
                    .overflow_y_scrollbar()
                    .children(rows)
                    .when_some(empty_hint, |list, hint| {
                        list.child(
                            div()
                                .px(px(10.))
                                .py(px(8.))
                                .text_sm()
                                .text_color(muted)
                                .child(hint),
                        )
                    }),
            )
            .child(
                h_flex()
                    .justify_end()
                    .px(px(12.))
                    .py(px(6.))
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child("↑↓ navigate · Enter run · Esc close"),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_match_substring_and_subsequence() {
        assert!(fuzzy_match("term", "Open terminal"));
        assert!(fuzzy_match("rm", "Run macro"));
        assert!(!fuzzy_match("zzz", "Run macro"));
        assert!(fuzzy_match("", "anything"));
    }

    #[test]
    fn commands_need_gt_prefix() {
        assert_eq!(effective_query(PaletteMode::Commands, "run"), None);
        assert_eq!(
            effective_query(PaletteMode::Commands, ">run").as_deref(),
            Some("run")
        );
        assert_eq!(
            effective_query(PaletteMode::Commands, ">").as_deref(),
            Some("")
        );
        assert_eq!(
            effective_query(PaletteMode::Entries, "run").as_deref(),
            Some("run")
        );
    }
}