//! Changes the web view sends faster than the disk takes them: a dragged slider, quick clicks.
//!
//! The web view sends each one at once, so closing the window right after a drag loses nothing.
//! Tauri runs commands side by side, so they can get here in any order, and even after the window
//! was opened again. They are numbered ([`Order`]), and for every value the newest one wins.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use ringpad_core::actions;
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::command_support::{
    apply_autostart, apply_live_settings, lock_error, save_pad_metadata, string_error,
};
use crate::dto::{ShownSettings, ShownTalk};
use crate::runtime::AppState;
use crate::settings::{self, Settings};

/// Where a change stands among the others the web view sent. The greater one was sent later: by a
/// page that was opened later, or later by the same page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
pub struct Order {
    /// The number [`Newest::next_page`] gave the page. The window can be closed and opened again,
    /// and the new page counts from one.
    pub page: u64,
    /// Grows with every change the page sends.
    pub count: u64,
}

/// The newest change seen for each value.
#[derive(Debug, Default)]
pub struct Newest {
    seen: Mutex<HashMap<String, Order>>,
    pages: AtomicU64,
}

impl Newest {
    /// Numbers a page of the web view that opens. Given out here and not taken from a clock, which
    /// can be set back.
    pub fn next_page(&self) -> u64 {
        self.pages.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn note(&self, value: &str, order: Order) {
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        if seen.get(value).is_none_or(|seen| *seen < order) {
            seen.insert(value.to_string(), order);
        }
    }

    fn has_newer(&self, value: &str, order: Order) -> bool {
        let seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        seen.get(value).is_some_and(|seen| *seen > order)
    }
}

/// Sets a pad's volume, also for the pad while it sounds. A value that had to wait while a newer
/// one came in is skipped, so a drag does not write every step to the disk. Returns whether it was
/// set.
pub fn set_pad_volume(
    state: &AppState,
    slot: usize,
    volume: f32,
    order: Order,
) -> Result<bool, String> {
    let value = format!("pad {slot} volume");
    state.newest.note(&value, order);
    let mut session = state.runtime.session.lock().map_err(lock_error)?;
    if state.newest.has_newer(&value, order) {
        return Ok(false);
    }
    // The engine first: saving waits for the disk, and the slider should be heard at once.
    let heard = actions::set_pad_volume(&mut session, slot, volume);
    save_pad_metadata(state, &session.pads)?;
    heard.map_err(string_error)?;
    Ok(true)
}

/// Settings after a patch.
pub struct Changed {
    /// What they were.
    pub previous: Settings,
    /// What they are.
    pub settings: Settings,
}

/// Applies a settings patch: on the disk, in the engine, for the talk keys and in Windows' startup
/// list. Values a newer patch has set are left out. `report` tells the web view, with the settings
/// and a changed talk state numbered (see [`crate::readings`]). All of it happens before another patch gets its turn, so
/// every place ends at the same values. A restart of the audio takes longer and is left to the
/// caller.
pub fn change_settings(
    state: &AppState,
    patch: Map<String, Value>,
    order: Order,
    report: impl FnOnce(&ShownSettings, Option<ShownTalk>),
) -> Result<Changed, String> {
    // Noted before the wait, so an older value that waits too is skipped. Only for a slider: any
    // other patch can be refused, and must not take a good one with it.
    if let Some(value) = slider_value(&patch) {
        state.newest.note(value, order);
    }
    let mut current = state.settings.lock().map_err(lock_error)?;
    let previous = current.clone();
    let patch: Map<String, Value> = patch
        .into_iter()
        .filter(|(value, _)| !state.newest.has_newer(value, order))
        .collect();
    if patch.is_empty() {
        return Ok(Changed {
            settings: previous.clone(),
            previous,
        });
    }
    let values: Vec<String> = patch.keys().cloned().collect();
    let next = settings::apply_patch(&previous, Value::Object(patch)).map_err(string_error)?;
    let pads = state.pads_store.lock().map_err(lock_error)?.clone();
    validate_talk_pad_conflicts(&next, &pads)?;
    settings::save(&state.paths.settings_json, &next).map_err(string_error)?;
    *current = next.clone();
    for value in &values {
        state.newest.note(value, order);
    }
    apply_live_settings(state, &previous, &next);
    {
        let mut talk = state.talk.lock().map_err(lock_error)?;
        let changed = talk.apply_settings(&next);
        let changed = changed.map(|talk| state.readings.talk(talk));
        report(&state.readings.settings(next.clone()), changed);
    }
    apply_autostart(&previous, &next)?;
    Ok(Changed {
        previous,
        settings: next,
    })
}

/// The one value a patch from a slider sets. Only sliders send a lone number.
fn slider_value(patch: &Map<String, Value>) -> Option<&str> {
    let mut values = patch.iter();
    match (values.next(), values.next()) {
        (Some((value, Value::Number(_))), None) => Some(value),
        _ => None,
    }
}

fn validate_talk_pad_conflicts(
    settings: &Settings,
    pads: &crate::pads_store::PadsStore,
) -> Result<(), String> {
    for pad in &pads.pads {
        let Some(hotkey) = pad.hotkey.as_deref() else {
            continue;
        };
        if settings
            .hotkeys
            .talk
            .as_deref()
            .is_some_and(|talk| talk.eq_ignore_ascii_case(hotkey))
        {
            return Err(format!("Talk key {hotkey} conflicts with a pad hotkey"));
        }
        if settings
            .game_talk_keys
            .iter()
            .any(|key| key.eq_ignore_ascii_case(hotkey))
        {
            return Err(format!(
                "Game talk key {hotkey} conflicts with a pad hotkey"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pads_store::PadsStore;
    use crate::runtime::test_support::{new_engine, state_in};
    use ringpad_core::clip::clip_from_vec;
    use serde_json::json;
    use std::sync::atomic::AtomicUsize;
    use std::thread;

    fn sent(count: u64) -> Order {
        Order { page: 1, count }
    }

    fn patch(value: Value) -> Map<String, Value> {
        value.as_object().expect("object").clone()
    }

    fn change(state: &AppState, value: Value, order: Order) -> Result<Settings, String> {
        change_settings(state, patch(value), order, |_, _| ()).map(|changed| changed.settings)
    }

    fn with_a_pad(dir: &std::path::Path) -> AppState {
        let state = state_in(dir);
        let mut session = state.runtime.session.lock().expect("session");
        let sound = clip_from_vec(vec![0.1; 8]);
        session.pads.store(3, sound, "Pad 3").expect("store");
        drop(session);
        state
    }

    /// On the pad, and in the file.
    fn volumes(state: &AppState) -> [f32; 2] {
        let session = state.runtime.session.lock().expect("session");
        let pad = session.pads.get(3).expect("slot").expect("pad");
        let saved = PadsStore::load(&state.paths.pads_json).expect("load");
        [pad.volume, saved.get(3).expect("slot").volume]
    }

    #[test]
    fn an_older_volume_that_arrives_late_changes_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = with_a_pad(dir.path());
        assert_eq!(set_pad_volume(&state, 3, 0.2, sent(2)), Ok(true));
        assert_eq!(set_pad_volume(&state, 3, 0.9, sent(1)), Ok(false));
        assert_eq!(volumes(&state), [0.2; 2]);
        assert_eq!(set_pad_volume(&state, 3, 0.4, sent(3)), Ok(true));
        assert_eq!(volumes(&state), [0.4; 2]);
    }

    #[test]
    fn a_window_opened_again_counts_from_one() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = with_a_pad(dir.path());
        let again = Order { page: 2, count: 1 };
        set_pad_volume(&state, 3, 0.2, sent(50)).expect("set");
        assert_eq!(set_pad_volume(&state, 3, 0.7, again), Ok(true));
        assert_eq!(volumes(&state), [0.7; 2]);
        change(&state, json!({ "sendVolume": 0.2 }), sent(50)).expect("change");
        let now = change(&state, json!({ "sendVolume": 0.7 }), again).expect("change");
        assert_eq!(now.send_volume, 0.7);
    }

    /// The last values of a drag can still be on their way when the window is closed, opened again
    /// and used.
    #[test]
    fn a_late_change_from_a_closed_window_changes_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = with_a_pad(dir.path());
        let [first, second] = [(); 2].map(|()| state.newest.next_page());
        let [late, now] = [(first, 50), (second, 1)].map(|(page, count)| Order { page, count });
        assert_eq!(set_pad_volume(&state, 3, 0.7, now), Ok(true));
        assert_eq!(set_pad_volume(&state, 3, 0.2, late), Ok(false));
        assert_eq!(volumes(&state), [0.7; 2]);
        change(&state, json!({ "sendVolume": 0.7, "ducking": false }), now).expect("change");
        let late = change(&state, json!({ "sendVolume": 0.2, "ducking": true }), late);
        let late = late.expect("change");
        assert_eq!((late.send_volume, late.ducking), (0.7, false));
    }

    /// The window is closed right after a drag: every value is on its way, and one is being saved.
    #[test]
    fn a_drag_ends_at_its_last_value_and_skips_the_ones_that_waited() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = with_a_pad(dir.path());
        let (volumes_set, settings_saved) = (AtomicUsize::new(0), AtomicUsize::new(0));
        thread::scope(|scope| {
            let saving = state.settings.lock().expect("settings");
            let session = state.runtime.session.lock().expect("session");
            // Newest first, which is as wrong as the order can get.
            for count in (1..=9_u8).rev() {
                let value = f32::from(count) / 10.0;
                let order = sent(u64::from(count));
                let (state, volumes_set, settings_saved) = (&state, &volumes_set, &settings_saved);
                scope.spawn(move || {
                    let set = set_pad_volume(state, 3, value, order).expect("set");
                    volumes_set.fetch_add(usize::from(set), Ordering::Relaxed);
                });
                scope.spawn(move || {
                    let report = |_: &ShownSettings, _| {
                        settings_saved.fetch_add(1, Ordering::Relaxed);
                    };
                    let value = patch(json!({ "sendVolume": value }));
                    change_settings(state, value, order, report).expect("change");
                });
                // Time to arrive and wait.
                thread::sleep(std::time::Duration::from_millis(20));
            }
            drop(session);
            drop(saving);
        });
        assert_eq!(volumes(&state), [0.9; 2]);
        let saved = settings::load(&state.paths.settings_json).expect("load");
        let now = state.settings.lock().expect("settings").send_volume;
        assert_eq!([now, saved.send_volume], [0.9; 2]);
        assert_eq!(volumes_set.into_inner(), 1, "volumes set");
        assert_eq!(settings_saved.into_inner(), 1, "settings saved");
    }

    #[test]
    fn an_older_patch_loses_only_what_a_newer_one_set() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = state_in(dir.path());
        change(&state, json!({ "ducking": false }), sent(2)).expect("change");
        let late = json!({ "ducking": true, "grabSeconds": 9.0 });
        let now = change(&state, late, sent(1)).expect("change");
        assert_eq!((now.ducking, now.grab_seconds), (false, 9.0));
        let now = change(&state, json!({ "ducking": true }), sent(3)).expect("change");
        assert!(now.ducking);
        let saved = settings::load(&state.paths.settings_json).expect("load");
        assert_eq!((saved.ducking, saved.grab_seconds), (true, 9.0));
    }

    #[test]
    fn a_newer_patch_that_is_refused_does_not_take_an_older_one_with_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = state_in(dir.path());
        let keys = |talk: &str| {
            let hotkeys = crate::settings::Hotkeys {
                talk: Some(talk.to_string()),
                ..Settings::default().hotkeys
            };
            json!({ "hotkeys": hotkeys })
        };
        // F1 is pad 1's key.
        assert!(change(&state, keys("f1"), sent(2)).is_err());
        let now = change(&state, keys("f11"), sent(1)).expect("change");
        assert_eq!(now.hotkeys.talk.as_deref(), Some("f11"));
    }

    #[test]
    fn the_file_the_engine_and_the_web_view_end_at_the_same_value() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = state_in(dir.path());
        // The window keeps the one with the highest number, whatever order they arrive in.
        let shown = Mutex::new((0, 0.0));
        for round in 0..20_u64 {
            thread::scope(|scope| {
                for count in 1..=8_u64 {
                    let (state, shown) = (&state, &shown);
                    scope.spawn(move || {
                        let order = sent(round * 8 + count);
                        let value =
                            patch(json!({ "sendVolume": count as f32 / 10.0, "theme": "dark" }));
                        let report = |now: &ShownSettings, _| {
                            let mut shown = shown.lock().expect("shown");
                            if now.number > shown.0 {
                                *shown = (now.number, now.settings.send_volume);
                            }
                        };
                        change_settings(state, value, order, report).expect("change");
                    });
                }
            });
            let saved = settings::load(&state.paths.settings_json).expect("load");
            let shown = shown.lock().expect("shown").1;
            assert_eq!([saved.send_volume, shown], [0.8; 2], "round {round}");
            let heard = heard_volume(&state);
            assert!((heard - 0.8).abs() < 1e-3, "round {round}: {heard}");
        }
    }

    /// The level the team hears a clip at, on an engine that takes over from the one before it.
    fn heard_volume(state: &AppState) -> f32 {
        let (mut engine, handle) = new_engine();
        state.runtime.replace_session(handle, &state.paths);
        let sound = clip_from_vec(vec![0.5; 48_000]);
        let mut session = state.runtime.session.lock().expect("session");
        session.handle.play_send_clip(sound).expect("play");
        let mut out = [0.0; 480];
        for _ in 0..20 {
            engine.render_virtual_mic(&mut out);
        }
        out[479] / 0.5
    }
}
