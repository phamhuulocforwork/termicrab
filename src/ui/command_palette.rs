//! Generic command palette: filterable list of registered actions.

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::Focusable;
use gpui_kit::gpui::prelude::*;
use gpui_kit::gpui::{
    Context, Entity, EventEmitter, FocusHandle, KeyDownEvent, Render, Window, div, px,
};

/// One row in the palette list.
#[derive(Clone, Debug)]
pub struct CommandPaletteEntry {
    pub id: String,
    pub label: String,
    pub enabled: bool,
}

/// Registered command-palette actions. Settings can disable entries by id.
pub const PALETTE_ACTION_REGISTRY: &[(&str, &str)] = &[("run-macro", "Run macro")];

/// Registered workspace action (handler wired in `WorkspaceView`).
#[derive(Clone, Debug)]
pub struct PaletteAction {
    pub id: &'static str,
    pub label: &'static str,
    pub enabled: bool,
}

impl PaletteAction {
    pub fn to_entry(self) -> CommandPaletteEntry {
        CommandPaletteEntry {
            id: self.id.to_string(),
            label: self.label.to_string(),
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
    /// Index into the filtered, selectable list.
    selected: usize,
    focus: FocusHandle,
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
        title: impl Into<String>,
        entries: Vec<CommandPaletteEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let title: String = title.into();
        let placeholder = format!("Filter {}…", title.to_lowercase());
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
        self.query_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.set_placeholder(format!("Filter {}…", title.to_lowercase()), window, cx);
        });
        cx.notify();
    }

    fn filtered_indices(&self, cx: &Context<Self>) -> Vec<usize> {
        let query = self.query_input.read(cx).value();
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| fuzzy_match(&query, &entry.label))
            .map(|(index, _)| index)
            .collect()
    }

    fn selectable_indices(&self, cx: &Context<Self>) -> Vec<usize> {
        self.filtered_indices(cx)
            .into_iter()
            .filter(|&index| self.entries[index].enabled)
            .collect()
    }

    fn clamp_selected(&mut self, cx: &Context<Self>) {
        let selectable = self.selectable_indices(cx);
        if selectable.is_empty() {
            self.selected = 0;
        } else if self.selected >= selectable.len() {
            self.selected = selectable.len() - 1;
        }
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let selectable = self.selectable_indices(cx);
        if selectable.is_empty() {
            return;
        }
        let len = selectable.len() as isize;
        self.selected = (self.selected as isize + delta).rem_euclid(len) as usize;
        cx.notify();
    }

    fn activate_selected(&mut self, cx: &mut Context<Self>) {
        let selectable = self.selectable_indices(cx);
        let Some(&entry_index) = selectable.get(self.selected) else {
            return;
        };
        let id = self.entries[entry_index].id.clone();
        cx.emit(CommandPaletteEvent::Selected { id });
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
        let selectable = self.selectable_indices(cx);
        let highlighted_entry = selectable.get(self.selected).copied();

        let muted = cx.theme().muted_foreground;
        let foreground = cx.theme().foreground;
        let accent = cx.theme().accent;

        let rows = filtered.into_iter().map(|index| {
            let entry = &self.entries[index];
            let active = highlighted_entry == Some(index);
            let text_color = if entry.enabled {
                if active {
                    accent
                } else {
                    foreground
                }
            } else {
                muted
            };
            div()
                .id(("palette-row", index))
                .px(px(10.))
                .py(px(6.))
                .rounded(cx.theme().radius_lg)
                .cursor_pointer()
                .when(entry.enabled, |row| {
                    row.on_click(cx.listener(move |this, _, _, cx| {
                        this.activate_index(index, cx);
                    }))
                })
                .when(active, |row| row.bg(muted.opacity(0.18)))
                .text_sm()
                .text_color(text_color)
                .child(entry.label.clone())
                .into_any_element()
        });

        v_flex()
            .id("command-palette")
            .debug_selector(|| "#command-palette".to_string())
            .w_full()
            .gap(px(6.))
            .p(px(8.))
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .rounded(cx.theme().radius_lg)
            .shadow_lg()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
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
            .child(Input::new(&self.query_input))
            .child(
                v_flex()
                    .gap(px(2.))
                    .max_h(px(280.))
                    .overflow_y_scrollbar()
                    .children(rows)
                    .when(query.is_empty() && self.entries.is_empty(), |list| {
                        list.child(
                            div()
                                .text_sm()
                                .text_color(muted)
                                .child("No commands available"),
                        )
                    }),
            )
            .child(
                h_flex()
                    .justify_end()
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
}