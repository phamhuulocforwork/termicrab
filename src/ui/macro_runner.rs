//! Execute host macros against an active terminal PTY.

use std::time::{Duration, Instant};

use gpui_kit::gpui::{AsyncApp, WeakEntity};

use crate::host::MacroStep;

use super::terminal_view::TerminalView;

const PASSWORD_WAIT_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Debug)]
pub enum MacroRunError {
    TerminalGone,
    PasswordPromptTimeout { prompt: String },
}

impl std::fmt::Display for MacroRunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TerminalGone => write!(f, "terminal closed"),
            Self::PasswordPromptTimeout { prompt } => {
                write!(f, "timed out waiting for prompt ({prompt})")
            }
        }
    }
}

/// Run macro steps on the active terminal. Secrets are written to the PTY only.
pub async fn run_macro(
    terminal: WeakEntity<TerminalView>,
    steps: Vec<MacroStep>,
    cx: &mut AsyncApp,
) -> Result<(), MacroRunError> {
    for step in steps {
        match step {
            MacroStep::TypeCommand { command } => {
                let mut bytes = command.into_bytes();
                bytes.push(b'\n');
                if terminal
                    .update(cx, |term, cx| term.write_to_pty(bytes, cx))
                    .is_err()
                {
                    return Err(MacroRunError::TerminalGone);
                }
            }
            MacroStep::WaitPassword { prompt, secret } => {
                let deadline = Instant::now() + PASSWORD_WAIT_TIMEOUT;
                loop {
                    let found = terminal
                        .update(cx, |term, _| term.screen_contains(&prompt))
                        .unwrap_or(false);
                    if found {
                        break;
                    }
                    if Instant::now() >= deadline {
                        return Err(MacroRunError::PasswordPromptTimeout { prompt });
                    }
                    tokio::time::sleep(POLL_INTERVAL).await;
                }
                let mut bytes = secret.as_bytes().to_vec();
                bytes.push(b'\n');
                if terminal
                    .update(cx, |term, cx| term.write_to_pty(bytes, cx))
                    .is_err()
                {
                    return Err(MacroRunError::TerminalGone);
                }
            }
        }
    }
    Ok(())
}