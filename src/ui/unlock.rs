use crate::keystore;
use crate::secret::SecretString;
use crate::vault::Vault;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme, v_flex};
use gpui_kit::gpui::*;
use gpui_kit::gpui::prelude::*;

pub enum UnlockEvent {
    Unlocked(Vault),
}

pub struct UnlockView {
    password_input: Entity<InputState>,
    error: Option<String>,
    vault_exists: bool,
    /// Mirrors the "remember password" checkbox: the owner writes the value
    /// the checkbox asked for, then repaints.
    remember: bool,
}

impl UnlockView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let password_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Master password")
                .masked(true)
        });

        cx.subscribe_in(&password_input, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.submit(window, cx);
            }
        })
        .detach();

        Self {
            password_input,
            error: None,
            vault_exists: Vault::exists(),
            remember: false,
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let password = SecretString::new(self.password_input.read(cx).value().to_string());

        if password.is_empty() {
            self.error = Some("Enter a master password".into());
            cx.notify();
            return;
        }

        let result = if self.vault_exists {
            Vault::unlock(&password)
        } else {
            Vault::create(&password)
        };

        match result {
            Ok(vault) => {
                self.error = None;
                self.remember_password(&password, window, cx);
                cx.emit(UnlockEvent::Unlocked(vault));
            }
            Err(e) => {
                // AES-GCM's auth check means a wrong password lands here
                // reliably -- see vault/crypto.rs -- so this message is
                // accurate, not a generic catch-all.
                self.error = Some(e.to_string());
                cx.notify();
            }
        }
    }

    /// Applies the checkbox to the OS credential store. Failing is fine: the
    /// vault is already unlocked, so this only costs the user a password entry
    /// on the next launch -- which the toast says out loud.
    fn remember_password(
        &mut self,
        password: &SecretString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = if self.remember {
            keystore::save(password)
        } else {
            keystore::clear()
        };
        if let Err(err) = result {
            window.push_notification(
                Notification::warning(format!("Could not save password: {err}"))
                    .title("Remember password"),
                cx,
            );
        }
    }
}

impl EventEmitter<UnlockEvent> for UnlockView {}

impl Render for UnlockView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = if self.vault_exists {
            "Unlock vault"
        } else {
            "Create a new vault"
        };
        let label = if self.vault_exists {
            "Unlock"
        } else {
            "Create vault"
        };
        let hint = if self.vault_exists {
            "Enter the master password to decrypt your hosts."
        } else {
            "This password encrypts the host list on disk. It cannot be recovered."
        };

        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                v_flex()
                    .w(px(360.))
                    .gap_3()
                    .p(px(16.))
                    .bg(cx.theme().popover)
                    .border_1()
                    .border_color(cx.theme().border)
                    .rounded(cx.theme().radius_lg)
                    .child(div().text_xl().child(title))
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(hint),
                    )
                    .child(Input::new(&self.password_input))
                    .child(
                        Checkbox::new("remember-password")
                            .label("Remember password")
                            .checked(self.remember)
                            .on_change(cx.listener(
                                |this: &mut Self, checked: &bool, _window, cx| {
                                    this.remember = *checked;
                                    cx.notify();
                                },
                            )),
                    )
                    .when_some(self.error.clone(), |this, err| {
                        this.child(div().text_sm().text_color(cx.theme().danger).child(err))
                    })
                    .child(
                        Button::new("unlock-btn")
                            .label(label)
                            .primary().cursor_pointer()
                            .w_full()
                            .on_click(cx.listener(|this, _event, window, cx| {
                                this.submit(window, cx);
                            })),
                    ),
            )
    }
}
