//! Shared update-check state (startup + settings Version section).

use gpui_kit::gpui::prelude::*;
use gpui_kit::gpui::{App, Context, Entity, EventEmitter, Global};
use gpui_kit::ReadGlobal;

use crate::update::{self, UpdateError, UpdateInfo};

pub struct UpdateStatusChanged;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateUiState {
    Checking,
    UpToDate,
    Available(UpdateInfo),
    Error(String),
    Installing,
    RestartRequired,
}

struct UpdateStatusGlobal(Entity<UpdateStatus>);

impl Global for UpdateStatusGlobal {}

pub struct UpdateStatus {
    state: UpdateUiState,
}

impl EventEmitter<UpdateStatusChanged> for UpdateStatus {}

impl UpdateStatus {
    pub fn state(&self) -> &UpdateUiState {
        &self.state
    }

    fn set_from_check(&mut self, result: Result<Option<UpdateInfo>, UpdateError>, cx: &mut Context<Self>) {
        self.state = match result {
            Ok(Some(info)) => UpdateUiState::Available(info),
            Ok(None) => UpdateUiState::UpToDate,
            Err(UpdateError::Unsupported) => {
                UpdateUiState::Error("Self-update is only supported on Linux".into())
            }
            Err(err) => UpdateUiState::Error(err.to_string()),
        };
        cx.notify();
        cx.emit(UpdateStatusChanged);
    }

    fn spawn_check(&mut self, cx: &mut Context<Self>) {
        self.state = UpdateUiState::Checking;
        cx.notify();
        cx.emit(UpdateStatusChanged);
        cx.spawn(async move |this, cx| {
            let result = update::check().await;
            let _ = this.update(cx, |this, cx| this.set_from_check(result, cx));
        })
        .detach();
    }
}

/// Register the global entity and start the startup version check.
pub fn init(cx: &mut App) {
    if cx.has_global::<UpdateStatusGlobal>() {
        return;
    }
    let entity = cx.new(|_| UpdateStatus {
        state: UpdateUiState::Checking,
    });
    let handle = entity.clone();
    cx.set_global(UpdateStatusGlobal(entity));
    handle.update(cx, |status, cx| status.spawn_check(cx));
}

pub fn entity(cx: &App) -> Entity<UpdateStatus> {
    UpdateStatusGlobal::global(cx).0.clone()
}

/// Retry when the last check failed (e.g. user opened settings after a network blip).
pub fn recheck_if_failed(cx: &mut App) {
    let handle = entity(cx);
    handle.update(cx, |status, cx| {
        if matches!(status.state, UpdateUiState::Error(_)) {
            status.spawn_check(cx);
        }
    });
}

/// Test hook: force a state and notify, without a real check or download.
#[cfg(test)]
pub(crate) fn force_state(state: UpdateUiState, cx: &mut App) {
    let handle = entity(cx);
    handle.update(cx, |status, cx| {
        status.state = state;
        cx.notify();
        cx.emit(UpdateStatusChanged);
    });
}

pub fn install(cx: &mut App) {
    let handle = entity(cx);
    let info = match handle.read(cx).state().clone() {
        UpdateUiState::Available(info) => info,
        _ => return,
    };
    handle.update(cx, |status, cx| {
        status.state = UpdateUiState::Installing;
        cx.notify();
        cx.emit(UpdateStatusChanged);
        cx.spawn(async move |this, cx| {
            let result = update::install(&info).await;
            let _ = this.update(cx, |status, cx| {
                status.state = match result {
                    Ok(_) => UpdateUiState::RestartRequired,
                    Err(err) => UpdateUiState::Error(err.to_string()),
                };
                cx.notify();
                cx.emit(UpdateStatusChanged);
            });
        })
        .detach();
    });
}