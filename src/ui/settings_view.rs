//! Application settings panel (fonts, palette, updates, per-host defaults).

use gpui_kit::assets::IconName as AssetIconName;
use gpui_kit::base::{Scrollbar, ScrollbarMode};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState, NumberInput};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::searchable_list::SearchableVec;
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::separator::Separator;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, IconName, IndexPath, Selectable, h_flex, v_flex,
};
use gpui_kit::gpui::prelude::*;
use gpui_kit::gpui::{
    Anchor, AnyElement, App, Context, Entity, EventEmitter, FocusHandle, FontWeight, Hsla,
    KeyDownEvent, Keystroke, Render, ScrollHandle, StatefulInteractiveElement, Window, div, px,
    relative,
};
use uuid::Uuid;

use crate::host::{Host, Macro, MacroScope, MacroStep};
use crate::secret::SecretString;
use crate::settings::{
    DEFAULT_COMMAND_PALETTE_SHORTCUT, DEFAULT_TERMINAL_FONT_FAMILY, DEFAULT_TERMINAL_FONT_SIZE,
    DEFAULT_UI_FONT_SIZE, FontWeightSetting, LineHeightSetting, Settings, ThemeId,
};
use crate::theme;
use crate::vault::Vault;

use super::update_status::{self, UpdateUiState};

use super::command_palette::PALETTE_ACTION_REGISTRY;

pub enum SettingsViewEvent {
    Close,
    /// Pop the popup out into a full workspace tab.
    OpenAsTab,
    SettingsSaved,
    HostsChanged,
    HostSaved(Box<Host>),
    MacrosSaved(Vec<Macro>),
}

impl EventEmitter<SettingsViewEvent> for SettingsView {}

/// State of the debounced auto-save shared by every Settings section.
#[derive(Clone, Debug, PartialEq, Eq)]
enum AutoSaveState {
    Idle,
    Saving,
    Saved,
    Failed(String),
}

struct MacroStepDraft {
    kind: MacroStepKind,
    command: Entity<InputState>,
    prompt: Entity<InputState>,
    secret: Entity<InputState>,
    /// Password already on disk; used when the masked field is left blank.
    kept_secret: Option<SecretString>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MacroStepKind {
    TypeCommand,
    WaitPassword,
}

struct MacroDraft {
    id: Uuid,
    name: Entity<InputState>,
    description: Entity<InputState>,
    steps: Vec<MacroStepDraft>,
    scope_global: bool,
    hosts: Vec<Uuid>,
}

#[derive(Clone)]
struct MacroStepDrag {
    macro_index: usize,
    from: usize,
}

struct MacroStepDragGhost;

impl Render for MacroStepDragGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// Lets a plain element act as a [`Popover`] trigger.
struct PopoverTrigger(AnyElement);

impl Selectable for PopoverTrigger {
    fn selected(self, _: bool) -> Self {
        self
    }

    fn is_selected(&self) -> bool {
        false
    }
}

impl IntoElement for PopoverTrigger {
    type Element = AnyElement;

    fn into_element(self) -> Self::Element {
        self.0
    }
}

const UI_FONT_DEFAULT_LABEL: &str = "System default";

pub struct SettingsView {
    vault: Vault,
    focus: FocusHandle,
    scroll_handle: ScrollHandle,
    theme_select: Entity<SelectState<SearchableVec<String>>>,
    ui_font_select: Entity<SelectState<SearchableVec<String>>>,
    terminal_font_select: Entity<SelectState<SearchableVec<String>>>,
    editor_font_select: Entity<SelectState<SearchableVec<String>>>,
    editor_line_height_select: Entity<SelectState<SearchableVec<String>>>,
    host_select: Entity<SelectState<SearchableVec<String>>>,
    ui_font_size: Entity<InputState>,
    ui_font_weight: Entity<InputState>,
    terminal_font_size: Entity<InputState>,
    terminal_font_weight: Entity<InputState>,
    editor_font_size: Entity<InputState>,
    editor_font_weight: Entity<InputState>,
    palette_shortcut: String,
    recording_shortcut: bool,
    shortcut_focus: FocusHandle,
    palette_enabled: std::collections::HashMap<String, bool>,
    selected_host_id: Option<Uuid>,
    host_terminal_cwd: Entity<InputState>,
    host_sftp_cwd: Entity<InputState>,
    host_terminal_enabled: bool,
    host_sftp_enabled: bool,
    host_read_only: bool,
    macro_drafts: Vec<MacroDraft>,
    expanded_macro: Option<usize>,
    autosave_state: AutoSaveState,
    autosave_generation: u64,
    autosave_dirty: bool,
    autosave_ready: bool,
    suppress_autosave: bool,
    /// Macro state when its editor was opened (for Cancel).
    macro_edit_baseline: Option<(Uuid, Option<Macro>)>,
    error: Option<String>,
    selected_theme: ThemeId,
    /// Popup mode: the macro editor stacks in one column.
    compact: bool,
    /// Which macro-step gap has its inline insert popover open, as
    /// `macro_index * 1000 + boundary`. Keeps the inline button visible while
    /// its popover is open.
    open_insert_gap: Option<usize>,
}

impl SettingsView {
    pub fn focus_panel(&self, window: &mut Window, cx: &mut App) {
        self.focus.focus(window, cx);
    }

    /// Focus handle for tab content routing.
    pub fn pane_focus(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// Popup mode: stack the macro editor in one column instead of splitting
    /// it by the window viewport.
    pub fn set_compact(&mut self, compact: bool) {
        self.compact = compact;
    }

    /// Flush pending edits before the settings panel is dismissed elsewhere.
    /// Returns false when a disk write failed and the panel should stay open.
    pub fn prepare_dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        self.flush_save(cx);
        !matches!(self.autosave_state, AutoSaveState::Failed(_))
    }

    pub fn new(vault: Vault, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = Settings::load();
        let palette_enabled = PALETTE_ACTION_REGISTRY
            .iter()
            .map(|(id, _)| ((*id).to_string(), settings.palette_action_enabled(id)))
            .collect();

        let theme_labels: Vec<String> = ThemeId::ALL
            .iter()
            .map(|id| id.label().to_string())
            .collect();
        let theme_index = ThemeId::ALL
            .iter()
            .position(|id| *id == settings.theme)
            .map(IndexPath::new);

        let ui_font_labels = font_family_options(cx, settings.ui_font_family.trim(), true);
        let ui_font_display = ui_font_display_name(settings.ui_font_family.trim());
        let ui_font_index = ui_font_labels
            .iter()
            .position(|name| name == &ui_font_display)
            .map(IndexPath::new);

        let term_family = settings.terminal_font_family.trim();
        let term_display = if term_family.is_empty() {
            DEFAULT_TERMINAL_FONT_FAMILY.to_string()
        } else {
            term_family.to_string()
        };
        let terminal_font_labels = font_family_options(cx, term_display.as_str(), false);
        let terminal_font_index = terminal_font_labels
            .iter()
            .position(|name| name == &term_display)
            .map(IndexPath::new);

        let editor_family = settings.editor_font_family.trim();
        let editor_display = if editor_family.is_empty() {
            DEFAULT_TERMINAL_FONT_FAMILY.to_string()
        } else {
            editor_family.to_string()
        };
        let editor_font_labels = font_family_options(cx, editor_display.as_str(), false);
        let editor_font_index = editor_font_labels
            .iter()
            .position(|name| name == &editor_display)
            .map(IndexPath::new);

        let theme_select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(theme_labels), theme_index, window, cx)
                .searchable(true)
        });
        let ui_font_select = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(ui_font_labels),
                ui_font_index,
                window,
                cx,
            )
            .searchable(true)
        });
        let terminal_font_select = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(terminal_font_labels),
                terminal_font_index,
                window,
                cx,
            )
            .searchable(true)
        });
        let editor_font_select = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(editor_font_labels),
                editor_font_index,
                window,
                cx,
            )
            .searchable(true)
        });
        let line_height_labels: Vec<String> = LineHeightSetting::ALL
            .iter()
            .map(|option| option.label().to_string())
            .collect();
        let line_height_index = line_height_labels
            .iter()
            .position(|label| label == settings.editor_line_height.label())
            .map(IndexPath::new);
        let editor_line_height_select = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(line_height_labels),
                line_height_index,
                window,
                cx,
            )
        });
        let host_labels: Vec<String> = vault.hosts().iter().map(|host| host.name.clone()).collect();
        let host_select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(host_labels), None, window, cx).searchable(true)
        });

        cx.subscribe(&theme_select, |this, _, event, cx| {
            if let SelectEvent::Confirm(Some(label)) = event {
                if let Some(id) = ThemeId::ALL.iter().find(|id| id.label() == label.as_str()) {
                    this.select_theme(*id, cx);
                }
            }
        })
        .detach();

        cx.subscribe_in(&host_select, window, |this, _, event, window, cx| {
            if let SelectEvent::Confirm(Some(label)) = event {
                if let Some(host) = this
                    .vault
                    .hosts()
                    .iter()
                    .find(|host| host.name.as_str() == label.as_str())
                    .cloned()
                {
                    if this.selected_host_id != Some(host.id) {
                        this.select_host(host.id, window, cx);
                    }
                }
            }
        })
        .detach();

        let focus = cx.focus_handle();
        let scroll_handle = ScrollHandle::default();

        let mut this = Self {
            vault,
            compact: false,
            open_insert_gap: None,
            focus,
            scroll_handle,
            theme_select,
            ui_font_select,
            terminal_font_select,
            editor_font_select,
            editor_line_height_select,
            ui_font_size: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("14")
                    .default_value(font_size_text(settings.ui_font_size_px()))
                    .step(1.)
                    .min(1.)
                    .max(96.)
            }),
            ui_font_weight: cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(font_weight_value(settings.ui_font_weight).to_string())
                    .step(100.)
                    .min(400.)
                    .max(700.)
            }),
            terminal_font_size: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(DEFAULT_TERMINAL_FONT_SIZE.to_string())
                    .default_value(font_size_text(settings.terminal_font_size_px()))
                    .step(1.)
                    .min(1.)
                    .max(96.)
            }),
            terminal_font_weight: cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(font_weight_value(settings.terminal_font_weight).to_string())
                    .step(100.)
                    .min(400.)
                    .max(700.)
            }),
            editor_font_size: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(DEFAULT_TERMINAL_FONT_SIZE.to_string())
                    .default_value(font_size_text(settings.editor_font_size_px()))
                    .step(1.)
                    .min(1.)
                    .max(96.)
            }),
            editor_font_weight: cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(font_weight_value(settings.editor_font_weight).to_string())
                    .step(100.)
                    .min(400.)
                    .max(700.)
            }),
            palette_shortcut: settings.normalized_palette_shortcut(),
            recording_shortcut: false,
            shortcut_focus: cx.focus_handle(),
            palette_enabled,
            host_select,
            selected_host_id: None,
            host_terminal_cwd: cx.new(|cx| {
                InputState::new(window, cx).placeholder("Leave empty for home directory")
            }),
            host_sftp_cwd: cx.new(|cx| InputState::new(window, cx).placeholder("e.g. /home")),
            host_terminal_enabled: false,
            host_sftp_enabled: true,
            host_read_only: true,
            macro_drafts: Vec::new(),
            expanded_macro: None,
            autosave_state: AutoSaveState::Idle,
            autosave_generation: 0,
            autosave_dirty: false,
            autosave_ready: false,
            suppress_autosave: false,
            macro_edit_baseline: None,
            error: None,
            selected_theme: settings.theme,
        };
        for input in [
            this.ui_font_size.clone(),
            this.ui_font_weight.clone(),
            this.terminal_font_size.clone(),
            this.terminal_font_weight.clone(),
            this.editor_font_size.clone(),
            this.editor_font_weight.clone(),
            this.host_terminal_cwd.clone(),
            this.host_sftp_cwd.clone(),
        ] {
            this.watch_input(input, cx);
        }
        cx.subscribe(&this.ui_font_select, |this, _, event, cx| {
            if matches!(event, SelectEvent::Confirm(_)) {
                this.schedule_save(cx);
            }
        })
        .detach();
        cx.subscribe(&this.terminal_font_select, |this, _, event, cx| {
            if matches!(event, SelectEvent::Confirm(_)) {
                this.schedule_save(cx);
            }
        })
        .detach();
        cx.subscribe(&this.editor_font_select, |this, _, event, cx| {
            if matches!(event, SelectEvent::Confirm(_)) {
                this.schedule_save(cx);
            }
        })
        .detach();
        cx.subscribe(&this.editor_line_height_select, |this, _, event, cx| {
            if matches!(event, SelectEvent::Confirm(_)) {
                this.schedule_save(cx);
            }
        })
        .detach();
        let macro_defs: Vec<Macro> = this.vault.macros().to_vec();
        for macro_def in &macro_defs {
            let draft = this.build_macro_draft(macro_def, window, cx);
            this.macro_drafts.push(draft);
        }
        if let Some(host) = this.vault.hosts().first() {
            this.select_host(host.id, window, cx);
        }
        this.autosave_ready = true;
        this.focus_panel(window, cx);
        update_status::recheck_if_failed(cx);
        let update_entity = update_status::entity(cx);
        cx.subscribe(&update_entity, |_this, _, _event, cx| {
            cx.notify();
        })
        .detach();
        this
    }

    fn select_host(&mut self, host_id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_host_id != Some(host_id) {
            self.flush_save(cx);
        }
        self.selected_host_id = Some(host_id);
        if let Some(index) = self
            .vault
            .hosts()
            .iter()
            .position(|host| host.id == host_id)
        {
            self.host_select.update(cx, |select, cx| {
                select.set_selected_index(Some(IndexPath::new(index)), window, cx);
            });
        }
        self.suppress_autosave = true;
        if let Some(host) = self.vault.hosts().iter().find(|h| h.id == host_id) {
            self.host_terminal_cwd.update(cx, |input, cx| {
                input.set_value(host.terminal_cwd.clone().unwrap_or_default(), window, cx);
            });
            self.host_sftp_cwd.update(cx, |input, cx| {
                input.set_value(host.sftp_cwd.clone().unwrap_or_default(), window, cx);
            });
            self.host_terminal_enabled = host.terminal_enabled;
            self.host_sftp_enabled = host.sftp_enabled;
            self.host_read_only = host.read_only;
        }
        self.suppress_autosave = false;
        self.focus_panel(window, cx);
        cx.notify();
    }

    fn build_macro_draft(
        &mut self,
        macro_def: &Macro,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> MacroDraft {
        let (scope_global, hosts) = match &macro_def.scope {
            MacroScope::Global => (true, Vec::new()),
            MacroScope::Hosts(hosts) => (false, hosts.clone()),
        };
        MacroDraft {
            id: macro_def.id,
            name: Self::tracked_input(window, cx, |window, cx| {
                InputState::new(window, cx).default_value(macro_def.name.clone())
            }),
            description: Self::tracked_input(window, cx, |window, cx| {
                InputState::new(window, cx)
                    .placeholder("Short description (optional)")
                    .default_value(macro_def.description.clone())
            }),
            steps: macro_def
                .steps
                .iter()
                .map(|step| self.build_step_draft(step, window, cx))
                .collect(),
            scope_global,
            hosts,
        }
    }

    fn build_step_draft(
        &mut self,
        step: &MacroStep,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> MacroStepDraft {
        match step {
            MacroStep::TypeCommand { command } => MacroStepDraft {
                kind: MacroStepKind::TypeCommand,
                command: Self::tracked_input(window, cx, |window, cx| {
                    InputState::new(window, cx).default_value(command.clone())
                }),
                prompt: Self::tracked_input(window, cx, InputState::new),
                secret: Self::tracked_input(window, cx, |window, cx| {
                    InputState::new(window, cx).masked(true)
                }),
                kept_secret: None,
            },
            MacroStep::WaitPassword { prompt, secret } => MacroStepDraft {
                kind: MacroStepKind::WaitPassword,
                command: Self::tracked_input(window, cx, InputState::new),
                prompt: Self::tracked_input(window, cx, |window, cx| {
                    InputState::new(window, cx).default_value(prompt.clone())
                }),
                secret: Self::tracked_input(window, cx, |window, cx| {
                    InputState::new(window, cx)
                        .placeholder("Password (leave blank to keep)")
                        .masked(true)
                }),
                kept_secret: Some(secret.clone()),
            },
        }
    }

    fn add_macro(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = Uuid::new_v4();
        self.macro_drafts.push(MacroDraft {
            id,
            name: Self::tracked_input(window, cx, |window, cx| {
                InputState::new(window, cx).placeholder("Macro name")
            }),
            description: Self::tracked_input(window, cx, |window, cx| {
                InputState::new(window, cx).placeholder("Short description (optional)")
            }),
            steps: Vec::new(),
            scope_global: true,
            hosts: Vec::new(),
        });
        let index = self.macro_drafts.len().saturating_sub(1);
        self.expanded_macro = Some(index);
        self.macro_edit_baseline = Some((id, None));
        self.schedule_save(cx);
        cx.notify();
    }

    fn capture_macro_baseline(&mut self, index: usize) {
        let Some(draft) = self.macro_drafts.get(index) else {
            return;
        };
        let id = draft.id;
        let baseline = self.vault.macros().iter().find(|m| m.id == id).cloned();
        self.macro_edit_baseline = Some((id, baseline));
    }

    fn toggle_macro(&mut self, index: usize, cx: &mut Context<Self>) {
        self.flush_save(cx);
        let opening = self.expanded_macro != Some(index);
        self.expanded_macro = if self.expanded_macro == Some(index) {
            self.macro_edit_baseline = None;
            None
        } else {
            Some(index)
        };
        if opening {
            if let Some(index) = self.expanded_macro {
                self.capture_macro_baseline(index);
            }
        }
        cx.notify();
    }

    fn move_step(&mut self, macro_index: usize, from: usize, to: usize, cx: &mut Context<Self>) {
        if from == to {
            return;
        }
        let Some(draft) = self.macro_drafts.get_mut(macro_index) else {
            return;
        };
        if from >= draft.steps.len() || to >= draft.steps.len() {
            return;
        }
        let step = draft.steps.remove(from);
        draft.steps.insert(to, step);
        self.schedule_save(cx);
        cx.notify();
    }

    /// Gap between macro steps: hovering reveals an inline insert button that
    /// opens a command/password step picker, and the gap is also the drop zone
    /// for reordering. `boundary` is the insertion index (0 = before the first
    /// step, `steps.len()` = after the last one).
    fn macro_step_gap(
        macro_index: usize,
        boundary: usize,
        open: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let primary = cx.theme().primary;
        let settings = cx.entity().downgrade();
        let key = macro_index * 1000 + boundary;
        let muted = cx.theme().muted_foreground;
        let line = |color: Hsla| {
            div()
                .flex_1()
                .border_t_2()
                .border_dashed()
                .border_color(color)
        };
        div()
            .id(("macro-step-gap", key))
            .relative()
            .h(px(24.))
            .w_full()
            .child(
                h_flex()
                    .absolute()
                    .inset_0()
                    .items_center()
                    .opacity(if open { 1. } else { 0. })
                    .hover(|style| style.opacity(1.))
                    .child(line(muted))
                    .child(
                        Popover::new(("macro-step-insert", key))
                            .anchor(Anchor::TopCenter)
                            .p(px(4.))
                            .on_open_change({
                                let settings = settings.clone();
                                move |is_open, _, cx| {
                                    settings
                                        .update(cx, |this, cx| {
                                            if *is_open {
                                                this.open_insert_gap = Some(key);
                                            } else if this.open_insert_gap == Some(key) {
                                                this.open_insert_gap = None;
                                            }
                                            cx.notify();
                                        })
                                        .ok();
                                }
                            })
                            .trigger(PopoverTrigger(
                                div()
                                    .flex_shrink_0()
                                    .size(px(14.))
                                    .rounded_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .child(
                                        Icon::new(AssetIconName::CirclePlus)
                                            .size(px(14.))
                                            .text_color(muted),
                                    )
                                    .into_any_element(),
                            ))
                            .content(move |_state, _window, cx| {
                                let command = settings.clone();
                                let password = settings.clone();
                                let popover = cx.entity();
                                let popover_command = popover.clone();
                                let popover_password = popover;
                                v_flex()
                                    .min_w(px(180.))
                                    .child(
                                        Button::new(("insert-command", key))
                                            .label("Command step")
                                            .icon(IconName::SquareTerminal)
                                            .ghost()
                                            .compact()
                                            .w_full()
                                            .cursor_pointer()
                                            .on_click(move |_, window, cx| {
                                                command
                                                    .update(cx, |this, cx| {
                                                        this.insert_step(
                                                            macro_index,
                                                            boundary,
                                                            MacroStepKind::TypeCommand,
                                                            window,
                                                            cx,
                                                        );
                                                    })
                                                    .ok();
                                                popover_command.update(cx, |state, cx| {
                                                    state.dismiss(window, cx);
                                                });
                                            }),
                                    )
                                    .child(
                                        Button::new(("insert-password", key))
                                            .label("Password step")
                                            .icon(IconName::Plus)
                                            .ghost()
                                            .compact()
                                            .w_full()
                                            .cursor_pointer()
                                            .on_click(move |_, window, cx| {
                                                password
                                                    .update(cx, |this, cx| {
                                                        this.insert_step(
                                                            macro_index,
                                                            boundary,
                                                            MacroStepKind::WaitPassword,
                                                            window,
                                                            cx,
                                                        );
                                                    })
                                                    .ok();
                                                popover_password.update(cx, |state, cx| {
                                                    state.dismiss(window, cx);
                                                });
                                            }),
                                    )
                                    .into_any_element()
                            }),
                    )
                    .child(line(muted)),
            )
            .child(
                h_flex()
                    .absolute()
                    .inset_0()
                    .items_center()
                    .opacity(0.)
                    .drag_over::<MacroStepDrag>(move |style, drag, _, _| {
                        if drag.macro_index == macro_index {
                            style.opacity(1.0)
                        } else {
                            style
                        }
                    })
                    .child(line(primary))
                    .child(
                        Icon::default()
                            .data(include_bytes!(
                                "../../assets/icons/arrows-from-axis-dashed-horizontal.svg"
                            ))
                            .size(px(14.))
                            .text_color(primary),
                    )
                    .child(line(primary)),
            )
            .on_drop(cx.listener(move |this, drag: &MacroStepDrag, _, cx| {
                if drag.macro_index == macro_index {
                    let target = if drag.from < boundary {
                        boundary - 1
                    } else {
                        boundary
                    };
                    this.move_step(macro_index, drag.from, target, cx);
                }
            }))
            .into_any_element()
    }

    fn add_step(
        &mut self,
        macro_index: usize,
        kind: MacroStepKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at = self
            .macro_drafts
            .get(macro_index)
            .map_or(0, |draft| draft.steps.len());
        self.insert_step(macro_index, at, kind, window, cx);
    }

    /// Insert a new step at `at` (0 = before the first step, `steps.len()` =
    /// after the last one).
    fn insert_step(
        &mut self,
        macro_index: usize,
        at: usize,
        kind: MacroStepKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(draft) = self.macro_drafts.get_mut(macro_index) else {
            return;
        };
        let at = at.min(draft.steps.len());
        draft.steps.insert(
            at,
            MacroStepDraft {
                kind,
                command: Self::tracked_input(window, cx, |window, cx| {
                    InputState::new(window, cx).placeholder("Command")
                }),
                prompt: Self::tracked_input(window, cx, |window, cx| {
                    InputState::new(window, cx).placeholder("Prompt text")
                }),
                secret: Self::tracked_input(window, cx, |window, cx| {
                    InputState::new(window, cx)
                        .placeholder("Secret")
                        .masked(true)
                }),
                kept_secret: None,
            },
        );
        self.schedule_save(cx);
        cx.notify();
    }

    fn remove_macro(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.macro_drafts.len() {
            return;
        }
        let id = self.macro_drafts[index].id;
        self.macro_drafts.remove(index);
        self.expanded_macro = None;
        if self.vault.macros().iter().any(|m| m.id == id) {
            let mut macros = self.vault.macros().to_vec();
            macros.retain(|m| m.id != id);
            match self.vault.set_macros(macros.clone()) {
                Ok(()) => {
                    self.error = None;
                    cx.emit(SettingsViewEvent::MacrosSaved(macros));
                }
                Err(error) => self.error = Some(format!("Could not delete macro: {error}")),
            }
        }
        cx.notify();
    }

    fn confirm_remove_macro(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.macro_drafts.get(index) else {
            return;
        };
        let name = draft.name.read(cx).value().trim().to_string();
        let macro_id = draft.id;
        let saved = self.vault.macros().iter().any(|m| m.id == macro_id);
        if !saved {
            self.remove_macro(index, cx);
            return;
        }
        let settings = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let settings = settings.clone();
            alert
                .title("Delete macro?")
                .description(format!("Delete \"{name}\"? This cannot be undone."))
                .ok_text("Delete")
                .cancel_text("Cancel")
                .on_ok(move |_, _, cx| {
                    settings
                        .update(cx, |this, cx| {
                            if let Some(index) = this
                                .macro_drafts
                                .iter()
                                .position(|draft| draft.id == macro_id)
                            {
                                this.remove_macro(index, cx);
                            }
                        })
                        .ok();
                    true
                })
        });
    }

    fn duplicate_macro(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(source) = self.macro_drafts.get(index) else {
            return;
        };
        let name = format!("{} copy", source.name.read(cx).value().trim());
        let description = source.description.read(cx).value().to_string();
        let scope_global = source.scope_global;
        let hosts = source.hosts.clone();
        let steps: Vec<MacroStepDraft> = source
            .steps
            .iter()
            .map(|step| MacroStepDraft {
                kind: step.kind,
                command: Self::tracked_input(window, cx, |window, cx| {
                    InputState::new(window, cx).default_value(step.command.read(cx).value())
                }),
                prompt: Self::tracked_input(window, cx, |window, cx| {
                    InputState::new(window, cx).default_value(step.prompt.read(cx).value())
                }),
                secret: Self::tracked_input(window, cx, |window, cx| {
                    InputState::new(window, cx)
                        .placeholder("Password (leave blank to keep)")
                        .masked(true)
                }),
                kept_secret: step.kept_secret.clone(),
            })
            .collect();
        let id = Uuid::new_v4();
        self.macro_drafts.push(MacroDraft {
            id,
            name: Self::tracked_input(window, cx, |window, cx| {
                InputState::new(window, cx).default_value(name)
            }),
            description: Self::tracked_input(window, cx, |window, cx| {
                InputState::new(window, cx).default_value(description)
            }),
            steps,
            scope_global,
            hosts,
        });
        let index = self.macro_drafts.len().saturating_sub(1);
        self.expanded_macro = Some(index);
        self.macro_edit_baseline = Some((id, None));
        self.schedule_save(cx);
        cx.notify();
    }

    fn remove_step(&mut self, macro_index: usize, step_index: usize, cx: &mut Context<Self>) {
        if let Some(draft) = self.macro_drafts.get_mut(macro_index) {
            if step_index < draft.steps.len() {
                draft.steps.remove(step_index);
                self.schedule_save(cx);
                cx.notify();
            }
        }
    }

    fn macro_from_draft(&self, cx: &Context<Self>, index: usize) -> Result<Macro, String> {
        let draft = self
            .macro_drafts
            .get(index)
            .ok_or_else(|| "Macro not found".to_string())?;
        let name = draft.name.read(cx).value().trim().to_string();
        if name.is_empty() {
            return Err("Macro name is required".into());
        }
        let mut steps = Vec::new();
        for (si, step) in draft.steps.iter().enumerate() {
            match step.kind {
                MacroStepKind::TypeCommand => {
                    let command = step.command.read(cx).value().trim().to_string();
                    if command.is_empty() {
                        return Err(format!("Macro \"{name}\": step {} needs a command", si + 1));
                    }
                    steps.push(MacroStep::TypeCommand { command });
                }
                MacroStepKind::WaitPassword => {
                    let prompt = step.prompt.read(cx).value().trim().to_string();
                    if prompt.is_empty() {
                        return Err(format!("Macro \"{name}\": step {} needs a prompt", si + 1));
                    }
                    let entered = step.secret.read(cx).value();
                    let secret = wait_password_secret(entered.trim(), step.kept_secret.as_ref())
                        .map_err(|_| {
                            format!("Macro \"{name}\": step {} needs a password", si + 1)
                        })?;
                    steps.push(MacroStep::WaitPassword { prompt, secret });
                }
            }
        }
        let scope = if draft.scope_global {
            MacroScope::Global
        } else if draft.hosts.is_empty() {
            return Err(format!("Macro \"{name}\": select at least one host"));
        } else {
            MacroScope::Hosts(draft.hosts.clone())
        };
        Ok(Macro {
            id: draft.id,
            name,
            description: draft.description.read(cx).value().trim().to_string(),
            steps,
            scope,
        })
    }

    fn cancel_macro_edit(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.macro_drafts.get(index).map(|draft| draft.id) else {
            return;
        };
        let snapshot = self
            .macro_edit_baseline
            .take()
            .filter(|(baseline_id, _)| *baseline_id == id)
            .map(|(_, snapshot)| snapshot);
        self.autosave_generation = self.autosave_generation.wrapping_add(1);

        match snapshot {
            Some(None) => {
                self.macro_drafts.remove(index);
                self.remove_macro_from_vault(id, cx);
            }
            Some(Some(macro_def)) => {
                self.macro_drafts[index] = self.build_macro_draft(&macro_def, window, cx);
                self.restore_macro_in_vault(macro_def, cx);
            }
            None => {
                if let Some(macro_def) = self.vault.macros().iter().find(|m| m.id == id).cloned() {
                    self.macro_drafts[index] = self.build_macro_draft(&macro_def, window, cx);
                    self.restore_macro_in_vault(macro_def, cx);
                } else {
                    self.macro_drafts.remove(index);
                    self.remove_macro_from_vault(id, cx);
                }
            }
        }
        if !matches!(self.autosave_state, AutoSaveState::Failed(_)) {
            self.error = None;
        }
        self.macro_edit_baseline = None;
        self.expanded_macro = None;
        self.autosave_dirty = false;
        cx.notify();
    }

    fn restore_macro_in_vault(&mut self, macro_def: Macro, cx: &mut Context<Self>) {
        let mut macros = self.vault.macros().to_vec();
        match macros.iter_mut().find(|m| m.id == macro_def.id) {
            Some(existing) => *existing = macro_def.clone(),
            None => macros.push(macro_def.clone()),
        }
        match self.vault.set_macros(macros.clone()) {
            Ok(()) => {
                self.autosave_state = AutoSaveState::Saved;
                cx.emit(SettingsViewEvent::MacrosSaved(macros));
            }
            Err(error) => {
                self.autosave_state =
                    AutoSaveState::Failed(format!("Could not save macros: {error}"));
            }
        }
    }

    fn remove_macro_from_vault(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if !self.vault.macros().iter().any(|m| m.id == id) {
            return;
        }
        let mut macros = self.vault.macros().to_vec();
        macros.retain(|m| m.id != id);
        match self.vault.set_macros(macros.clone()) {
            Ok(()) => {
                self.autosave_state = AutoSaveState::Saved;
                cx.emit(SettingsViewEvent::MacrosSaved(macros));
            }
            Err(error) => {
                self.autosave_state =
                    AutoSaveState::Failed(format!("Could not save macros: {error}"));
            }
        }
    }

    fn select_theme(&mut self, id: ThemeId, cx: &mut Context<Self>) {
        self.selected_theme = id;
        theme::apply_theme(id, cx);
        self.schedule_save(cx);
        cx.notify();
    }

    fn build_app_settings(&self, cx: &Context<Self>) -> Result<Settings, String> {
        let ui_size = parse_font_size(&self.ui_font_size.read(cx).value(), DEFAULT_UI_FONT_SIZE)?;
        let terminal_size = parse_font_size(
            &self.terminal_font_size.read(cx).value(),
            DEFAULT_TERMINAL_FONT_SIZE,
        )?;
        let ui_weight = parse_font_weight_input(&self.ui_font_weight.read(cx).value())?;
        let terminal_weight = parse_font_weight_input(&self.terminal_font_weight.read(cx).value())?;
        let editor_size = parse_font_size(
            &self.editor_font_size.read(cx).value(),
            DEFAULT_TERMINAL_FONT_SIZE,
        )?;
        let editor_weight = parse_font_weight_input(&self.editor_font_weight.read(cx).value())?;
        let editor_line_height = self
            .editor_line_height_select
            .read(cx)
            .selected_value()
            .and_then(|label| {
                LineHeightSetting::ALL
                    .into_iter()
                    .find(|option| option.label() == label.as_str())
            })
            .unwrap_or_default();
        let editor_font = self
            .editor_font_select
            .read(cx)
            .selected_value()
            .map(|s| s.as_str())
            .map(terminal_font_storage_name)
            .unwrap_or_else(|| DEFAULT_TERMINAL_FONT_FAMILY.to_string());
        let ui_font = self
            .ui_font_select
            .read(cx)
            .selected_value()
            .map(|s| s.as_str())
            .map(ui_font_storage_name)
            .unwrap_or_default();
        let terminal_font = self
            .terminal_font_select
            .read(cx)
            .selected_value()
            .map(|s| s.as_str())
            .map(terminal_font_storage_name)
            .unwrap_or_else(|| DEFAULT_TERMINAL_FONT_FAMILY.to_string());
        let mut settings = Settings::load();
        settings.ui_font_size = ui_size;
        settings.ui_font_family = ui_font;
        settings.ui_font_weight = ui_weight;
        settings.terminal_font_size = terminal_size;
        settings.terminal_font_family = terminal_font;
        settings.terminal_font_weight = terminal_weight;
        settings.editor_font_size = editor_size;
        settings.editor_font_family = editor_font;
        settings.editor_font_weight = editor_weight;
        settings.editor_line_height = editor_line_height;
        settings.command_palette_shortcut = self.palette_shortcut.trim().to_string();
        settings.palette_actions_enabled = self.palette_enabled.clone();
        settings.theme = self.selected_theme;
        if self.selected_theme.is_dark() {
            settings.dark_theme = self.selected_theme;
        }
        Ok(settings)
    }

    fn build_host_defaults(&self, cx: &Context<Self>) -> Result<Option<Host>, String> {
        let Some(host_id) = self.selected_host_id else {
            return Ok(None);
        };
        let Some(mut host) = self.vault.hosts().iter().find(|h| h.id == host_id).cloned() else {
            return Err("Host not found".into());
        };
        let terminal = self.host_terminal_cwd.read(cx).value().trim().to_string();
        let sftp = self.host_sftp_cwd.read(cx).value().trim().to_string();
        host.terminal_cwd = if terminal.is_empty() {
            None
        } else {
            Some(terminal)
        };
        host.sftp_cwd = if sftp.is_empty() { None } else { Some(sftp) };
        host.terminal_enabled = self.host_terminal_enabled;
        host.sftp_enabled = self.host_sftp_enabled;
        host.read_only = self.host_read_only;
        Ok(Some(host))
    }

    /// Subscribe an existing input to the shared auto-save.
    fn watch_input(&mut self, input: Entity<InputState>, cx: &mut Context<Self>) {
        cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.schedule_save(cx);
            }
        })
        .detach();
    }

    /// Create an input and subscribe it to the shared auto-save.
    fn tracked_input(
        window: &mut Window,
        cx: &mut Context<Self>,
        build: impl FnOnce(&mut Window, &mut Context<InputState>) -> InputState,
    ) -> Entity<InputState> {
        let input = cx.new(|cx| build(window, cx));
        cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.schedule_save(cx);
            }
        })
        .detach();
        input
    }

    /// Debounce writes: one vault/settings save after the last change.
    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        if !self.autosave_ready || self.suppress_autosave {
            return;
        }
        self.autosave_dirty = true;
        self.autosave_generation = self.autosave_generation.wrapping_add(1);
        let generation = self.autosave_generation;
        cx.spawn(async move |this, cx| {
            tokio::time::sleep(std::time::Duration::from_millis(600)).await;
            let _ = this.update(cx, |this, cx| {
                if this.autosave_generation == generation && this.autosave_dirty {
                    this.persist_all(cx);
                }
            });
        })
        .detach();
    }

    /// Write pending changes now (switching host/macro, closing Settings).
    fn flush_save(&mut self, cx: &mut Context<Self>) {
        if !self.autosave_dirty {
            return;
        }
        self.autosave_generation = self.autosave_generation.wrapping_add(1);
        self.persist_all(cx);
    }

    fn retry_save(&mut self, cx: &mut Context<Self>) {
        self.autosave_generation = self.autosave_generation.wrapping_add(1);
        self.persist_all(cx);
    }

    fn persist_all(&mut self, cx: &mut Context<Self>) {
        self.autosave_state = AutoSaveState::Saving;
        cx.notify();
        match self.persist_all_inner(cx) {
            Ok(()) => {
                self.autosave_state = AutoSaveState::Saved;
                self.autosave_dirty = false;
            }
            Err(message) => self.autosave_state = AutoSaveState::Failed(message),
        }
        cx.notify();
    }

    fn persist_all_inner(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let mut disk_error = None;
        let mut validation_error = None;
        if let Err(message) = self.persist_host_defaults(cx) {
            disk_error.get_or_insert(message);
        }
        match self.persist_app_settings(cx) {
            Err(message) => {
                disk_error.get_or_insert(message);
            }
            Ok(validation) => {
                if validation_error.is_none() {
                    validation_error = validation;
                }
            }
        }
        match self.persist_macros(cx) {
            Err(message) => {
                disk_error.get_or_insert(message);
            }
            Ok(validation) => {
                if validation_error.is_none() {
                    validation_error = validation;
                }
            }
        }
        self.error = validation_error;
        match disk_error {
            Some(message) => Err(message),
            None => Ok(()),
        }
    }

    fn persist_host_defaults(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let Some(host) = self.build_host_defaults(cx)? else {
            return Ok(());
        };
        let unchanged = self.vault.hosts().iter().any(|current| {
            current.id == host.id
                && current.terminal_cwd == host.terminal_cwd
                && current.sftp_cwd == host.sftp_cwd
                && current.terminal_enabled == host.terminal_enabled
                && current.sftp_enabled == host.sftp_enabled
        });
        if unchanged {
            return Ok(());
        }
        self.vault
            .update_host(host.clone())
            .map_err(|e| format!("Could not update host: {e}"))?;
        cx.emit(SettingsViewEvent::HostSaved(Box::new(host)));
        cx.emit(SettingsViewEvent::HostsChanged);
        Ok(())
    }

    fn persist_app_settings(&mut self, cx: &mut Context<Self>) -> Result<Option<String>, String> {
        let previous = Settings::load();
        let settings = match self.build_app_settings(cx) {
            Ok(settings) => settings,
            Err(message) => return Ok(Some(message)),
        };
        if settings == previous {
            return Ok(None);
        }
        let shortcut_changed =
            previous.command_palette_shortcut != settings.command_palette_shortcut;
        settings
            .save()
            .map_err(|e| format!("Could not save settings: {e}"))?;
        if shortcut_changed {
            cx.emit(SettingsViewEvent::SettingsSaved);
        }
        Ok(None)
    }

    fn persist_macros(&mut self, cx: &mut Context<Self>) -> Result<Option<String>, String> {
        // Valid drafts are persisted; incomplete ones stay in the UI.
        let parsed: Vec<Result<Macro, String>> = (0..self.macro_drafts.len())
            .map(|index| self.macro_from_draft(cx, index))
            .collect();
        let mut macros = self.vault.macros().to_vec();
        let mut validation_error: Option<String> = None;
        for (index, result) in parsed.into_iter().enumerate() {
            match result {
                Ok(macro_def) => match macros.iter_mut().find(|m| m.id == macro_def.id) {
                    Some(existing) => *existing = macro_def,
                    None => macros.push(macro_def),
                },
                Err(message) => {
                    let draft = &self.macro_drafts[index];
                    let untouched = draft.name.read(cx).value().trim().is_empty()
                        && draft.steps.is_empty()
                        && !self.vault.macros().iter().any(|m| m.id == draft.id);
                    if !untouched {
                        validation_error.get_or_insert(message);
                    }
                }
            }
        }
        if macros.as_slice() != self.vault.macros() {
            self.vault
                .set_macros(macros.clone())
                .map_err(|e| format!("Could not save macros: {e}"))?;
            cx.emit(SettingsViewEvent::MacrosSaved(macros));
        }
        Ok(validation_error)
    }

    fn request_close(&mut self, cx: &mut Context<Self>) {
        self.flush_save(cx);
        if matches!(self.autosave_state, AutoSaveState::Failed(_)) {
            // Keep the panel (and the user's edits) open so they can retry.
            return;
        }
        cx.emit(SettingsViewEvent::Close);
    }
}

fn font_size_text(size: f32) -> String {
    let rounded = (size * 10.).round() / 10.;
    if (rounded - rounded.round()).abs() < f32::EPSILON {
        format!("{}", rounded as i32)
    } else {
        format!("{rounded}")
    }
}

fn parse_font_size(raw: &str, default: f32) -> Result<f32, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(default);
    }
    raw.parse::<f32>()
        .ok()
        .filter(|v| *v > 0.0 && *v <= 96.0)
        .ok_or_else(|| "Font size must be a number between 1 and 96".to_string())
}

fn font_weight_value(weight: FontWeightSetting) -> i32 {
    match weight {
        FontWeightSetting::Normal => 400,
        FontWeightSetting::Medium => 500,
        FontWeightSetting::Semibold => 600,
        FontWeightSetting::Bold => 700,
    }
}

fn parse_font_weight_input(raw: &str) -> Result<FontWeightSetting, String> {
    let value: i32 = raw
        .trim()
        .parse()
        .map_err(|_| "Font weight must be 400, 500, 600, or 700".to_string())?;
    match value {
        400 => Ok(FontWeightSetting::Normal),
        500 => Ok(FontWeightSetting::Medium),
        600 => Ok(FontWeightSetting::Semibold),
        700 => Ok(FontWeightSetting::Bold),
        _ => Err("Font weight must be 400, 500, 600, or 700".to_string()),
    }
}

/// Resolve a wait-password step secret from user input and the kept value on the draft.
fn wait_password_secret(entered: &str, kept: Option<&SecretString>) -> Result<SecretString, ()> {
    if !entered.is_empty() {
        return Ok(SecretString::new(entered));
    }
    kept.cloned().ok_or(())
}

fn font_weight_hint(raw: &str) -> String {
    parse_font_weight_input(raw)
        .map(|w| w.label().to_string())
        .unwrap_or_else(|_| FontWeightSetting::Normal.label().to_string())
}

fn ui_font_display_name(stored: &str) -> String {
    if stored.is_empty() {
        UI_FONT_DEFAULT_LABEL.to_string()
    } else {
        stored.to_string()
    }
}

fn ui_font_storage_name(label: &str) -> String {
    if label == UI_FONT_DEFAULT_LABEL {
        String::new()
    } else {
        label.to_string()
    }
}

fn terminal_font_storage_name(label: &str) -> String {
    label.to_string()
}

/// Turn a key press into the binding syntax `KeyBinding::new` accepts.
/// Returns `None` for lone modifiers and plain typing keys, so the recorder
/// only stores deliberate chords.
fn normalize_shortcut(stroke: &Keystroke, mac: bool) -> Option<String> {
    const MODIFIER_KEYS: [&str; 8] = [
        "control", "shift", "alt", "platform", "super", "cmd", "win", "function",
    ];
    let key = stroke.key.as_str();
    if key.is_empty() || MODIFIER_KEYS.contains(&key) {
        return None;
    }
    let modifiers = &stroke.modifiers;
    let function_key = key
        .strip_prefix('f')
        .is_some_and(|number| number.parse::<u8>().is_ok());
    if !(modifiers.control
        || modifiers.alt
        || modifiers.platform
        || modifiers.function
        || function_key)
    {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    if modifiers.function {
        parts.push("fn");
    }
    if modifiers.control {
        parts.push("ctrl");
    }
    if modifiers.alt {
        parts.push("alt");
    }
    if modifiers.platform {
        parts.push(if mac { "cmd" } else { "super" });
    }
    if modifiers.shift {
        parts.push("shift");
    }
    parts.push(key);
    Some(parts.join("-"))
}

fn font_family_options(cx: &App, current: &str, include_system_default: bool) -> Vec<String> {
    let mut names = cx.text_system().all_font_names();
    names.sort();
    names.dedup();
    let mut options = Vec::new();
    if include_system_default {
        options.push(UI_FONT_DEFAULT_LABEL.to_string());
    }
    let current_label = if include_system_default {
        ui_font_display_name(current)
    } else {
        current.to_string()
    };
    if !current_label.is_empty()
        && (!include_system_default || current_label != UI_FONT_DEFAULT_LABEL)
        && !names.iter().any(|name| name == &current_label)
    {
        options.push(current_label);
    }
    options.extend(names);
    options
}

fn section_title(label: &'static str, muted: gpui_kit::gpui::Hsla) -> impl IntoElement {
    div()
        .text_sm()
        .font_weight(gpui_kit::gpui::FontWeight::SEMIBOLD)
        .text_color(muted)
        .child(label)
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let two_columns = window.viewport_size().width >= px(1180.) && !self.compact;
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let card_background = cx.theme().background;
        let card_radius = cx.theme().radius_lg;
        let version = env!("CARGO_PKG_VERSION");
        let update_state = update_status::entity(cx).read(cx).state().clone();
        let update_label = match &update_state {
            UpdateUiState::Checking => "Checking for updates…".to_string(),
            UpdateUiState::UpToDate => "You are on the latest version.".to_string(),
            UpdateUiState::Available(info) => format!("Update available: {}", info.tag),
            UpdateUiState::Error(msg) => msg.clone(),
            UpdateUiState::Installing => "Downloading and installing…".to_string(),
            UpdateUiState::RestartRequired => {
                "Update installed. Restart Termicrab to use the new version.".to_string()
            }
        };
        let mut update_controls = h_flex()
            .gap(px(8.))
            .items_center()
            .child(div().text_sm().text_color(muted).child("Termicrab"))
            .child(
                div()
                    .id("settings-version-badge")
                    .px(px(8.))
                    .py(px(1.))
                    .rounded_full()
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().secondary)
                    .text_xs()
                    .text_color(cx.theme().foreground)
                    .child(format!("v{version}")),
            );
        match &update_state {
            UpdateUiState::Available(info) if info.install_asset.is_some() => {
                let label = format!("Update to v{}", info.version);
                update_controls = update_controls.child(
                    Button::new("settings-update")
                        .label(label)
                        .primary()
                        .compact()
                        .cursor_pointer()
                        .on_click(cx.listener(|_, _, _, cx| {
                            update_status::install(cx);
                        })),
                );
            }
            UpdateUiState::Available(info) => {
                let label = format!("Download v{}", info.version);
                let release_url = info.release_url.clone();
                update_controls = update_controls.child(
                    Button::new("settings-update")
                        .label(label)
                        .primary()
                        .compact()
                        .cursor_pointer()
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.open_url(&release_url);
                        })),
                );
            }
            UpdateUiState::Installing => {
                update_controls = update_controls.child(
                    Button::new("settings-update")
                        .label("Updating…")
                        .primary()
                        .compact()
                        .disabled(true),
                );
            }
            UpdateUiState::Checking
            | UpdateUiState::UpToDate
            | UpdateUiState::Error(_)
            | UpdateUiState::RestartRequired => {}
        }

        let secondary = cx.theme().secondary;
        let border = cx.theme().border;
        let foreground = cx.theme().foreground;
        let primary = cx.theme().primary;
        let ui_weight_hint = font_weight_hint(&self.ui_font_weight.read(cx).value());
        let term_weight_hint = font_weight_hint(&self.terminal_font_weight.read(cx).value());
        let editor_weight_hint = font_weight_hint(&self.editor_font_weight.read(cx).value());

        let step_field = |label: &'static str, input: &Entity<InputState>| {
            v_flex()
                .gap(px(6.))
                .child(div().text_xs().text_color(foreground).child(label))
                .child(Input::new(input).bordered(false))
        };
        let step_secret_field = |label: &'static str, input: &Entity<InputState>| {
            v_flex()
                .gap(px(6.))
                .child(div().text_xs().text_color(foreground).child(label))
                .child(Input::new(input).mask_toggle().bordered(false))
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child("Encrypted in the vault"),
                )
        };

        let host_choices: Vec<(Uuid, String)> = self
            .vault
            .hosts()
            .iter()
            .map(|host| (host.id, host.name.clone()))
            .collect();

        let macro_blocks = self.macro_drafts.iter().enumerate().map(|(mi, draft)| {
            let expanded = self.expanded_macro == Some(mi);
            let step_count = draft.steps.len();
            let macro_name = draft.name.read(cx).value().trim().to_string();
            let title = if macro_name.is_empty() {
                "New macro".to_string()
            } else {
                macro_name
            };
            let description = draft.description.read(cx).value().trim().to_string();
            let scope_label = if draft.scope_global {
                "Global".to_string()
            } else if draft.hosts.is_empty() {
                "No hosts".to_string()
            } else {
                format!(
                    "{} host{}",
                    draft.hosts.len(),
                    if draft.hosts.len() == 1 { "" } else { "s" }
                )
            };
            let mut block = v_flex()
                .rounded(cx.theme().radius_lg)
                .bg(secondary)
                .border_1()
                .border_color(border)
                .overflow_hidden()
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .px(px(12.))
                        .py(px(10.))
                        .child(
                            h_flex()
                                .id(("macro-header", mi))
                                .items_center()
                                .gap(px(8.))
                                .cursor_pointer()
                                .child(
                                    Icon::new(if expanded {
                                        IconName::ChevronDown
                                    } else {
                                        IconName::ChevronRight
                                    })
                                    .text_color(muted),
                                )
                                .child(
                                    v_flex()
                                        .gap(px(2.))
                                        .child(
                                            h_flex()
                                                .items_center()
                                                .gap(px(8.))
                                                .child(div().text_sm().child(title))
                                                .child(
                                                    div()
                                                        .px(px(6.))
                                                        .py(px(2.))
                                                        .rounded_full()
                                                        .bg(primary.opacity(0.15))
                                                        .text_xs()
                                                        .text_color(foreground)
                                                        .child(scope_label),
                                                ),
                                        )
                                        .when(!description.is_empty(), |column| {
                                            column.child(
                                                div()
                                                    .text_xs()
                                                    .text_color(muted)
                                                    .child(description),
                                            )
                                        })
                                        .child(div().text_xs().text_color(muted).child(format!(
                                            "{step_count} step{}",
                                            if step_count == 1 { "" } else { "s" }
                                        ))),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_macro(mi, cx);
                                })),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap(px(4.))
                                .child(
                                    Button::new(("dup-macro", mi))
                                        .label("Duplicate")
                                        .icon(AssetIconName::Copy)
                                        .compact()
                                        .ghost()
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.duplicate_macro(mi, window, cx);
                                        })),
                                )
                                .child(
                                    Button::new(("rm-macro-header", mi))
                                        .label("Delete")
                                        .icon(AssetIconName::Trash)
                                        .danger()
                                        .compact()
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.confirm_remove_macro(mi, window, cx);
                                        })),
                                ),
                        ),
                );
            if expanded {
                let open_insert_gap = self.open_insert_gap;
                let step_rows = draft.steps.iter().enumerate().flat_map(|(si, step)| {
                    let kind_label = match step.kind {
                        MacroStepKind::TypeCommand => "Type command",
                        MacroStepKind::WaitPassword => "Wait for prompt & type secret",
                    };
                    let fields = match step.kind {
                        MacroStepKind::TypeCommand => {
                            step_field("Command", &step.command).into_any_element()
                        }
                        MacroStepKind::WaitPassword => v_flex()
                            .gap(px(6.))
                            .child(step_field("Prompt", &step.prompt))
                            .child(step_secret_field("Secret", &step.secret))
                            .into_any_element(),
                    };
                    let row = h_flex()
                        .id(("macro-step", mi * 1000 + si))
                        .items_start()
                        .gap(px(10.))
                        .child(
                            h_flex()
                                .id(("macro-step-grip", mi * 1000 + si))
                                .w(px(30.))
                                .h(px(30.))
                                .flex_shrink_0()
                                .items_center()
                                .justify_center()
                                .cursor_grab()
                                .text_color(muted)
                                .child(Icon::new(AssetIconName::GripVertical).size(px(16.))),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(8.))
                                .p(px(16.))
                                .rounded(px(8.))
                                .border_1()
                                .border_color(border)
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap(px(8.))
                                        .child(
                                            h_flex()
                                                .w(px(24.))
                                                .h(px(24.))
                                                .flex_shrink_0()
                                                .items_center()
                                                .justify_center()
                                                .rounded_full()
                                                .bg(cx.theme().accent)
                                                .text_xs()
                                                .font_weight(FontWeight::EXTRA_BOLD)
                                                .text_color(foreground)
                                                .child(format!("{}", si + 1)),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(foreground)
                                                .child(kind_label),
                                        )
                                        .child(div().flex_1())
                                        .child(
                                            Button::new(("rm-step", mi * 1000 + si))
                                                .icon(AssetIconName::Trash)
                                                .tooltip("Remove step")
                                                .danger()
                                                .cursor_pointer()
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.remove_step(mi, si, cx);
                                                })),
                                        ),
                                )
                                .child(v_flex().gap(px(6.)).child(fields)),
                        )
                        .on_drag(
                            MacroStepDrag {
                                macro_index: mi,
                                from: si,
                            },
                            |_, _, _, cx| cx.new(|_| MacroStepDragGhost),
                        )
                        .into_any_element();
                    let mut items = Vec::new();
                    items.push(Self::macro_step_gap(
                        mi,
                        si,
                        open_insert_gap == Some(mi * 1000 + si),
                        cx,
                    ));
                    items.push(row);
                    if si + 1 == step_count {
                        items.push(Self::macro_step_gap(
                            mi,
                            si + 1,
                            open_insert_gap == Some(mi * 1000 + si + 1),
                            cx,
                        ));
                    }
                    items
                });

                let host_rows =
                    host_choices
                        .iter()
                        .enumerate()
                        .map(|(hi, (host_id, host_name))| {
                            let host_id = *host_id;
                            let host_name = host_name.clone();
                            Checkbox::new(("macro-host", mi * 1000 + hi))
                                .label(host_name)
                                .checked(draft.hosts.contains(&host_id))
                                .on_change(cx.listener(move |this, checked: &bool, _, cx| {
                                    let Some(draft) = this.macro_drafts.get_mut(mi) else {
                                        return;
                                    };
                                    set_host_selected(&mut draft.hosts, host_id, *checked);
                                    this.schedule_save(cx);
                                    cx.notify();
                                }))
                        });

                let global_button = {
                    let button = Button::new(("macro-scope-global", mi))
                        .label("Global")
                        .icon(AssetIconName::Globe)
                        .compact()
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(draft) = this.macro_drafts.get_mut(mi) {
                                draft.scope_global = true;
                            }
                            this.schedule_save(cx);
                            cx.notify();
                        }));
                    if draft.scope_global {
                        button.primary()
                    } else {
                        button.ghost()
                    }
                };
                let hosts_button = {
                    let button = Button::new(("macro-scope-hosts", mi))
                        .label("Selected hosts")
                        .icon(AssetIconName::Server)
                        .compact()
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(draft) = this.macro_drafts.get_mut(mi) {
                                draft.scope_global = false;
                            }
                            this.schedule_save(cx);
                            cx.notify();
                        }));
                    if draft.scope_global {
                        button.ghost()
                    } else {
                        button.primary()
                    }
                };

                let settings_column = v_flex()
                    .gap(px(12.))
                    .child(
                        v_flex()
                            .gap(px(8.))
                            .child(div().text_xs().text_color(muted).child("Macro information"))
                            .child(step_field("Macro name", &draft.name))
                            .child(step_field("Description", &draft.description)),
                    )
                    .child(
                        v_flex()
                            .gap(px(8.))
                            .child(
                                v_flex()
                                    .gap(px(6.))
                                    .child(div().text_sm().text_color(foreground).child("Apply to"))
                                    .child(
                                        h_flex()
                                            .gap(px(4.))
                                            .flex_wrap()
                                            .child(global_button)
                                            .child(hosts_button),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(if draft.scope_global {
                                        "Applies to every host, including new ones."
                                    } else {
                                        "Select the hosts this macro applies to:"
                                    }),
                            )
                            .when(!draft.scope_global, |column| column.children(host_rows)),
                    );

                let steps_column = v_flex()
                    .gap(px(4.))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(6.))
                            .child(div().text_xs().text_color(muted).child("Steps"))
                            .child(div().text_xs().text_color(muted).child(format!(
                                "{step_count} step{}",
                                if step_count == 1 { "" } else { "s" }
                            ))),
                    )
                    .child(v_flex().children(step_rows))
                    .child(
                        h_flex()
                            .pt(px(6.))
                            .gap(px(6.))
                            .flex_wrap()
                            .child(
                                Button::new(("add-cmd", mi))
                                    .label("Add command step")
                                    .icon(IconName::Plus)
                                    .compact()
                                    .ghost()
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.add_step(mi, MacroStepKind::TypeCommand, window, cx);
                                    })),
                            )
                            .child(
                                Button::new(("add-pw", mi))
                                    .label("Add password step")
                                    .icon(IconName::Plus)
                                    .compact()
                                    .ghost()
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.add_step(mi, MacroStepKind::WaitPassword, window, cx);
                                    })),
                            ),
                    );

                let editor_columns = if two_columns {
                    h_flex()
                        .items_start()
                        .child(
                            div()
                                .flex_basis(relative(0.33))
                                .min_w_0()
                                .pr(px(20.))
                                .child(settings_column),
                        )
                        .child(
                            div()
                                .relative()
                                .flex_basis(relative(0.67))
                                .min_w_0()
                                .pl(px(20.))
                                .child(
                                    div()
                                        .absolute()
                                        .left_0()
                                        .top_0()
                                        .bottom_0()
                                        .w(px(1.))
                                        .bg(border),
                                )
                                .child(steps_column),
                        )
                        .into_any_element()
                } else {
                    v_flex()
                        .gap(px(20.))
                        .child(settings_column)
                        .child(steps_column)
                        .into_any_element()
                };

                block = block.child(
                    v_flex()
                        .gap(px(16.))
                        .px(px(12.))
                        .pt(px(8.))
                        .pb(px(12.))
                        .bg(cx.theme().background)
                        .child(editor_columns)
                        .child(
                            h_flex().justify_end().child(
                                Button::new(("cancel-macro", mi))
                                    .label("Cancel")
                                    .compact()
                                    .ghost()
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.cancel_macro_edit(mi, window, cx);
                                    })),
                            ),
                        ),
                );
            }
            block.into_any_element()
        });

        let error = self.error.clone().unwrap_or_default();

        let autosave_status: gpui_kit::gpui::AnyElement = match &self.autosave_state {
            AutoSaveState::Idle => div().into_any_element(),
            AutoSaveState::Saving => h_flex()
                .items_center()
                .gap(px(6.))
                .text_xs()
                .text_color(muted)
                .child(Icon::new(IconName::LoaderCircle))
                .child("Saving…")
                .into_any_element(),
            AutoSaveState::Saved => h_flex()
                .items_center()
                .gap(px(6.))
                .text_xs()
                .text_color(muted)
                .child(Icon::new(IconName::Check))
                .child("Saved")
                .into_any_element(),
            AutoSaveState::Failed(message) => h_flex()
                .items_center()
                .gap(px(8.))
                .text_xs()
                .text_color(danger)
                .child(Icon::new(IconName::TriangleAlert))
                .child(format!("Save failed: {message}"))
                .child(
                    Button::new("autosave-retry")
                        .label("Retry")
                        .compact()
                        .danger()
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| this.retry_save(cx))),
                )
                .into_any_element(),
        };

        let card = || {
            v_flex()
                .gap(px(12.))
                .p(px(16.))
                .bg(card_background)
                .border_1()
                .border_color(border)
                .rounded(card_radius)
        };

        // Zed-style setting row: label and description on the left, control on
        // the right, separated by hairlines inside each card.
        let setting_row = |label: &'static str,
                           description: Option<String>,
                           control: gpui_kit::gpui::AnyElement| {
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(16.))
                .py(px(6.))
                .child(
                    v_flex()
                        .gap(px(2.))
                        .min_w_0()
                        .child(div().text_sm().text_color(foreground).child(label))
                        .when_some(description, |col, description| {
                            col.child(div().text_xs().text_color(muted).child(description))
                        }),
                )
                .child(control)
        };

        let scroll_page = v_flex()
            .gap(px(16.))
            .pb(px(24.))
            .child(
                card()
                    .child(
                        div()
                            .id("settings-section-version")
                            .child(section_title("Version", muted)),
                    )
                    .child(setting_row(
                        "Installed version",
                        Some(update_label),
                        update_controls.into_any_element(),
                    )),
            )
            .child(
                card()
                    .child(
                        div()
                            .id("settings-section-appearance")
                            .child(section_title("Appearance", muted)),
                    )
                    .child(setting_row(
                        "Color theme",
                        Some("Theme used across the app and the terminal.".to_string()),
                        div()
                            .w(px(200.))
                            .flex_shrink_0()
                            .child(Select::new(&self.theme_select))
                            .w(px(200.))
                            .into_any_element(),
                    ))
                    .child(Separator::horizontal())
                    .child(section_title("Application UI", muted))
                    .child(setting_row(
                        "Font family",
                        Some("Font family for app text.".to_string()),
                        div()
                            .w(px(200.))
                            .flex_shrink_0()
                            .child(Select::new(&self.ui_font_select))
                            .w(px(200.))
                            .into_any_element(),
                    ))
                    .child(Separator::horizontal())
                    .child(setting_row(
                        "Font size",
                        None,
                        div()
                            .w(px(140.))
                            .child(NumberInput::new(&self.ui_font_size))
                            .into_any_element(),
                    ))
                    .child(Separator::horizontal())
                    .child(setting_row(
                        "Font weight",
                        Some(ui_weight_hint),
                        div()
                            .w(px(140.))
                            .child(NumberInput::new(&self.ui_font_weight))
                            .into_any_element(),
                    ))
                    .child(div().text_xs().text_color(muted)),
            )
            .child(
                card()
                    .child(
                        div()
                            .id("settings-section-terminal")
                            .child(section_title("Terminal", muted)),
                    )
                    .child(setting_row(
                        "Font family",
                        Some("Font family for terminal text.".to_string()),
                        div()
                            .w(px(200.))
                            .flex_shrink_0()
                            .child(Select::new(&self.terminal_font_select))
                            .w(px(200.))
                            .into_any_element(),
                    ))
                    .child(Separator::horizontal())
                    .child(setting_row(
                        "Font size",
                        None,
                        div()
                            .w(px(140.))
                            .child(NumberInput::new(&self.terminal_font_size))
                            .into_any_element(),
                    ))
                    .child(Separator::horizontal())
                    .child(setting_row(
                        "Font weight",
                        Some(term_weight_hint),
                        div()
                            .w(px(140.))
                            .child(NumberInput::new(&self.terminal_font_weight))
                            .into_any_element(),
                    )),
            )
            .child(
                card()
                    .child(
                        div()
                            .id("settings-section-editor")
                            .child(section_title("Editor", muted)),
                    )
                    .child(setting_row(
                        "Font family",
                        Some("Font family for file and JSON previews.".to_string()),
                        div()
                            .w(px(200.))
                            .flex_shrink_0()
                            .child(Select::new(&self.editor_font_select))
                            .w(px(200.))
                            .into_any_element(),
                    ))
                    .child(Separator::horizontal())
                    .child(setting_row(
                        "Font size",
                        None,
                        div()
                            .w(px(140.))
                            .child(NumberInput::new(&self.editor_font_size))
                            .into_any_element(),
                    ))
                    .child(Separator::horizontal())
                    .child(setting_row(
                        "Font weight",
                        Some(editor_weight_hint),
                        div()
                            .w(px(140.))
                            .child(NumberInput::new(&self.editor_font_weight))
                            .into_any_element(),
                    ))
                    .child(Separator::horizontal())
                    .child(setting_row(
                        "Line height",
                        Some("Line spacing of the file and JSON previews.".to_string()),
                        div()
                            .w(px(200.))
                            .flex_shrink_0()
                            .child(Select::new(&self.editor_line_height_select))
                            .w(px(200.))
                            .into_any_element(),
                    )),
            )
            .child(
                card()
                    .child(
                        div()
                            .id("settings-section-palette")
                            .child(section_title("Command palette", muted)),
                    )
                    .child(setting_row(
                        "Open shortcut",
                        Some(
                            "Click and press a key combination. Backspace resets, Esc cancels."
                                .to_string(),
                        ),
                        v_flex()
                            .id("palette-shortcut-recorder")
                            .debug_selector(|| "#palette-shortcut-recorder".to_string())
                            .track_focus(&self.shortcut_focus)
                            .w(px(200.))
                            .px(px(10.))
                            .py(px(6.))
                            .rounded(cx.theme().radius)
                            .border_1()
                            .border_color(if self.recording_shortcut {
                                primary
                            } else {
                                border
                            })
                            .bg(secondary)
                            .text_sm()
                            .text_color(if self.recording_shortcut {
                                primary
                            } else {
                                foreground
                            })
                            .cursor_pointer()
                            .child(if self.recording_shortcut {
                                "Press keys…".to_string()
                            } else {
                                self.palette_shortcut.clone()
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.recording_shortcut = true;
                                this.shortcut_focus.focus(window, cx);
                                cx.notify();
                            }))
                            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                                if !this.recording_shortcut {
                                    return;
                                }
                                // Swallow the chord so global bindings
                                // (including the palette shortcut itself)
                                // do not fire while recording.
                                cx.stop_propagation();
                                match event.keystroke.key.as_str() {
                                    "escape" => this.recording_shortcut = false,
                                    "backspace" => {
                                        this.palette_shortcut =
                                            DEFAULT_COMMAND_PALETTE_SHORTCUT.to_string();
                                        this.recording_shortcut = false;
                                    }
                                    _ => {
                                        if let Some(shortcut) = normalize_shortcut(
                                            &event.keystroke,
                                            cx.platform_info().is_mac(),
                                        ) {
                                            this.palette_shortcut = shortcut;
                                            this.recording_shortcut = false;
                                        }
                                    }
                                }
                                if event.keystroke.key.as_str() != "escape" {
                                    this.schedule_save(cx);
                                }
                                cx.notify();
                            }))
                            .into_any_element(),
                    ))
                    .child(Separator::horizontal())
                    .child(section_title("Enabled actions", muted))
                    .children(PALETTE_ACTION_REGISTRY.iter().enumerate().map(
                        |(index, (id, label))| {
                            let enabled = self.palette_enabled.get(*id).copied().unwrap_or(true);
                            let id_string = (*id).to_string();
                            setting_row(
                                label,
                                None,
                                Switch::new(("palette-action", index))
                                    .checked(enabled)
                                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                        this.palette_enabled.insert(id_string.clone(), *checked);
                                        this.schedule_save(cx);
                                        cx.notify();
                                    }))
                                    .into_any_element(),
                            )
                        },
                    )),
            )
            .child(
                card()
                    .child(
                        div()
                            .id("settings-section-host")
                            .child(section_title("Host defaults", muted)),
                    )
                    .child(div().text_xs().text_color(muted).child(
                        "Terminal and SFTP start paths are stored in the vault for the \
                                 selected host.",
                    ))
                    .child(setting_row(
                        "Host",
                        Some("Choose the host whose defaults you are editing.".to_string()),
                        div()
                            .w(px(200.))
                            .flex_shrink_0()
                            .child(Select::new(&self.host_select))
                            .w(px(200.))
                            .into_any_element(),
                    ))
                    .child(setting_row(
                        "Terminal action",
                        Some("Show the terminal button on this host's card.".to_string()),
                        Switch::new("host-terminal-enabled")
                            .checked(self.host_terminal_enabled)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.host_terminal_enabled = *checked;
                                this.schedule_save(cx);
                                cx.notify();
                            }))
                            .into_any_element(),
                    ))
                    .when(self.host_terminal_enabled, |card| {
                        card.child(setting_row(
                            "Default terminal path",
                            Some(
                                "Leave empty to open in the home directory. When set, Termicrab \
                                 will cd there after connecting and remove the command from \
                                 shell history."
                                    .to_string(),
                            ),
                            Input::new(&self.host_terminal_cwd)
                                .w(px(240.))
                                .into_any_element(),
                        ))
                    })
                    .child(Separator::horizontal())
                    .child(setting_row(
                        "SFTP action",
                        Some("Show the SFTP button on this host's card.".to_string()),
                        Switch::new("host-sftp-enabled")
                            .checked(self.host_sftp_enabled)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.host_sftp_enabled = *checked;
                                this.schedule_save(cx);
                                cx.notify();
                            }))
                            .into_any_element(),
                    ))
                    .when(self.host_sftp_enabled, |card| {
                        card.child(setting_row(
                            "Default SFTP path",
                            Some("Directory opened when the SFTP tab starts.".to_string()),
                            Input::new(&self.host_sftp_cwd)
                                .w(px(240.))
                                .into_any_element(),
                        ))
                    })
                    .child(Separator::horizontal())
                    .child(setting_row(
                        "Read-only",
                        Some("Open this host's files read-only.".to_string()),
                        Switch::new("host-read-only")
                            .checked(self.host_read_only)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.host_read_only = *checked;
                                this.schedule_save(cx);
                                cx.notify();
                            }))
                            .into_any_element(),
                    )),
            )
            .child(
                card()
                    .child(
                        div()
                            .id("settings-section-macros")
                            .child(section_title("Macros", muted)),
                    )
                    .child(div().text_xs().text_color(muted).child(
                        "Create macros and choose where to apply them. Macros can be \
                                 applied globally or to specific hosts.",
                    ))
                    .child(
                        h_flex().justify_end().child(
                            Button::new("add-macro")
                                .label("Add Macro")
                                .icon(IconName::Plus)
                                .compact()
                                .ghost()
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.add_macro(window, cx);
                                })),
                        ),
                    )
                    .child(v_flex().gap(px(8.)).children(macro_blocks))
                    .when(self.macro_drafts.is_empty(), |card| {
                        card.child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child("No macros yet. Add one to get started."),
                        )
                    }),
            );

        let mut root = v_flex()
            .id("settings-view")
            .debug_selector(|| "#settings-view".to_string())
            .size_full()
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .overflow_hidden()
            .track_focus(&self.focus)
            .key_context("Settings")
            .on_action(cx.listener(|this, _: &Escape, _, cx| {
                this.request_close(cx);
            }));
        // In a tab the tab strip already shows the title and a close button.
        if self.compact {
            root = root.child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .justify_between()
                    .h(px(40.))
                    .px(px(16.))
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().title_bar)
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(8.))
                            .child(Icon::new(IconName::Settings))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui_kit::gpui::FontWeight::SEMIBOLD)
                                    .child("Settings"),
                            ),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                Button::new("settings-open-tab")
                                    .icon(IconName::ExternalLink)
                                    .ghost()
                                    .compact()
                                    .cursor_pointer()
                                    .tooltip("Open in tab")
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        cx.emit(SettingsViewEvent::OpenAsTab);
                                    })),
                            )
                            .child(
                                Button::new("settings-close-header")
                                    .icon(IconName::Close)
                                    .ghost()
                                    .compact()
                                    .cursor_pointer()
                                    .tooltip("Close")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.request_close(cx);
                                    })),
                            ),
                    ),
            );
        }
        root.child(
            h_flex().flex_1().min_h_0().items_stretch().child(
                div()
                    .id("settings-scroll")
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(
                        div()
                            .id("settings-scroll-area")
                            .debug_selector(|| "#settings-scroll-area".to_string())
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll_handle)
                            .child(div().w_full().p(px(20.)).child(scroll_page)),
                    )
                    .child(div().absolute().top_0().right_0().bottom_0().child(
                        Scrollbar::vertical(&self.scroll_handle).mode(ScrollbarMode::Scrolling),
                    )),
            ),
        )
        .child(
            v_flex()
                .flex_shrink_0()
                .border_t_1()
                .border_color(cx.theme().border)
                .p(px(12.))
                .gap(px(8.))
                .child(if error.is_empty() {
                    div().into_any()
                } else {
                    h_flex()
                        .items_start()
                        .gap(px(8.))
                        .text_sm()
                        .text_color(danger)
                        .child(Icon::new(IconName::TriangleAlert))
                        .child(error)
                        .into_any()
                })
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(autosave_status)
                        .child(
                            Button::new("settings-close")
                                .label("Close")
                                .ghost()
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.request_close(cx);
                                })),
                        ),
                ),
        )
    }
}
/// Add or remove one host from a macro's selected-host list.
fn set_host_selected(hosts: &mut Vec<Uuid>, host_id: Uuid, selected: bool) {
    if selected {
        if !hosts.contains(&host_id) {
            hosts.push(host_id);
        }
    } else {
        hosts.retain(|id| *id != host_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::gpui::Modifiers;

    fn stroke(key: &str, modifiers: Modifiers) -> Keystroke {
        Keystroke {
            key: key.to_string(),
            key_char: None,
            modifiers,
        }
    }

    #[test]
    fn normalize_shortcut_accepts_chords_only() {
        let ctrl_k = stroke(
            "k",
            Modifiers {
                control: true,
                ..Default::default()
            },
        );
        assert_eq!(
            normalize_shortcut(&ctrl_k, false).as_deref(),
            Some("ctrl-k")
        );

        let plain_k = stroke("k", Modifiers::default());
        assert_eq!(normalize_shortcut(&plain_k, false), None);

        let lone_modifier = stroke(
            "control",
            Modifiers {
                control: true,
                ..Default::default()
            },
        );
        assert_eq!(normalize_shortcut(&lone_modifier, false), None);

        let shift_only = stroke(
            "k",
            Modifiers {
                shift: true,
                ..Default::default()
            },
        );
        assert_eq!(normalize_shortcut(&shift_only, false), None);
    }

    #[test]
    fn normalize_shortcut_orders_modifiers_and_platform_name() {
        let chord = stroke(
            "p",
            Modifiers {
                control: true,
                shift: true,
                alt: true,
                platform: true,
                ..Default::default()
            },
        );
        assert_eq!(
            normalize_shortcut(&chord, true).as_deref(),
            Some("ctrl-alt-cmd-shift-p")
        );
        assert_eq!(
            normalize_shortcut(&chord, false).as_deref(),
            Some("ctrl-alt-super-shift-p")
        );

        let f5 = stroke("f5", Modifiers::default());
        assert_eq!(normalize_shortcut(&f5, false).as_deref(), Some("f5"));
    }

    #[test]
    fn wait_password_secret_uses_kept_when_field_empty() {
        let kept = SecretString::new("stored");
        let resolved = wait_password_secret("", Some(&kept)).unwrap();
        assert_eq!(&*resolved, "stored");
    }

    #[test]
    fn wait_password_secret_prefers_entered_text() {
        let kept = SecretString::new("stored");
        let resolved = wait_password_secret("typed", Some(&kept)).unwrap();
        assert_eq!(&*resolved, "typed");
    }

    #[test]
    fn wait_password_secret_requires_value_when_nothing_kept() {
        assert!(wait_password_secret("", None).is_err());
    }

    #[test]
    fn parse_font_weight_rejects_non_standard_values() {
        assert!(parse_font_weight_input("450").is_err());
        assert_eq!(
            parse_font_weight_input("500").unwrap(),
            FontWeightSetting::Medium
        );
    }

    #[test]
    fn host_selection_is_multi_select() {
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let mut hosts = Vec::new();
        set_host_selected(&mut hosts, first, true);
        set_host_selected(&mut hosts, second, true);
        assert_eq!(hosts, vec![first, second]);

        // Re-selecting does not duplicate, unselecting removes only that host.
        set_host_selected(&mut hosts, first, true);
        assert_eq!(hosts, vec![first, second]);
        set_host_selected(&mut hosts, first, false);
        assert_eq!(hosts, vec![second]);
    }
}
