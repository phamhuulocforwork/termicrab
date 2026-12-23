//! Generic command palette: filterable list of registered actions.

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, Icon, h_flex, v_flex};
use gpui_kit::Focusable;
use gpui_kit::gpui::prelude::*;
use gpui_kit::gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, KeyDownEvent, Render, Window, div, px,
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
/// `Launcher` is the app-wide default: recent files, filtered as you type;
/// a query starting with `>` switches to the command list. `Entries` is a
/// plain filterable list (macro or host pick after selecting a command).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PaletteMode {
    Launcher,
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
    /// Command rows, shown once the launcher query starts with `>`.
    commands: Vec<CommandPaletteEntry>,
    query_input: Entity<InputState>,
    /// Index into the filtered list (disabled rows included, so arrows always move).
    selected: usize,
    focus: FocusHandle,
    mode: PaletteMode,
}

/// How many history rows the launcher shows before the user types.
const HISTORY_PREVIEW_LIMIT: usize = 3;

/// The list the current query filters, the query used for matching, and
/// whether the result should be capped to [`HISTORY_PREVIEW_LIMIT`].
fn active_list<'a>(
    mode: PaletteMode,
    query: &'a str,
    entries: &'a [CommandPaletteEntry],
    commands: &'a [CommandPaletteEntry],
) -> (&'a [CommandPaletteEntry], &'a str, bool) {
    match mode {
        PaletteMode::Launcher => match query.strip_prefix('>') {
            Some(rest) => (commands, rest.trim(), false),
            None => (entries, query, query.trim().is_empty()),
        },
        PaletteMode::Entries => (entries, query, false),
    }
}

fn visible_indices(
    mode: PaletteMode,
    query: &str,
    entries: &[CommandPaletteEntry],
    commands: &[CommandPaletteEntry],
) -> Vec<usize> {
    let (list, query, cap) = active_list(mode, query, entries, commands);
    let mut indices: Vec<usize> = list
        .iter()
        .enumerate()
        .filter(|(_, entry)| fuzzy_match(query, &entry.label))
        .map(|(index, _)| index)
        .collect();
    if cap {
        indices.truncate(HISTORY_PREVIEW_LIMIT);
    }
    indices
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
        history: Vec<CommandPaletteEntry>,
        commands: Vec<CommandPaletteEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = "Search files or type > for commands…".to_string();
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
            entries: history,
            commands,
            query_input,
            selected: 0,
            focus,
            mode: PaletteMode::Launcher,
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

    fn filtered_indices(&self, cx: &App) -> Vec<usize> {
        let query = self.query_input.read(cx).value();
        visible_indices(self.mode, &query, &self.entries, &self.commands)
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
        let query = self.query_input.read(cx).value();
        let (list, _, _) = active_list(self.mode, &query, &self.entries, &self.commands);
        if !list.get(entry_index).is_some_and(|e| e.enabled) {
            return;
        }
        let id = list[entry_index].id.clone();
        cx.emit(CommandPaletteEvent::Selected { id });
    }

    /// Labels currently shown, for tests.
    #[cfg(test)]
    pub(crate) fn visible_labels(&self, cx: &App) -> Vec<String> {
        let query = self.query_input.read(cx).value();
        let (list, _, _) = active_list(self.mode, &query, &self.entries, &self.commands);
        self.filtered_indices(cx)
            .into_iter()
            .map(|index| list[index].label.clone())
            .collect()
    }
}

impl Render for CommandPalette {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.clamp_selected(cx);
        let query = self.query_input.read(cx).value();
        let (list, _, _) = active_list(self.mode, &query, &self.entries, &self.commands);
        let filtered = self.filtered_indices(cx);
        let highlighted_entry = filtered.get(self.selected).copied();

        let muted = cx.theme().muted_foreground;
        let foreground = cx.theme().foreground;
        let active_background = cx.theme().secondary;

        let empty_hint: Option<&'static str> = if filtered.is_empty() {
            match self.mode {
                PaletteMode::Launcher if query.trim_start().starts_with('>') => {
                    Some("No matching commands")
                }
                PaletteMode::Launcher if self.entries.is_empty() => Some("No recent files"),
                PaletteMode::Launcher => Some("No matching files"),
                PaletteMode::Entries if self.entries.is_empty() => Some("Nothing available"),
                PaletteMode::Entries => Some("No matching entries"),
            }
        } else {
            None
        };

        let rows = filtered.into_iter().map(|index| {
            let entry = &list[index];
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
                            .child("↑↓ navigate · Enter open · Esc close"),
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
    fn launcher_routes_gt_query_to_commands() {
        let entries = vec![entry("main.rs")];
        let commands = vec![entry("Open terminal")];
        assert_eq!(
            active_list(PaletteMode::Launcher, "main", &entries, &commands).0[0].label,
            "main.rs"
        );
        assert_eq!(
            active_list(PaletteMode::Launcher, ">term", &entries, &commands).0[0].label,
            "Open terminal"
        );
        assert_eq!(
            active_list(PaletteMode::Entries, ">term", &entries, &commands).0[0].label,
            "main.rs"
        );
    }

    fn entry(label: &str) -> CommandPaletteEntry {
        CommandPaletteEntry {
            id: label.to_string(),
            label: label.to_string(),
            icon: None,
            detail: None,
            enabled: true,
        }
    }

    #[test]
    fn launcher_caps_history_and_filters_all() {
        let entries: Vec<_> = ["a.rs", "b.rs", "c.rs", "d.rs"]
            .iter()
            .map(|s| entry(s))
            .collect();
        let commands = vec![entry("Open terminal")];
        assert_eq!(
            visible_indices(PaletteMode::Launcher, "", &entries, &commands),
            vec![0, 1, 2]
        );
        assert_eq!(
            visible_indices(PaletteMode::Launcher, "rs", &entries, &commands),
            vec![0, 1, 2, 3]
        );
    }

    #[test]
    fn gt_prefix_routes_to_commands() {
        let entries = vec![entry("main.rs")];
        let commands = vec![entry("Open terminal"), entry("Open SFTP")];
        assert_eq!(
            visible_indices(PaletteMode::Launcher, ">term", &entries, &commands),
            vec![0]
        );
        assert!(visible_indices(PaletteMode::Launcher, ">zzz", &entries, &commands).is_empty());
    }

    #[test]
    fn entries_mode_never_caps() {
        let entries: Vec<_> = ["a", "b", "c", "d"].iter().map(|s| entry(s)).collect();
        assert_eq!(
            visible_indices(PaletteMode::Entries, "", &entries, &[]),
            vec![0, 1, 2, 3]
        );
    }
}