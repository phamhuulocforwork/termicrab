//! Application settings panel (fonts, palette, updates, per-host defaults).

use gpui_kit::assets::IconName as AssetIconName;
use gpui_kit::base::{Scrollbar, ScrollbarMode};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Escape, Input, InputState, NumberInput};
use gpui_kit::component::searchable_list::SearchableVec;
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::separator::Separator;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, IconName, IndexPath, h_flex, v_flex};
use gpui_kit::gpui::prelude::*;
use gpui_kit::gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Render, ScrollAnchor, ScrollHandle,
    StatefulInteractiveElement, Window, div, px,
};
use uuid::Uuid;

use crate::host::{Host, Macro, MacroStep};
use crate::secret::SecretString;
use crate::settings::{
    DEFAULT_COMMAND_PALETTE_SHORTCUT, DEFAULT_TERMINAL_FONT_FAMILY, DEFAULT_TERMINAL_FONT_SIZE,
    DEFAULT_UI_FONT_SIZE, FontWeightSetting, Settings, ThemeId,
};
use crate::theme;
use crate::update::{self, UpdateError, UpdateInfo};
use crate::vault::Vault;

use super::command_palette::PALETTE_ACTION_REGISTRY;

pub enum SettingsViewEvent {
    Close,
    SettingsSaved,
    HostsChanged,
}

impl EventEmitter<SettingsViewEvent> for SettingsView {}

enum UpdateUiState {
    Checking,
    UpToDate,
    Available(UpdateInfo),
    Error(String),
    Installing,
    RestartRequired,
}

struct MacroStepDraft {
    kind: MacroStepKind,
    command: Entity<InputState>,
    prompt: Entity<InputState>,
    secret: Entity<InputState>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MacroStepKind {
    TypeCommand,
    WaitPassword,
}

struct MacroDraft {
    name: Entity<InputState>,
    steps: Vec<MacroStepDraft>,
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

const UI_FONT_DEFAULT_LABEL: &str = "System default";

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsSection {
    Version,
    Appearance,
    Terminal,
    CommandPalette,
    Host,
}

impl SettingsSection {
    const ALL: [Self; 5] = [
        Self::Version,
        Self::Appearance,
        Self::Terminal,
        Self::CommandPalette,
        Self::Host,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Version => "Version",
            Self::Appearance => "Appearance",
            Self::Terminal => "Terminal",
            Self::CommandPalette => "Command palette",
            Self::Host => "Host",
        }
    }
}

pub struct SettingsView {
    vault: Vault,
    focus: FocusHandle,
    scroll_handle: ScrollHandle,
    active_nav: SettingsSection,
    theme_select: Entity<SelectState<SearchableVec<String>>>,
    ui_font_select: Entity<SelectState<SearchableVec<String>>>,
    terminal_font_select: Entity<SelectState<SearchableVec<String>>>,
    ui_font_size: Entity<InputState>,
    ui_font_weight: Entity<InputState>,
    terminal_font_size: Entity<InputState>,
    terminal_font_weight: Entity<InputState>,
    palette_shortcut: Entity<InputState>,
    palette_enabled: std::collections::HashMap<String, bool>,
    update_state: UpdateUiState,
    pending_update: Option<UpdateInfo>,
    selected_host_id: Option<Uuid>,
    host_terminal_cwd: Entity<InputState>,
    host_sftp_cwd: Entity<InputState>,
    macro_drafts: Vec<MacroDraft>,
    expanded_macro: Option<usize>,
    error: Option<String>,
    selected_theme: ThemeId,
}

impl SettingsView {
    pub fn focus_panel(&self, window: &mut Window, cx: &mut App) {
        self.focus.focus(window, cx);
    }

    pub fn new(vault: Vault, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = Settings::load();
        let palette_enabled = PALETTE_ACTION_REGISTRY
            .iter()
            .map(|(id, _)| ((*id).to_string(), settings.palette_action_enabled(id)))
            .collect();

        let theme_labels: Vec<String> = ThemeId::ALL.iter().map(|id| id.label().to_string()).collect();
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

        let theme_select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(theme_labels), theme_index, window, cx)
                .searchable(true)
        });
        let ui_font_select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(ui_font_labels), ui_font_index, window, cx)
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

        cx.subscribe(&theme_select, |this, _, event, cx| {
            if let SelectEvent::Confirm(Some(label)) = event {
                if let Some(id) = ThemeId::ALL.iter().find(|id| id.label() == label.as_str()) {
                    this.select_theme(*id, cx);
                }
            }
        })
        .detach();

        let focus = cx.focus_handle();
        let scroll_handle = ScrollHandle::default();

        let mut this = Self {
            vault,
            focus,
            scroll_handle,
            active_nav: SettingsSection::Version,
            theme_select,
            ui_font_select,
            terminal_font_select,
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
                    .default_value(
                        font_weight_value(settings.terminal_font_weight).to_string(),
                    )
                    .step(100.)
                    .min(400.)
                    .max(700.)
            }),
            palette_shortcut: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(DEFAULT_COMMAND_PALETTE_SHORTCUT)
                    .default_value(settings.normalized_palette_shortcut())
            }),
            palette_enabled,
            update_state: UpdateUiState::Checking,
            pending_update: None,
            selected_host_id: None,
            host_terminal_cwd: cx.new(|cx| {
                InputState::new(window, cx).placeholder("Leave empty for home directory")
            }),
            host_sftp_cwd: cx.new(|cx| InputState::new(window, cx).placeholder("e.g. /home")),
            macro_drafts: Vec::new(),
            expanded_macro: None,
            error: None,
            selected_theme: settings.theme,
        };
        if let Some(host) = this.vault.hosts().first() {
            this.select_host(host.id, window, cx);
        }
        this.focus_panel(window, cx);
        this.spawn_update_check(cx);
        this
    }

    fn scroll_to_section(
        &mut self,
        section: SettingsSection,
        anchor: &ScrollAnchor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active_nav = section;
        anchor.scroll_to(window, cx);
        cx.notify();
    }

    fn spawn_update_check(&mut self, cx: &mut Context<Self>) {
        self.update_state = UpdateUiState::Checking;
        cx.spawn(async move |this, cx| {
            let result = update::check().await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(Some(info)) => {
                        this.pending_update = Some(info.clone());
                        this.update_state = UpdateUiState::Available(info);
                    }
                    Ok(None) => this.update_state = UpdateUiState::UpToDate,
                    Err(UpdateError::Unsupported) => {
                        this.update_state =
                            UpdateUiState::Error("Self-update is only supported on Linux".into());
                    }
                    Err(err) => this.update_state = UpdateUiState::Error(err.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn select_host(&mut self, host_id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_host_id = Some(host_id);
        self.macro_drafts.clear();
        if let Some(host) = self.vault.hosts().iter().find(|h| h.id == host_id) {
            self.host_terminal_cwd.update(cx, |input, cx| {
                input.set_value(host.terminal_cwd.clone().unwrap_or_default(), window, cx);
            });
            self.host_sftp_cwd.update(cx, |input, cx| {
                input.set_value(host.sftp_cwd.clone().unwrap_or_default(), window, cx);
            });
            let macro_defs: Vec<Macro> = host.macros.clone();
            for macro_def in &macro_defs {
                let draft = self.build_macro_draft(macro_def, window, cx);
                self.macro_drafts.push(draft);
            }
        }
        self.focus_panel(window, cx);
        cx.notify();
    }

    fn build_macro_draft(
        &mut self,
        macro_def: &Macro,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> MacroDraft {
        MacroDraft {
            name: cx.new(|cx| {
                InputState::new(window, cx).default_value(macro_def.name.clone())
            }),
            steps: macro_def
                .steps
                .iter()
                .map(|step| self.build_step_draft(step, window, cx))
                .collect(),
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
                command: cx.new(|cx| {
                    InputState::new(window, cx).default_value(command.clone())
                }),
                prompt: cx.new(|cx| InputState::new(window, cx)),
                secret: cx.new(|cx| InputState::new(window, cx).masked(true)),
            },
            MacroStep::WaitPassword { prompt, secret: _ } => MacroStepDraft {
                kind: MacroStepKind::WaitPassword,
                command: cx.new(|cx| InputState::new(window, cx)),
                prompt: cx.new(|cx| InputState::new(window, cx).default_value(prompt.clone())),
                secret: cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder("Password (leave blank to keep)")
                        .masked(true)
                }),
            },
        }
    }

    fn add_macro(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.macro_drafts.push(MacroDraft {
            name: cx.new(|cx| {
                InputState::new(window, cx).placeholder("Macro name")
            }),
            steps: Vec::new(),
        });
        self.expanded_macro = Some(self.macro_drafts.len().saturating_sub(1));
        cx.notify();
    }

    fn toggle_macro(&mut self, index: usize, cx: &mut Context<Self>) {
        self.expanded_macro = if self.expanded_macro == Some(index) {
            None
        } else {
            Some(index)
        };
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
        cx.notify();
    }

    fn add_step(
        &mut self,
        macro_index: usize,
        kind: MacroStepKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(draft) = self.macro_drafts.get_mut(macro_index) else {
            return;
        };
        draft.steps.push(MacroStepDraft {
            kind,
            command: cx.new(|cx| InputState::new(window, cx).placeholder("Command")),
            prompt: cx.new(|cx| InputState::new(window, cx).placeholder("Prompt text")),
            secret: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Secret")
                    .masked(true)
            }),
        });
        cx.notify();
    }

    fn remove_macro(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.macro_drafts.len() {
            self.macro_drafts.remove(index);
            cx.notify();
        }
    }

    fn remove_step(&mut self, macro_index: usize, step_index: usize, cx: &mut Context<Self>) {
        if let Some(draft) = self.macro_drafts.get_mut(macro_index) {
            if step_index < draft.steps.len() {
                draft.steps.remove(step_index);
                cx.notify();
            }
        }
    }

    fn macros_from_drafts(
        &self,
        cx: &Context<Self>,
        original: &[Macro],
    ) -> Result<Vec<Macro>, String> {
        let mut macros = Vec::new();
        for draft in &self.macro_drafts {
            let name = draft.name.read(cx).value().trim().to_string();
            if name.is_empty() {
                continue;
            }
            let mut steps = Vec::new();
            for (si, step) in draft.steps.iter().enumerate() {
                match step.kind {
                    MacroStepKind::TypeCommand => {
                        let command = step.command.read(cx).value().trim().to_string();
                        if command.is_empty() {
                            return Err(format!(
                                "Macro \"{name}\": step {} needs a command",
                                si + 1
                            ));
                        }
                        steps.push(MacroStep::TypeCommand { command });
                    }
                    MacroStepKind::WaitPassword => {
                        let prompt = step.prompt.read(cx).value().trim().to_string();
                        if prompt.is_empty() {
                            return Err(format!(
                                "Macro \"{name}\": step {} needs a prompt",
                                si + 1
                            ));
                        }
                        let entered = step.secret.read(cx).value();
                        let secret = if entered.trim().is_empty() {
                            original
                                .iter()
                                .find(|m| m.name == name)
                                .and_then(|m| m.steps.get(si))
                                .and_then(|s| match s {
                                    MacroStep::WaitPassword { secret, .. } => Some(secret.clone()),
                                    _ => None,
                                })
                                .ok_or_else(|| {
                                    format!(
                                        "Macro \"{name}\": step {} needs a password",
                                        si + 1
                                    )
                                })?
                        } else {
                            SecretString::new(entered)
                        };
                        steps.push(MacroStep::WaitPassword { prompt, secret });
                    }
                }
            }
            macros.push(Macro { name, steps });
        }
        Ok(macros)
    }

    fn select_theme(&mut self, id: ThemeId, cx: &mut Context<Self>) {
        self.selected_theme = id;
        theme::apply_theme(id, cx);
        let mut settings = Settings::load();
        settings.theme = id;
        if !id.is_light() {
            settings.dark_theme = id;
        }
        if let Err(error) = settings.save() {
            self.error = Some(format!("Could not save theme: {error}"));
        } else {
            self.error = None;
        }
        cx.notify();
    }

    fn save_app_settings(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let ui_size = parse_font_size(&self.ui_font_size.read(cx).value(), DEFAULT_UI_FONT_SIZE)?;
        let terminal_size = parse_font_size(
            &self.terminal_font_size.read(cx).value(),
            DEFAULT_TERMINAL_FONT_SIZE,
        )?;
        let ui_weight = parse_font_weight_input(&self.ui_font_weight.read(cx).value())?;
        let terminal_weight =
            parse_font_weight_input(&self.terminal_font_weight.read(cx).value())?;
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
        settings.command_palette_shortcut = self
            .palette_shortcut
            .read(cx)
            .value()
            .trim()
            .to_string();
        settings.palette_actions_enabled = self.palette_enabled.clone();
        settings.theme = self.selected_theme;
        if !self.selected_theme.is_light() {
            settings.dark_theme = self.selected_theme;
        }
        settings
            .save()
            .map_err(|e| format!("Could not save settings: {e}"))?;
        cx.emit(SettingsViewEvent::SettingsSaved);
        Ok(())
    }

    fn save_host_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let host_id = self
            .selected_host_id
            .ok_or_else(|| "Select a host first".to_string())?;
        let Some(mut host) = self
            .vault
            .hosts()
            .iter()
            .find(|h| h.id == host_id)
            .cloned()
        else {
            return Err("Host not found".into());
        };
        let terminal = self.host_terminal_cwd.read(cx).value().trim().to_string();
        let sftp = self.host_sftp_cwd.read(cx).value().trim().to_string();
        host.terminal_cwd = if terminal.is_empty() {
            None
        } else {
            Some(terminal)
        };
        host.sftp_cwd = if sftp.is_empty() {
            None
        } else {
            Some(sftp)
        };
        host.macros = self.macros_from_drafts(cx, &host.macros)?;
        self.vault
            .update_host(host)
            .map_err(|e| format!("Could not update host: {e}"))?;
        self.select_host(host_id, window, cx);
        cx.emit(SettingsViewEvent::HostsChanged);
        Ok(())
    }

    fn install_update(&mut self, cx: &mut Context<Self>) {
        let Some(info) = self.pending_update.clone() else {
            return;
        };
        self.update_state = UpdateUiState::Installing;
        cx.spawn(async move |this, cx| {
            let result = update::install(&info).await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(_) => this.update_state = UpdateUiState::RestartRequired,
                    Err(err) => this.update_state = UpdateUiState::Error(err.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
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
        .map_err(|_| "Font weight must be a number between 400 and 700".to_string())?;
    Ok(match value {
        500 => FontWeightSetting::Medium,
        600 => FontWeightSetting::Semibold,
        700 => FontWeightSetting::Bold,
        _ => FontWeightSetting::Normal,
    })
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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let card_background = cx.theme().background;
        let card_radius = cx.theme().radius_lg;
        let version = env!("CARGO_PKG_VERSION");
        let update_label = match &self.update_state {
            UpdateUiState::Checking => "Checking for updates…".to_string(),
            UpdateUiState::UpToDate => "You are on the latest version.".to_string(),
            UpdateUiState::Available(info) => format!("Update available: {}", info.tag),
            UpdateUiState::Error(msg) => msg.clone(),
            UpdateUiState::Installing => "Downloading and installing…".to_string(),
            UpdateUiState::RestartRequired => {
                "Update installed. Restart Termicrab to use the new version.".to_string()
            }
        };
        let update_btn_enabled = matches!(self.update_state, UpdateUiState::Available(_));

        let secondary = cx.theme().secondary;
        let border = cx.theme().border;
        let foreground = cx.theme().foreground;
        let primary = cx.theme().primary;
        let scroll = self.scroll_handle.clone();
        let active_nav = self.active_nav;
        let ui_weight_hint = font_weight_hint(&self.ui_font_weight.read(cx).value());
        let term_weight_hint = font_weight_hint(&self.terminal_font_weight.read(cx).value());

        let field = |label: &'static str, input: &Entity<InputState>| {
            v_flex()
                .gap(px(4.))
                .child(div().text_xs().text_color(muted).child(label))
                .child(Input::new(input))
        };
        let secret_field = |label: &'static str, input: &Entity<InputState>| {
            v_flex()
                .gap(px(4.))
                .child(div().text_xs().text_color(muted).child(label))
                .child(Input::new(input).mask_toggle())
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child("Encrypted in the vault"),
                )
        };


        let hosts: Vec<Host> = self.vault.hosts().to_vec();
        let host_tabs = hosts.iter().enumerate().map(|(index, host)| {
            let selected = self.selected_host_id == Some(host.id);
            let host_id = host.id;
            let text_color = if selected { foreground } else { muted };
            let mut tab = h_flex()
                .id(("settings-host-tab", index))
                .flex_shrink_0()
                .items_center()
                .px(px(12.))
                .py(px(8.))
                .relative()
                .cursor_pointer()
                .text_sm()
                .text_color(text_color)
                .child(host.name.clone())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select_host(host_id, window, cx);
                }));
            if selected {
                tab = tab.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(px(2.))
                        .bg(primary),
                );
            }
            tab
        });

        let macro_blocks = self.macro_drafts.iter().enumerate().map(|(mi, draft)| {
            let expanded = self.expanded_macro == Some(mi);
            let step_count = draft.steps.len();
            let macro_name = draft.name.read(cx).value();
            let header_label = if macro_name.trim().is_empty() {
                format!("Macro ({step_count} steps)")
            } else {
                format!("{} ({step_count} steps)", macro_name.trim())
            };
            let mut block = v_flex()
                .gap(px(8.))
                .rounded(cx.theme().radius_lg)
                .bg(secondary)
                .child(
                    h_flex()
                        .id(("macro-header", mi))
                        .items_center()
                        .justify_between()
                        .p(px(10.))
                        .cursor_pointer()
                        .child(div().text_sm().child(header_label))
                        .child(
                            Icon::new(if expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .text_color(muted),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_macro(mi, cx);
                        })),
                );
            if expanded {
                let step_rows = draft.steps.iter().enumerate().map(|(si, step)| {
                    let kind_label = match step.kind {
                        MacroStepKind::TypeCommand => "Type command",
                        MacroStepKind::WaitPassword => "Wait for prompt & type secret",
                    };
                    let fields = match step.kind {
                        MacroStepKind::TypeCommand => {
                            field("Command", &step.command).into_any_element()
                        }
                        MacroStepKind::WaitPassword => v_flex()
                            .gap(px(6.))
                            .child(field("Prompt", &step.prompt))
                            .child(secret_field("Secret", &step.secret))
                            .into_any_element(),
                    };
                    h_flex()
                        .id(("macro-step", mi * 1000 + si))
                        .gap(px(10.))
                        .pl(px(12.))
                        .pr(px(8.))
                        .py(px(8.))
                        .rounded(cx.theme().radius)
                        .bg(cx.theme().muted)
                        .items_start()
                        .child(
                            div()
                                .w(px(24.))
                                .h(px(24.))
                                .flex_shrink_0()
                                .rounded_full()
                                .bg(primary.opacity(0.15))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_xs()
                                .text_color(foreground)
                                .child(format!("{}", si + 1)),
                        )
                        .child(
                            div()
                                .id(("macro-step-grip", mi * 1000 + si))
                                .flex_shrink_0()
                                .cursor_grab()
                                .text_color(muted)
                                .child(Icon::new(AssetIconName::GripVertical).size(px(16.))),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(6.))
                                .child(div().text_xs().text_color(muted).child(kind_label))
                                .child(fields)
                                .child(
                                    h_flex().justify_end().child(
                                        Button::new(("rm-step", mi * 1000 + si))
                                            .label("Remove step")
                                            .icon(AssetIconName::Trash)
                                            .danger()
                                            .compact()
                                            .cursor_pointer()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.remove_step(mi, si, cx);
                                            })),
                                    ),
                                ),
                        )
                        .on_drag(
                            MacroStepDrag {
                                macro_index: mi,
                                from: si,
                            },
                            |_, _, _, cx| cx.new(|_| MacroStepDragGhost),
                        )
                        .on_drop(cx.listener(
                            move |this, drag: &MacroStepDrag, _, cx| {
                                if drag.macro_index == mi {
                                    this.move_step(mi, drag.from, si, cx);
                                }
                            },
                        ))
                        .into_any_element()
                });
                block = block
                    .px(px(10.))
                    .pb(px(10.))
                    .child(field("Macro name", &draft.name))
                    .children(step_rows)
                    .child(
                        h_flex()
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
                            )
                            .child(
                                Button::new(("rm-macro", mi))
                                    .label("Remove macro")
                                    .icon(AssetIconName::Trash)
                                    .danger()
                                    .compact()
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.remove_macro(mi, cx);
                                    })),
                            ),
                    );
            }
            block.into_any_element()
        });

        let error = self.error.clone().unwrap_or_default();

        let version_anchor = ScrollAnchor::for_handle(scroll.clone());
        let appearance_anchor = ScrollAnchor::for_handle(scroll.clone());
        let terminal_anchor = ScrollAnchor::for_handle(scroll.clone());
        let palette_anchor = ScrollAnchor::for_handle(scroll.clone());
        let host_anchor = ScrollAnchor::for_handle(scroll.clone());

        let nav_items = SettingsSection::ALL.into_iter().enumerate().map(|(nav_i, item)| {
            let active = item == active_nav;
            let anchor = match item {
                SettingsSection::Version => version_anchor.clone(),
                SettingsSection::Appearance => appearance_anchor.clone(),
                SettingsSection::Terminal => terminal_anchor.clone(),
                SettingsSection::CommandPalette => palette_anchor.clone(),
                SettingsSection::Host => host_anchor.clone(),
            };
            Button::new(("settings-nav", nav_i))
                .label(item.label())
                .compact()
                .w_full()
                .when(active, |b| b.primary())
                .when(!active, |b| b.ghost())
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.scroll_to_section(item, &anchor, window, cx);
                }))
        });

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
        let setting_row =
            |label: &'static str, description: Option<String>, control: gpui_kit::gpui::AnyElement| {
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
                            .anchor_scroll(Some(version_anchor.clone()))
                            .child(section_title("Version", muted)),
                    )
                    .child(setting_row(
                        "Installed version",
                        Some(update_label),
                        h_flex()
                            .gap(px(8.))
                            .items_center()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(muted)
                                    .child(format!("Termicrab {version}")),
                            )
                            .child(
                                Button::new("settings-update")
                                    .label("Update")
                                    .primary()
                                    .compact()
                                    .disabled(!update_btn_enabled)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.install_update(cx);
                                    })),
                            )
                            .into_any_element(),
                    ))
            )
            .child(
                card()
                    .child(
                        div()
                            .id("settings-section-appearance")
                            .anchor_scroll(Some(appearance_anchor.clone()))
                            .child(section_title("Appearance", muted)),
                    )
                    .child(setting_row(
                        "Color theme",
                        Some("Theme used across the app and the terminal.".to_string()),
                        Select::new(&self.theme_select)
                            .w(px(200.))
                            .into_any_element(),
                    ))
                    .child(Separator::horizontal())
                    .child(section_title("Application UI", muted))
                    .child(setting_row(
                        "Font family",
                        Some("Font family for app text.".to_string()),
                        Select::new(&self.ui_font_select)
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
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(
                                "Read-only mode is configured per host in the host dialog \
                                 (Edit host → Read-only).",
                            ),
                    ),
            )
            .child(
                card()
                    .child(
                        div()
                            .id("settings-section-terminal")
                            .anchor_scroll(Some(terminal_anchor.clone()))
                            .child(section_title("Terminal", muted)),
                    )
                    .child(setting_row(
                        "Font family",
                        Some("Font family for terminal text.".to_string()),
                        Select::new(&self.terminal_font_select)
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
                            .id("settings-section-palette")
                            .anchor_scroll(Some(palette_anchor.clone()))
                            .child(section_title("Command palette", muted)),
                    )
                    .child(setting_row(
                        "Open shortcut",
                        Some("Keyboard shortcut, e.g. ctrl-k.".to_string()),
                        Input::new(&self.palette_shortcut)
                            .w(px(200.))
                            .into_any_element(),
                    ))
                    .child(Separator::horizontal())
                    .child(section_title("Enabled actions", muted))
                    .children(
                        PALETTE_ACTION_REGISTRY
                            .iter()
                            .enumerate()
                            .map(|(index, (id, label))| {
                                let enabled =
                                    self.palette_enabled.get(*id).copied().unwrap_or(true);
                                let id_string = (*id).to_string();
                                setting_row(
                                    label,
                                    None,
                                    Switch::new(("palette-action", index))
                                        .checked(enabled)
                                        .on_click(cx.listener(
                                            move |this, checked: &bool, _, cx| {
                                                this.palette_enabled
                                                    .insert(id_string.clone(), *checked);
                                                cx.notify();
                                            },
                                        ))
                                        .into_any_element(),
                                )
                            }),
                    ),
            )
            .child(
                card()
                    .child(
                        div()
                            .id("settings-section-host")
                            .anchor_scroll(Some(host_anchor.clone()))
                            .child(section_title("Host defaults", muted)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(
                                "Terminal and SFTP start paths plus macros are stored in the vault \
                                 for the selected host.",
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .items_end()
                            .gap(px(4.))
                            .border_b_1()
                            .border_color(border)
                            .children(host_tabs),
                    )
                    .child(setting_row(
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
                    .child(Separator::horizontal())
                    .child(setting_row(
                        "Default SFTP path",
                        Some("Directory opened when the SFTP tab starts.".to_string()),
                        Input::new(&self.host_sftp_cwd)
                            .w(px(240.))
                            .into_any_element(),
                    ))
                    .child(Separator::horizontal())
                    .child(
                        v_flex()
                            .gap(px(8.))
                            .child(
                                h_flex()
                                    .justify_between()
                                    .items_center()
                                    .child(div().text_xs().text_color(muted).child("Macros"))
                                    .child(
                                        Button::new("add-macro")
                                            .label("Add macro")
                                            .icon(IconName::Plus)
                                            .compact()
                                            .ghost()
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.add_macro(window, cx);
                                            })),
                                    ),
                            )
                            .children(macro_blocks),
                    )
                    .child(
                        Button::new("save-host-settings")
                            .label("Save host settings")
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, window, cx| {
                                match this.save_host_settings(window, cx) {
                                    Ok(()) => this.error = None,
                                    Err(message) => this.error = Some(message),
                                }
                                cx.notify();
                            })),
                    ),
            );

        v_flex()
            .id("settings-view")
            .debug_selector(|| "#settings-view".to_string())
            .size_full()
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .overflow_hidden()
            .track_focus(&self.focus)
            .key_context("Settings")
            .on_action(cx.listener(|_, _: &Escape, _, cx| {
                cx.emit(SettingsViewEvent::Close);
            }))
            .child(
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
                            .child(Icon::new(IconName::Settings2))
                            .child(div().text_sm().font_weight(gpui_kit::gpui::FontWeight::SEMIBOLD).child("Settings")),
                    )
                    .child(
                        Button::new("settings-close-header")
                            .icon(IconName::Close)
                            .ghost()
                            .compact()
                            .cursor_pointer()
                            .tooltip("Close")
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(SettingsViewEvent::Close);
                            })),
                    ),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .child(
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
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .right_0()
                                    .bottom_0()
                                    .child(
                                        Scrollbar::vertical(&self.scroll_handle)
                                            .mode(ScrollbarMode::Scrolling),
                                    ),
                            ),
                    )
                    .child(
                        v_flex()
                            .w(px(180.))
                            .flex_shrink_0()
                            .p(px(12.))
                            .gap(px(4.))
                            .border_l_1()
                            .border_color(cx.theme().border)
                            .children(nav_items),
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
                            .gap(px(8.))
                            .justify_end()
                            .child(
                                Button::new("settings-close")
                                    .label("Close")
                                    .ghost()
                                    .cursor_pointer()
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        cx.emit(SettingsViewEvent::Close);
                                    })),
                            )
                            .child(
                                Button::new("settings-save")
                                    .label("Save app settings")
                                    .primary()
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        match this.save_app_settings(cx) {
                                            Ok(()) => this.error = None,
                                            Err(message) => this.error = Some(message),
                                        }
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
    }
}