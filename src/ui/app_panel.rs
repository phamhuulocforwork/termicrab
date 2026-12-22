//! Dock panels wrapping the workspace tab views.

use std::rc::Rc;

use gpui_kit::component::dock::{BasePanel, Panel, PanelEvent, PanelId};
use gpui_kit::component::{Icon, IconName, h_flex};
use gpui_kit::gpui::prelude::*;
use gpui_kit::gpui::{
    App, Context, Entity, EntityId, EventEmitter, FocusHandle, Focusable, Render, SharedString,
    Window, div, px, rgb,
};
use uuid::Uuid;

use super::editor_view::EditorView;
use super::json_view::JsonView;
use super::settings_view::SettingsView;
use super::sftp_view::SftpView;
use super::terminal_view::TerminalView;

/// What a tab was opened for. Kept per panel so a reconnect can restore the
/// terminal/SFTP tabs of a host and skip the rest.
#[derive(Clone, Debug)]
pub enum TabRequest {
    Terminal,
    Sftp(String),
    /// A preview tab; it is not reopened after a reconnect (it is just a file
    /// view).
    File,
    /// The settings tab; not reopened after a reconnect.
    Settings,
}

/// The workspace's tab payloads, one variant per tab kind.
#[derive(Clone)]
pub enum AppPanelView {
    Terminal(Entity<TerminalView>),
    Sftp(Entity<SftpView>),
    /// A preview opened from the SFTP browser as a full tab.
    File(Entity<EditorView>),
    Json(Entity<JsonView>),
    /// The settings panel opened as a full tab instead of the popup.
    Settings(Entity<SettingsView>),
}

impl AppPanelView {
    fn panel_name(&self) -> &'static str {
        match self {
            Self::Terminal(_) => "termicrab.terminal",
            Self::Sftp(_) => "termicrab.sftp",
            Self::File(_) => "termicrab.editor",
            Self::Json(_) => "termicrab.json",
            Self::Settings(_) => "termicrab.settings",
        }
    }

    fn entity_id(&self) -> EntityId {
        match self {
            Self::Terminal(view) => view.entity_id(),
            Self::Sftp(view) => view.entity_id(),
            Self::File(view) => view.entity_id(),
            Self::Json(view) => view.entity_id(),
            Self::Settings(view) => view.entity_id(),
        }
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self {
            Self::Terminal(view) => view.read(cx).pane_focus(),
            Self::Sftp(view) => view.read(cx).pane_focus(),
            Self::File(view) => view.read(cx).pane_focus(),
            Self::Json(view) => view.read(cx).pane_focus(),
            Self::Settings(view) => view.read(cx).pane_focus(),
        }
    }
}

/// Called after the dock removed the panel, once the outer update is over.
pub type PanelRemoved = Rc<dyn Fn(PanelId, &mut App)>;

/// One dock panel: a thin adapter that makes an existing tab view satisfy the
/// dock's `Panel` traits.
pub struct AppPanel {
    host_id: Uuid,
    request: TabRequest,
    title: SharedString,
    /// First host tag badge color (`0xRRGGBB`), if any.
    accent_rgb: Option<u32>,
    view: AppPanelView,
    /// The inner view's focus handle, cached at construction: the dock and the
    /// workspace ask for it at any time, including while that view is being
    /// updated, when reading the view entity would panic.
    focus: FocusHandle,
    on_removed: Option<PanelRemoved>,
    /// Resources (PTY channel, settings autosave) already released.
    released: bool,
}

impl AppPanel {
    pub fn new(
        host_id: Uuid,
        request: TabRequest,
        title: impl Into<SharedString>,
        accent_rgb: Option<u32>,
        view: AppPanelView,
        on_removed: Option<PanelRemoved>,
        cx: &App,
    ) -> Self {
        let focus = view.focus_handle(cx);
        Self {
            host_id,
            request,
            title: title.into(),
            accent_rgb,
            view,
            focus,
            on_removed,
            released: false,
        }
    }

    pub fn host_id(&self) -> Uuid {
        self.host_id
    }

    pub fn request(&self) -> &TabRequest {
        &self.request
    }

    pub fn view(&self) -> &AppPanelView {
        &self.view
    }

    /// The wrapped view's entity id, used to find this panel from view events.
    pub fn view_entity_id(&self) -> EntityId {
        self.view.entity_id()
    }

    /// The SFTP browser's current directory, when this panel is one.
    pub fn sftp_path(&self, cx: &App) -> Option<String> {
        match &self.view {
            AppPanelView::Sftp(view) => Some(view.read(cx).current_path()),
            _ => None,
        }
    }

    /// Release what the wrapped view holds: the SSH channel for a terminal,
    /// the autosave flush for settings. Returns false when the view must stay
    /// open (settings could not be saved).
    pub fn release(&mut self, cx: &mut Context<Self>) -> bool {
        if self.released {
            return true;
        }
        let released = match &self.view {
            AppPanelView::Terminal(view) => {
                view.update(cx, |view, cx| view.close_pty(cx));
                true
            }
            AppPanelView::Settings(view) => view.update(cx, |view, cx| view.prepare_dismiss(cx)),
            _ => true,
        };
        self.released = released;
        released
    }

    /// The tab label: the title, or an ellipsis when it is empty.
    fn title_label(&self) -> SharedString {
        if self.title.is_empty() {
            SharedString::from("…")
        } else {
            self.title.clone()
        }
    }

    fn icon(&self) -> Icon {        match &self.view {
            AppPanelView::Terminal(_) => Icon::new(IconName::SquareTerminal),
            AppPanelView::Sftp(_) => Icon::new(IconName::Folder),
            AppPanelView::File(_) => Icon::new(IconName::FileText),
            AppPanelView::Json(_) => {
                Icon::default().data(include_bytes!("../../assets/icons/braces.svg"))
            }
            AppPanelView::Settings(_) => Icon::new(IconName::Settings),
        }
    }
}

impl BasePanel for AppPanel {
    fn panel_name(&self) -> &'static str {
        self.view.panel_name()
    }

    fn closable(&self, _: &App) -> bool {
        true
    }

    fn on_removed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The dock cannot veto a close, so release best-effort here.
        self.release(cx);
        let Some(callback) = self.on_removed.clone() else {
            return;
        };
        let panel_id = PanelId::from(cx.entity_id());
        // The dock closes panels from inside its own update; calling back into
        // the workspace synchronously would re-enter it. Defer to after the
        // outer update unwinds.
        cx.defer_in(window, move |_panel, _window, cx| {
            callback(panel_id, cx);
        });
    }
}

impl Panel for AppPanel {
    fn title(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> impl gpui_kit::gpui::IntoElement {
        let mut title = h_flex()
            .debug_selector(|| "#app-panel-title".to_string())
            .h_full()
            .w_full()
            .items_center()
            .gap(px(6.))
            .child(self.icon());
        if let Some(accent) = self.accent_rgb {
            // The host's tag colour as a bottom border, like the old tab strip.
            title = title.border_b_2().border_color(rgb(accent));
        }
        let label = self.title_label();
        title.child(label)
    }
}

impl EventEmitter<PanelEvent> for AppPanel {}

impl Focusable for AppPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for AppPanel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui_kit::gpui::IntoElement {
        match &self.view {
            AppPanelView::Terminal(view) => div().size_full().child(view.clone()),
            AppPanelView::Sftp(view) => div().size_full().child(view.clone()),
            AppPanelView::File(view) => div().size_full().child(view.clone()),
            AppPanelView::Json(view) => div().size_full().child(view.clone()),
            AppPanelView::Settings(view) => div().size_full().child(view.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::TerminalEngine;
    use crate::ui::terminal_view::TerminalView;
    use gpui_kit::gpui::{AppContext, Entity, Focusable, TestAppContext};
    use uuid::Uuid;

    fn terminal_panel(
        cx: &mut TestAppContext,
        title: &str,
    ) -> (Entity<AppPanel>, Entity<TerminalView>) {
        cx.update(|cx| {
            let view = cx.new(|cx| TerminalView::new(TerminalEngine::new(80, 24), cx));
            let panel = cx.new(|cx| {
                AppPanel::new(
                    Uuid::nil(),
                    TabRequest::Terminal,
                    title,
                    None,
                    AppPanelView::Terminal(view.clone()),
                    None,
                    cx,
                )
            });
            (panel, view)
        })
    }

    #[test]
    fn empty_titles_fall_back_to_an_ellipsis() {
        let mut cx = TestAppContext::single();
        let (panel, _) = terminal_panel(&mut cx, "");
        cx.update(|cx| {
            assert_eq!(panel.read(cx).title_label().as_ref(), "…");
        });
    }

    #[test]
    fn panel_names_identify_the_view_kind() {
        let mut cx = TestAppContext::single();
        let (panel, _) = terminal_panel(&mut cx, "host");
        cx.update(|cx| {
            assert_eq!(panel.read(cx).panel_name(), "termicrab.terminal");
        });
    }

    #[test]
    fn focus_handle_delegates_to_the_inner_view() {
        let mut cx = TestAppContext::single();
        let (panel, view) = terminal_panel(&mut cx, "host");
        cx.update(|cx| {
            assert_eq!(panel.read(cx).focus_handle(cx), view.read(cx).pane_focus());
        });
    }
}
