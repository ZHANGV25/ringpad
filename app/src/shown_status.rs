//! The audio status people see.

use std::sync::PoisonError;

use crate::dto::ShownStatus;
use crate::runtime::AppState;

/// Brings the status up to date with the audio and has `tell` pass on a change. The audio is asked
/// in here, and what was shown last is only ever changed in here: whoever calls last finds the
/// newest status, however long ago the restart was that it calls about.
pub fn show_status(state: &AppState, tell: impl FnOnce(&ShownStatus)) {
    let mut shown = state.status.lock().unwrap_or_else(PoisonError::into_inner);
    // During a restart there is none, and the one from before it is still the right one to show.
    let Some(status) = state.runtime.audio_status() else {
        return;
    };
    if shown.status == status {
        return;
    }
    log::info!("audio status: {status:?}");
    *shown = ShownStatus {
        number: shown.number + 1,
        status,
    };
    tell(&shown);
}

/// Starts the audio again where that is due, and shows how it is doing. For a timer.
pub fn tick_status(state: &AppState, tell: impl FnOnce(&ShownStatus)) {
    let (runtime, settings, paths) = (&state.runtime, &state.settings, &state.paths);
    if runtime.retry_audio(settings, paths).is_none() {
        runtime.rebind_closed_app(settings, paths);
    }
    show_status(state, tell);
}
