//! Root view: lock screen until the vault is unlocked, then the workspace.

use gpui_kit::gpui::prelude::*;
use gpui_kit::gpui::{Context, Entity, Render, Window, div};

use super::{unlock::UnlockEvent, workspace::WorkspaceView, UnlockView};

gpui_kit::gpui::actions!(termicrab, [ToggleInspector]);

enum AppState {
    Locked(Entity<UnlockView>),
    Unlocked(Entity<WorkspaceView>),
}

pub struct RootView {
    state: AppState,
}

impl RootView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // F12 toggles GPUI's inspector in debug builds (release has no
        // inspector code compiled in, so the binding is debug-only).
        #[cfg(debug_assertions)]
        cx.bind_keys([gpui_kit::gpui::KeyBinding::new(
            "f12",
            ToggleInspector,
            None,
        )]);

        let unlock = cx.new(|cx| UnlockView::new(window, cx));
        cx.subscribe_in(&unlock, window, |this, _, event, window, cx| {
            let UnlockEvent::Unlocked(vault) = event;
            let workspace = cx.new(|cx| WorkspaceView::new(vault.clone(), window, cx));
            this.state = AppState::Unlocked(workspace);
            cx.notify();
        })
        .detach();
        Self {
            state: AppState::Locked(unlock),
        }
    }
}

impl Render for RootView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl gpui_kit::gpui::IntoElement {
        let root = div().size_full().child(match &self.state {
            AppState::Locked(view) => div().size_full().child(view.clone()),
            AppState::Unlocked(view) => div().size_full().child(view.clone()),
        });
        #[cfg(debug_assertions)]
        let root = root.on_action(|_: &ToggleInspector, window, cx| window.toggle_inspector(cx));
        root
    }
}
