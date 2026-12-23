//! Root view: lock screen until the vault is unlocked, then the workspace.

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::gpui::prelude::*;
use gpui_kit::gpui::{Context, Entity, Render, Window, div};

use crate::keystore;
use crate::secret::SecretString;
use crate::vault::Vault;

use super::terminal_view::{TerminalCtrlW, TerminalTab, TerminalTabPrev};
use super::{
    unlock::UnlockEvent,
    workspace::{WorkspaceEvent, WorkspaceView},
    UnlockView,
};

gpui_kit::gpui::actions!(termicrab, [ToggleInspector]);

/// Password of the throwaway vault that `TERMICRAB_SKIP_UNLOCK=1` creates on a
/// machine that has no vault yet.
const DEV_PASSWORD: &str = "dev";

enum AppState {
    Locked(Entity<UnlockView>),
    Unlocked(Entity<WorkspaceView>),
}

/// What startup should do. It only decides, so it can be unit-tested without
/// creating or decrypting a real vault; `RootView::new` carries the plan out.
#[derive(Debug, PartialEq)]
enum Startup {
    /// No vault yet and the developer asked for the lock screen to be skipped.
    CreateDevVault,
    /// A vault exists and the OS credential store remembered its password.
    UnlockWith(SecretString),
    /// Ask for the master password.
    Locked,
}

fn startup_plan(
    skip_requested: bool,
    vault_exists: bool,
    remembered_password: Option<String>,
) -> Startup {
    if !vault_exists {
        return if skip_requested {
            Startup::CreateDevVault
        } else {
            Startup::Locked
        };
    }
    match remembered_password {
        Some(password) => Startup::UnlockWith(SecretString::new(password)),
        None => Startup::Locked,
    }
}

/// `TERMICRAB_SKIP_UNLOCK=1` (or `true`) is a development aid: run the app
/// against a fresh vault without typing a password.
fn skip_unlock_requested() -> bool {
    std::env::var("TERMICRAB_SKIP_UNLOCK")
        .map(|value| matches!(value.trim(), "1") || value.trim().eq_ignore_ascii_case("true"))
        .unwrap_or(false)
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

        // Tab normally walks the focus ring (bound by gpui-base's Root), but a
        // focused terminal needs it for shell completion. A binding in the
        // deeper "Terminal" context wins over Root's.
        cx.bind_keys([
            gpui_kit::gpui::KeyBinding::new("tab", TerminalTab, Some("Terminal")),
            gpui_kit::gpui::KeyBinding::new("shift-tab", TerminalTabPrev, Some("Terminal")),
            gpui_kit::gpui::KeyBinding::new("ctrl-w", TerminalCtrlW, Some("Terminal")),
        ]);

        let vault_exists = Vault::exists();
        // A missing Secret Service daemon must not keep the app from showing
        // the lock screen, so a failed lookup just means "nothing remembered".
        let remembered = if vault_exists {
            keystore::load().ok().flatten()
        } else {
            None
        };

        match startup_plan(skip_unlock_requested(), vault_exists, remembered) {
            Startup::CreateDevVault => match Vault::create(DEV_PASSWORD) {
                Ok(vault) => {
                    log::warn!(
                        "TERMICRAB_SKIP_UNLOCK: created a development vault with password {DEV_PASSWORD:?}"
                    );
                    return Self::unlocked(vault, window, cx);
                }
                Err(err) => {
                    window.push_notification(
                        Notification::error(format!("Could not create dev vault: {err}"))
                            .title("TERMICRAB_SKIP_UNLOCK"),
                        cx,
                    );
                }
            },
            Startup::UnlockWith(password) => match Vault::unlock(&password) {
                Ok(vault) => return Self::unlocked(vault, window, cx),
                Err(_) => {
                    // The stored password no longer opens the vault (it was
                    // changed elsewhere). Drop it so the next launch does not
                    // retry it, and say why the lock screen appeared.
                    let _ = keystore::clear();
                    window.push_notification(
                        Notification::warning("Enter your password again to unlock.")
                            .title("Saved password is no longer valid")
                            .id1::<RootView>("stale-remembered-password"),
                        cx,
                    );
                }
            },
            Startup::Locked => {}
        }

        Self {
            state: Self::locked_state(window, cx),
        }
    }

    fn unlocked(vault: Vault, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            state: Self::workspace_state(&vault, window, cx),
        }
    }

    fn workspace_state(vault: &Vault, window: &mut Window, cx: &mut Context<Self>) -> AppState {
        let workspace = cx.new(|cx| WorkspaceView::new(vault.clone(), window, cx));
        cx.subscribe_in(&workspace, window, |this, _, event, window, cx| {
            let WorkspaceEvent::LockRequested = event;
            // Logging out forgets the remembered password, so auto-unlock only
            // comes back once the user ticks "Remember password" again.
            let _ = keystore::clear();
            this.state = Self::locked_state(window, cx);
            cx.notify();
        })
        .detach();
        AppState::Unlocked(workspace)
    }

    fn locked_state(window: &mut Window, cx: &mut Context<Self>) -> AppState {
        let unlock = cx.new(|cx| UnlockView::new(window, cx));
        cx.subscribe_in(&unlock, window, |this, _, event, window, cx| {
            let UnlockEvent::Unlocked(vault) = event;
            this.state = Self::workspace_state(vault, window, cx);
            cx.notify();
        })
        .detach();
        AppState::Locked(unlock)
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

#[cfg(test)]
mod tests {
    use super::{Startup, startup_plan};
    use crate::secret::SecretString;

    #[test]
    fn skip_unlock_creates_a_development_vault_when_none_exists() {
        assert_eq!(startup_plan(true, false, None), Startup::CreateDevVault);
    }

    #[test]
    fn skip_unlock_still_asks_when_a_vault_exists() {
        assert_eq!(startup_plan(true, true, None), Startup::Locked);
    }

    #[test]
    fn a_remembered_password_unlocks_the_existing_vault() {
        assert_eq!(
            startup_plan(false, true, Some("hunter2".into())),
            Startup::UnlockWith(SecretString::new("hunter2"))
        );
    }

    #[test]
    fn without_a_remembered_password_the_lock_screen_shows() {
        assert_eq!(startup_plan(false, true, None), Startup::Locked);
        assert_eq!(startup_plan(false, false, None), Startup::Locked);
    }
}
