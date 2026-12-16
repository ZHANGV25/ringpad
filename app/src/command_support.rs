//! Shared support for commands, hotkeys, tray, and pump.

use std::sync::atomic::Ordering;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::{AppHandle, Emitter};

use crate::dto::{
    self, ClipInfo, PadInfo, Playback, ShownClip, ShownDevices, ShownPads, ShownPlayback,
    ShownStatus, ShownTalk, TalkState,
};
use crate::runtime::AppState;
use crate::settings;
use crate::shown_status::show_status;

/// Small event payload for error messages.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorPayload {
    /// Error message.
    pub message: String,
}

/// Small event payload for key capture.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyCapturedPayload {
    /// Captured key name.
    pub key: String,
}

/// Small event payload for live history peaks.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LivePayload {
    /// Rolling peaks.
    pub peaks: Vec<f32>,
}

/// Emits current playback. Read and sent in one go, as the pads are.
pub fn emit_playback(app: &AppHandle, state: &AppState) {
    if let Ok(session) = state.runtime.session.lock() {
        emit(app, "playback", shown_playback(state, &session));
    }
}

/// Playback as it is now, numbered for the window (see [`crate::readings`]).
pub fn read_playback(state: &AppState) -> Result<ShownPlayback, String> {
    let session = state.runtime.session.lock().map_err(lock_error)?;
    Ok(shown_playback(state, &session))
}

fn shown_playback(state: &AppState, session: &ringpad_core::actions::Session) -> ShownPlayback {
    state.readings.playback(playback_from_session(session))
}

/// Tells the window about the talk state, numbered (see [`crate::readings`]). Call it while the talk
/// controller is still locked, so a later state has the higher number. The mic itself does not wait
/// for this.
pub fn emit_talk(app: &AppHandle, state: &AppState, talk: TalkState) {
    emit(app, "talk", state.readings.talk(talk));
}

/// The talk state as it is now, numbered for a window that asks (see [`crate::readings`]).
pub fn read_talk(state: &AppState) -> Result<ShownTalk, String> {
    let mut talk = state.talk.lock().map_err(lock_error)?;
    Ok(state.readings.talk(talk.told()))
}

/// Keeps a clip just grabbed as the last one, numbered for the window in the same turn (see
/// [`crate::readings`]), so of two grabs the one kept last is the one the window keeps.
pub fn keep_clip(state: &AppState, clip: ClipInfo) -> Result<ShownClip, String> {
    let mut last = state.last_clip.lock().map_err(lock_error)?;
    *last = Some(clip.clone());
    Ok(state.readings.clip(Some(clip)))
}

/// The last clip as it is now, numbered for the window (see [`crate::readings`]).
pub fn read_clip(state: &AppState) -> Result<ShownClip, String> {
    let last = state.last_clip.lock().map_err(lock_error)?;
    Ok(state.readings.clip(last.clone()))
}

/// Emits an error event.
pub fn emit_error(app: &AppHandle, message: impl Into<String>) {
    emit(
        app,
        "error",
        ErrorPayload {
            message: message.into(),
        },
    );
}

/// Builds playback from a session.
#[must_use]
pub fn playback_from_session(session: &ringpad_core::actions::Session) -> Playback {
    let sending = session.handle.sending();
    // The send player holds the clip or a pad that plays alone; other pads play on voices.
    let player = session.handle.send_player_playing();
    let alone = session
        .playing_pad
        .filter(|_| player)
        .and_then(|slot| slot.checked_sub(1));
    let pads_playing: [bool; crate::pads_store::PAD_COUNT] = std::array::from_fn(|slot| {
        // A voice counts once the audio thread reports sound, so nothing shows as playing while
        // audio is stopped.
        alone == Some(slot) || (sending && session.handle.pad_voice_playing(slot + 1))
    });
    Playback {
        sending,
        previewing: session.handle.previewing(),
        save_armed: session.arm.is_armed(now_seconds()),
        // With the clip on the send player `pad` stays empty, so the UI shows the clip on air.
        pad: alone.or_else(|| {
            (!player)
                .then(|| pads_playing.iter().position(|playing| *playing))
                .flatten()
        }),
        pads_playing,
    }
}

/// Finishes saving the clip to a pad (one-based): puts back what belongs to the pad and not to its
/// sound, and writes it to disk. Call it under the same session lock as the save, so nothing else
/// writes the bare new pad to disk in between.
///
/// A name the person typed stays. Any other goes with the old sound: a clip has no name of its own,
/// so the pad is called what it would be if it had been empty.
pub fn finish_saved_pad(
    state: &AppState,
    session: &mut ringpad_core::actions::Session,
    slot: usize,
) -> Result<(), String> {
    {
        let mut store = state.pads_store.lock().map_err(lock_error)?;
        store.set_filled_defaults(slot, "");
        store.apply_to_bank(&mut session.pads);
    }
    save_pad_metadata(state, &session.pads)
}

/// Gives a filled pad the name the person typed.
pub fn rename_pad(
    state: &AppState,
    session: &mut ringpad_core::actions::Session,
    slot: usize,
    name: &str,
) -> Result<(), String> {
    if session.pads.get(slot).map_err(string_error)?.is_none() {
        return Ok(());
    }
    {
        let mut store = state.pads_store.lock().map_err(lock_error)?;
        store.set_typed_name(slot, name);
        store.apply_to_bank(&mut session.pads);
    }
    save_pad_metadata(state, &session.pads)
}

/// Persists filled core pad metadata.
pub fn save_pad_metadata(
    state: &AppState,
    bank: &ringpad_core::pads::PadBank,
) -> Result<(), String> {
    let mut store = state.pads_store.lock().map_err(lock_error)?;
    for pad in bank.filled() {
        if let Some(metadata) = store.get_mut(pad.number) {
            metadata.name = pad.name;
            metadata.volume = pad.volume;
            metadata.hotkey = pad.hotkey;
            metadata.play_mode = pad.mode.into();
            metadata.mute_mic = pad.mute_mic;
        }
    }
    store.save(&state.paths.pads_json).map_err(string_error)
}

/// Emits the pads array. Commands run side by side, so it is read and sent in one go: the last one
/// sent is then always the newest.
pub fn emit_pads(app: &AppHandle, state: &AppState) -> Result<(), String> {
    let session = state.runtime.session.lock().map_err(lock_error)?;
    emit(app, "pads", shown_pads(state, &session)?);
    Ok(())
}

/// The pads as they are now, numbered for the window (see [`crate::readings`]).
pub fn read_pads(state: &AppState) -> Result<ShownPads, String> {
    let session = state.runtime.session.lock().map_err(lock_error)?;
    shown_pads(state, &session)
}

fn shown_pads(
    state: &AppState,
    session: &ringpad_core::actions::Session,
) -> Result<ShownPads, String> {
    let store = state.pads_store.lock().map_err(lock_error)?;
    let pads = dto::pads_info(&session.pads, &store, session.handle.rate());
    Ok(state.readings.pads(pads))
}

/// Returns one filled pad.
pub fn pad_by_slot(state: &AppState, slot: usize) -> Result<PadInfo, String> {
    let session = state.runtime.session.lock().map_err(lock_error)?;
    let pad = session
        .pads
        .get(slot)
        .map_err(string_error)?
        .ok_or_else(|| format!("Pad {slot} is empty"))?;
    Ok(dto::pad_info(pad, session.handle.rate()))
}

/// Applies settings that do not require audio restart.
pub fn apply_live_settings(
    state: &AppState,
    previous: &settings::Settings,
    next: &settings::Settings,
) {
    if let Ok(mut session) = state.runtime.session.lock() {
        if previous.send_volume != next.send_volume {
            session.handle.set_send_volume(next.send_volume);
        }
        if previous.monitor_volume != next.monitor_volume {
            session.handle.set_monitor_volume(next.monitor_volume);
        }
        if previous.ducking != next.ducking {
            session.handle.set_ducking(next.ducking);
        }
        if previous.grab_seconds != next.grab_seconds {
            session.seconds = next.grab_seconds;
        }
        session.even_loudness = next.even_loudness;
    }
}

/// Applies autostart changes.
pub fn apply_autostart(
    previous: &settings::Settings,
    next: &settings::Settings,
) -> Result<(), String> {
    if previous.start_with_windows == next.start_with_windows {
        return Ok(());
    }
    ringpad_windows::startup::set_start_with_windows(next.start_with_windows).map_err(string_error)
}

/// Returns whether settings require an audio restart.
#[must_use]
pub fn needs_audio_restart(previous: &settings::Settings, next: &settings::Settings) -> bool {
    previous.source != next.source
        || previous.relay_source != next.relay_source
        || previous.virtual_output != next.virtual_output
        || previous.mic != next.mic
        || previous.mic_enabled != next.mic_enabled
        || previous.headphones != next.headphones
        || previous.history_seconds != next.history_seconds
}

/// Restarts audio when a device change affects it, then reports the new status.
pub fn on_devices_changed(app: &AppHandle, state: &AppState) {
    let restarted = state.runtime.refresh_audio(&state.settings, &state.paths);
    if restarted.is_some() {
        show_status(state, |status| emit_status(app, status));
        emit_playback(app, state);
    }
}

/// Windows' devices as they are now, numbered for the window (see [`crate::readings`]), with the
/// list as read.
pub fn read_devices(
    state: &AppState,
) -> Result<(ShownDevices, Vec<ringpad_windows::DeviceInfo>), String> {
    let list = || ringpad_windows::devices::list_devices().map_err(string_error);
    state.readings.devices(list)
}

/// Reads Windows' devices and tells the window. A list read earlier, such as the device watcher's,
/// can be older than one a command read since, so it is read again here, in turn.
pub fn emit_devices(app: &AppHandle, state: &AppState) {
    match read_devices(state) {
        Ok((devices, _)) => emit(app, "devices", devices),
        Err(error) => log::warn!("listing devices failed: {error}"),
    }
}

/// Tells the window about the audio status. For [`crate::shown_status`] to call.
pub fn emit_status(app: &AppHandle, status: &ShownStatus) {
    emit(app, "status", status.clone());
}

/// Returns the capture-side virtual cable hint.
pub fn virtual_capture_hint(
    devices: &[ringpad_windows::DeviceInfo],
    saved_id: Option<&str>,
) -> Option<String> {
    let output = ringpad_windows::devices::pick_virtual_output(devices, saved_id).ok()?;
    ringpad_windows::devices::matching_capture_side(&output, devices).map(|device| device.name)
}

/// Converts a zero-based UI slot into one-based core slot.
pub fn slot_one_based(slot: usize) -> Result<usize, String> {
    if slot < 8 {
        Ok(slot + 1)
    } else {
        Err(format!("slot {slot} is out of range 0..=7"))
    }
}

/// Returns the next fallback clip id.
pub fn next_clip_id(state: &AppState) -> String {
    let id = state.clip_counter.fetch_add(1, Ordering::AcqRel) + 1;
    format!("clip-{id}")
}

/// Returns wall-clock seconds for save-arm checks.
pub fn now_seconds() -> f64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_secs_f64(),
        Err(_) => 0.0,
    }
}

/// Emits a Tauri event and logs failures.
pub fn emit<S>(app: &AppHandle, event: &str, payload: S)
where
    S: Serialize + Clone,
{
    if let Err(error) = app.emit(event, payload) {
        log::warn!("emit {event} failed: {error}");
    }
}

/// Converts a poisoned lock error to a string.
pub fn lock_error<T>(error: std::sync::PoisonError<T>) -> String {
    error.to_string()
}

/// Converts display errors to strings.
pub fn string_error(error: impl std::fmt::Display) -> String {
    error.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ringpad_core::actions::{play_pad, play_tone, send_last, Session};
    use ringpad_core::clip::{clip_from_vec, Clip};
    use ringpad_core::engine::{Engine, EngineConfig};
    use ringpad_core::pads::PlayMode;

    const BLOCK: usize = 480;

    fn sound(blocks: usize) -> Clip {
        clip_from_vec(vec![0.1; BLOCK * blocks])
    }

    fn render(engine: &mut Engine, blocks: usize) {
        for _ in 0..blocks {
            engine.render_virtual_mic(&mut [0.0; BLOCK]);
        }
    }

    /// Pad 1 plays alone for five blocks, pad 2 loops over other sounds, and a clip is loaded.
    fn board() -> (Engine, Session) {
        let (engine, handle) = Engine::new(EngineConfig::new(48_000, 48_000, None, 48_000));
        let mut session = Session::new(handle);
        session.handle.load_send_clip(sound(50)).expect("load");
        for slot in [1, 2] {
            session.pads.store(slot, sound(5), "pad").expect("store");
        }
        session.pads.set_mode(2, PlayMode::Loop).expect("mode");
        (engine, session)
    }

    fn lit(session: &Session) -> Vec<usize> {
        let shown = playback_from_session(session).pads_playing;
        (0..shown.len()).filter(|slot| shown[*slot]).collect()
    }

    #[test]
    fn the_test_tone_lights_up_no_pad() {
        // The last pad had ended, or is cut off by the tone.
        for blocks_before_the_tone in [10, 2] {
            let (mut engine, mut session) = board();
            play_pad(&mut session, 1).expect("play");
            render(&mut engine, 1);
            assert_eq!(lit(&session), [0]);
            render(&mut engine, blocks_before_the_tone);

            play_tone(&mut session, sound(50)).expect("tone");
            render(&mut engine, 1);
            let playback = playback_from_session(&session);
            assert!(playback.sending);
            assert_eq!(playback.pad, None);
            assert!(lit(&session).is_empty(), "{:?}", lit(&session));
        }
    }

    #[test]
    fn pads_and_the_clip_still_show_as_they_did_around_a_tone() {
        let (mut engine, mut session) = board();
        play_tone(&mut session, sound(50)).expect("tone");
        play_pad(&mut session, 2).expect("over the tone");
        render(&mut engine, 1);
        assert_eq!(lit(&session), [1]);
        play_pad(&mut session, 1).expect("cuts both");
        render(&mut engine, 1);
        assert_eq!(lit(&session), [0]);
        assert_eq!(playback_from_session(&session).pad, Some(0));
        play_tone(&mut session, sound(1)).expect("tone");
        send_last(&mut session).expect("the clip is still loaded");
        render(&mut engine, 3);
        assert!(playback_from_session(&session).sending);
        assert!(lit(&session).is_empty());
    }
}
