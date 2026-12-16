//! App-side hotkey routing.

use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::thread;

use ringpad_core::delayed::Sound;
use ringpad_windows::HotkeyEvent;
use tauri::{AppHandle, Emitter, Manager};

use crate::command_support::{emit_talk, lock_error, KeyCapturedPayload};
use crate::commands;
use crate::dto::TalkState;
use crate::play;
use crate::runtime::AppState;
use crate::settings::Settings;

/// Action matched from a hotkey.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Grab recent audio.
    Grab,
    /// Send current clip.
    Send,
    /// Stop playback.
    Stop,
    /// Toggle save-arm.
    Save,
    /// Press one one-based pad slot.
    Pad(usize),
}

/// Starts the hotkey listener and dispatch thread.
pub fn start(
    app: AppHandle,
) -> Result<ringpad_windows::HotkeyListener, ringpad_windows::BackendError> {
    let (tx, rx) = mpsc::channel();
    let listener = ringpad_windows::HotkeyListener::start(tx)?;
    thread::Builder::new()
        .name("ringpad-hotkeys".to_string())
        .spawn(move || hotkey_loop(app, rx))
        .map_err(|error| ringpad_windows::BackendError::ThreadStart(error.to_string()))?;
    Ok(listener)
}

/// Returns the action for a key. Main actions win over pad duplicates.
#[must_use]
pub fn key_action(
    key: &str,
    settings: &Settings,
    pad_hotkeys: &[(usize, Option<String>)],
) -> Option<Action> {
    if matches_key(settings.hotkeys.grab.as_deref(), key) {
        return Some(Action::Grab);
    }
    if matches_key(settings.hotkeys.send.as_deref(), key)
        || matches_key(settings.hotkeys.send_alt.as_deref(), key)
    {
        return Some(Action::Send);
    }
    if matches_key(settings.hotkeys.stop.as_deref(), key) {
        return Some(Action::Stop);
    }
    if matches_key(settings.hotkeys.save.as_deref(), key) {
        return Some(Action::Save);
    }
    pad_hotkeys
        .iter()
        .find(|(_slot, hotkey)| matches_key(hotkey.as_deref(), key))
        .map(|(slot, _hotkey)| Action::Pad(*slot))
}

fn hotkey_loop(app: AppHandle, rx: mpsc::Receiver<HotkeyEvent>) {
    while let Ok(event) = rx.recv() {
        let state = app.state::<AppState>();
        match route(state.inner(), &event, |talk| emit_talk(&app, &state, talk)) {
            Ok(None) => {}
            Ok(Some(Press::Captured)) => {
                let _ = app.emit("key-captured", KeyCapturedPayload { key: event.key });
            }
            Ok(Some(Press::Action(action))) => handle_action(&app, state.inner(), action),
            Err(error) => commands::emit_error(&app, error),
        }
    }
}

/// What a key press is for, besides talking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Press {
    /// Settings waited for a key, and this is it.
    Captured,
    Action(Action),
}

/// Finds out what a key is for. A press goes to Settings when that waits for a key, else to the
/// talk key, else to what it is bound to. A release only matters to the talk key and always gets
/// there, whatever else goes on: a lost one leaves the mic open.
fn route(
    state: &AppState,
    event: &HotkeyEvent,
    tell: impl FnOnce(TalkState),
) -> Result<Option<Press>, String> {
    let mut talk = state.talk.lock().map_err(lock_error)?;
    if event.injected && talk.recently_sent(&event.key) {
        return Ok(None);
    }
    if event.down && state.key_capture.swap(false, Ordering::AcqRel) {
        return Ok(Some(Press::Captured));
    }
    if talk.is_talk_key(&event.key) {
        if let Some(talk) = talk.on_talk_key(event.down) {
            tell(talk);
        }
        return Ok(None);
    }
    drop(talk);
    if !event.down {
        return Ok(None);
    }
    let settings = state.settings.lock().map_err(lock_error)?.clone();
    let pad_hotkeys = {
        let store = state.pads_store.lock().map_err(lock_error)?;
        let keys = store.pads.iter();
        keys.map(|pad| (pad.slot, pad.hotkey.clone()))
            .collect::<Vec<_>>()
    };
    Ok(key_action(&event.key, &settings, &pad_hotkeys).map(Press::Action))
}

fn handle_action(app: &AppHandle, state: &AppState, action: Action) {
    let result = match action {
        Action::Grab => handle_grab(app, state),
        Action::Send => play::play(app, state, Sound::Clip),
        Action::Stop => handle_stop(app, state),
        Action::Save => handle_save(state),
        Action::Pad(slot) => handle_pad(app, state, slot),
    };
    if let Err(message) = result {
        commands::emit_error(app, message);
    }
    commands::emit_playback(app, state);
}

fn handle_grab(app: &AppHandle, state: &AppState) -> Result<(), String> {
    let event = {
        let mut session = state
            .runtime
            .session
            .lock()
            .map_err(|error| error.to_string())?;
        ringpad_core::actions::grab(&mut session).map_err(|error| error.to_string())?
    };
    match event {
        ringpad_core::actions::ActionEvent::Clipped { path, .. } => {
            let clip = {
                let session = state
                    .runtime
                    .session
                    .lock()
                    .map_err(|error| error.to_string())?;
                session.handle.current_send_clip()
            };
            let info = crate::dto::clip_info(&clip, 48_000, path.as_deref(), "clip-hotkey");
            if let Ok(mut last_clip) = state.last_clip.lock() {
                *last_clip = Some(info.clone());
            }
            let _ = app.emit("clip", info);
            Ok(())
        }
        ringpad_core::actions::ActionEvent::NothingHeard { seconds } => Err(format!(
            "Nothing heard in the last {} s",
            seconds.round() as u32
        )),
        _ => Ok(()),
    }
}

fn handle_stop(app: &AppHandle, state: &AppState) -> Result<(), String> {
    let mut session = state
        .runtime
        .session
        .lock()
        .map_err(|error| error.to_string())?;
    ringpad_core::actions::stop_all(&mut session).map_err(|error| error.to_string())?;
    let _ = session.arm.consume(commands::now_seconds());
    drop(session);
    if let Ok(mut talk) = state.talk.lock() {
        if let Some(talk) = talk.stop() {
            emit_talk(app, state, talk);
        }
    }
    Ok(())
}

fn handle_save(state: &AppState) -> Result<(), String> {
    let mut session = state
        .runtime
        .session
        .lock()
        .map_err(|error| error.to_string())?;
    let _ = ringpad_core::actions::toggle_save(&mut session, commands::now_seconds());
    Ok(())
}

fn handle_pad(app: &AppHandle, state: &AppState, slot: usize) -> Result<(), String> {
    let save_armed = {
        let session = state
            .runtime
            .session
            .lock()
            .map_err(|error| error.to_string())?;
        session.arm.is_armed(commands::now_seconds())
    };
    if !save_armed {
        return play::play(app, state, Sound::Pad(slot));
    }
    let event = {
        let mut session = state
            .runtime
            .session
            .lock()
            .map_err(|error| error.to_string())?;
        let event =
            ringpad_core::actions::slot_pressed(&mut session, slot, commands::now_seconds())
                .map_err(|error| error.to_string())?;
        if matches!(event, ringpad_core::actions::ActionEvent::SavedToPad { .. }) {
            commands::finish_saved_pad(state, &mut session, slot)?;
        }
        event
    };
    match event {
        ringpad_core::actions::ActionEvent::SavedToPad { .. } => commands::emit_pads(app, state),
        ringpad_core::actions::ActionEvent::EmptyPad { slot } => {
            Err(format!("Pad {slot} is empty"))
        }
        _ => Ok(()),
    }
}

fn matches_key(configured: Option<&str>, key: &str) -> bool {
    configured.is_some_and(|configured| configured.eq_ignore_ascii_case(key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::changes::{change_settings, Order};
    use crate::runtime::test_support::state_in;
    use crate::settings::{Hotkeys, MicModeSetting};
    use serde_json::{json, Map, Value};
    use std::cell::Cell;

    #[test]
    fn maps_main_actions_and_send_alt() {
        let settings = Settings::default();
        assert_eq!(key_action("f8", &settings, &[]), Some(Action::Grab));
        assert_eq!(key_action("mouse5", &settings, &[]), Some(Action::Send));
    }

    #[test]
    fn main_actions_win_over_pads() {
        let settings = Settings::default();
        let pads = vec![(3, Some("f8".to_string()))];
        assert_eq!(key_action("f8", &settings, &pads), Some(Action::Grab));
    }

    #[test]
    fn null_keys_never_match() {
        let settings = Settings {
            hotkeys: Hotkeys {
                grab: None,
                send: None,
                send_alt: None,
                stop: None,
                save: None,
                talk: None,
            },
            ..Settings::default()
        };
        assert_eq!(key_action("f8", &settings, &[(2, None)]), None);
    }

    #[test]
    fn maps_pad_hotkeys() {
        let settings = Settings::default();
        assert_eq!(
            key_action("f3", &settings, &[(3, Some("f3".to_string()))]),
            Some(Action::Pad(3))
        );
    }

    fn bound(talk: Option<&str>, mic_mode: MicModeSetting) -> Map<String, Value> {
        let hotkeys = Hotkeys {
            talk: talk.map(str::to_string),
            ..Settings::default().hotkeys
        };
        let patch = json!({ "hotkeys": hotkeys, "micMode": mic_mode });
        patch.as_object().expect("object").clone()
    }

    /// The app, with the person's hands on the keyboard and on Settings.
    struct Desk {
        state: AppState,
        changes: Cell<u64>,
        _dir: tempfile::TempDir,
    }

    impl Desk {
        /// F11 talks.
        fn new(mic_mode: MicModeSetting) -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let desk = Self {
                state: state_in(dir.path()),
                changes: Cell::new(0),
                _dir: dir,
            };
            desk.set(bound(Some("f11"), mic_mode));
            desk
        }

        fn set(&self, patch: Map<String, Value>) {
            let count = self.changes.get() + 1;
            self.changes.set(count);
            let order = Order { page: 1, count };
            change_settings(&self.state, patch, order, |_, _| ()).expect("change");
        }

        fn key(&self, key: &str, down: bool) -> Option<Press> {
            let event = HotkeyEvent {
                key: key.to_string(),
                down,
                injected: false,
            };
            route(&self.state, &event, |_| ()).expect("route")
        }

        fn mic_open(&self) -> bool {
            self.state.talk.lock().expect("talk").snapshot().mic_open
        }
    }

    #[test]
    fn letting_go_of_the_talk_key_gets_through_while_settings_waits_for_a_key() {
        let desk = Desk::new(MicModeSetting::PushToTalk);
        desk.key("f11", true);
        assert!(desk.mic_open());
        desk.state.key_capture.store(true, Ordering::Release);
        assert_eq!(desk.key("f11", false), None);
        assert!(!desk.mic_open(), "the key is up");
        // Settings still waits, and only a press answers it.
        assert_eq!(desk.key("f3", false), None);
        assert_eq!(desk.key("f3", true), Some(Press::Captured));
        assert_eq!(desk.key("f3", true), Some(Press::Action(Action::Pad(3))));
    }

    /// Settings waited for a key when the window was closed, and its page went without a word.
    #[test]
    fn closing_the_window_ends_the_wait_for_a_key() {
        let desk = Desk::new(MicModeSetting::PushToTalk);
        desk.state.key_capture.store(true, Ordering::Release);
        crate::window_state::closed(&desk.state);
        assert_eq!(desk.key("f3", true), Some(Press::Action(Action::Pad(3))));
    }

    #[test]
    fn a_talk_key_pressed_for_settings_does_not_talk() {
        for mode in [MicModeSetting::PushToTalk, MicModeSetting::Toggle] {
            let desk = Desk::new(mode);
            desk.state.key_capture.store(true, Ordering::Release);
            assert_eq!(desk.key("f11", true), Some(Press::Captured));
            assert!(!desk.mic_open(), "{mode:?}");
            desk.key("f11", false);
            assert!(!desk.mic_open(), "{mode:?}");
            desk.key("f11", true);
            assert!(desk.mic_open(), "{mode:?}: the next press talks");
        }
    }

    /// The key that would turn the mic off again is no longer the talk key.
    #[test]
    fn a_talk_key_changed_while_it_keeps_the_mic_open_turns_it_off() {
        for mode in [MicModeSetting::PushToTalk, MicModeSetting::Toggle] {
            for next in [None, Some("f10")] {
                for let_go_first in [false, true] {
                    let what = format!("{mode:?} to {next:?}, let go first: {let_go_first}");
                    let desk = Desk::new(mode);
                    desk.key("f11", true);
                    if let_go_first {
                        desk.key("f11", false);
                    }
                    let open = !let_go_first || mode == MicModeSetting::Toggle;
                    assert_eq!(desk.mic_open(), open, "{what}");
                    desk.set(bound(next, mode));
                    assert!(!desk.mic_open(), "{what}");
                    for down in [false, true, false] {
                        desk.key("f11", down);
                        assert!(!desk.mic_open(), "{what}: the old key does nothing");
                    }
                    if let Some(next) = next {
                        desk.key(next, true);
                        assert!(desk.mic_open(), "{what}: the new key talks");
                    }
                }
            }
        }
    }

    #[test]
    fn a_talk_mode_changed_while_the_key_is_held_starts_where_it_rests() {
        use MicModeSetting::{Open, PushToTalk, Toggle};
        for (from, to) in [
            (PushToTalk, Toggle),
            (Toggle, PushToTalk),
            (PushToTalk, Open),
            (Toggle, Open),
            (Open, PushToTalk),
            (Open, Toggle),
        ] {
            let desk = Desk::new(from);
            desk.key("f11", true);
            assert!(desk.mic_open(), "{from:?}");
            desk.set(bound(Some("f11"), to));
            assert_eq!(desk.mic_open(), to == Open, "{from:?} to {to:?}");
            desk.key("f11", false);
            assert_eq!(desk.mic_open(), to == Open, "{from:?} to {to:?}, let go");
            desk.key("f11", true);
            assert!(desk.mic_open(), "{from:?} to {to:?}, pressed again");
        }
    }

    #[test]
    fn any_other_setting_leaves_a_held_talk_key_alone() {
        let desk = Desk::new(MicModeSetting::PushToTalk);
        desk.key("f11", true);
        let patch = json!({ "theme": "dark", "gameTalkKeys": ["b"], "talkLeadMs": 50 });
        desk.set(patch.as_object().expect("object").clone());
        // The same key, sent along with another one that did change.
        let mut hotkeys = Settings::default().hotkeys;
        hotkeys.talk = Some("F11".to_string());
        hotkeys.grab = Some("f5".to_string());
        desk.set(Map::from_iter([("hotkeys".to_string(), json!(hotkeys))]));
        assert!(desk.mic_open());
        desk.key("f11", false);
        assert!(!desk.mic_open());
    }
}
