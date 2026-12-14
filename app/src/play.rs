//! Starts the clip or a pad, for a click and for a hotkey.
//!
//! When Ringpad presses the game's talk key, the key goes down first and the sound follows a moment
//! later on a thread of its own. A stop in that moment cancels it (`ringpad_core::delayed`).

use std::sync::Mutex;
use std::time::Duration;

use ringpad_core::actions::{self, ActionEvent, Session};
use ringpad_core::delayed::{AskedPlay, Sound};
use tauri::{AppHandle, Manager};

use crate::command_support::{
    emit_error, emit_playback, emit_talk, lock_error, now_seconds, string_error,
};
use crate::dto::TalkState;
use crate::runtime::AppState;

/// A play that was asked for, with the talk key on its way down.
struct Begun {
    asked: AskedPlay,
    wait: Duration,
    talk: Option<TalkState>,
}

/// Plays `sound`, after the talk key when that is on. With audio stopped it does nothing: the
/// status says why it is quiet.
pub fn play(app: &AppHandle, state: &AppState, sound: Sound) -> Result<(), String> {
    let Some(Begun { asked, wait, talk }) = begin(state, sound)? else {
        return Ok(());
    };
    if let Some(talk) = talk {
        emit_talk(app, state, talk);
    }
    if wait.is_zero() {
        start(&state.runtime.session, asked)?;
        emit_playback(app, state);
        return Ok(());
    }
    let app = app.clone();
    std::thread::Builder::new()
        .name("ringpad-talk-play".to_string())
        .spawn(move || {
            std::thread::sleep(wait);
            let state = app.state::<AppState>();
            if let Err(error) = start(&state.runtime.session, asked) {
                emit_error(&app, error);
            }
            emit_playback(&app, state.inner());
        })
        .map(|_thread| ())
        .map_err(string_error)
}

/// Notes the play, then presses the talk key. `None` when there is nothing to play it.
fn begin(state: &AppState, sound: Sound) -> Result<Option<Begun>, String> {
    let asked = {
        let mut session = state.runtime.session.lock().map_err(lock_error)?;
        let empty = match sound {
            Sound::Clip => session.handle.current_send_clip().is_empty(),
            Sound::Pad(slot) => session.pads.get(slot).map_err(string_error)?.is_none(),
        };
        if empty {
            return Err(nothing_there(sound));
        }
        actions::ask(&mut session, sound)
    };
    let Some(asked) = asked else {
        return Ok(None);
    };
    let (wait, talk) = state
        .talk
        .lock()
        .map_err(lock_error)?
        .before_clip(now_seconds());
    Ok(Some(Begun { asked, wait, talk }))
}

fn start(session: &Mutex<Session>, asked: AskedPlay) -> Result<(), String> {
    let mut session = session.lock().map_err(lock_error)?;
    match actions::play_asked(&mut session, asked).map_err(string_error)? {
        ActionEvent::EmptyPad { slot } => Err(nothing_there(Sound::Pad(slot))),
        ActionEvent::NoClipYet => Err(nothing_there(Sound::Clip)),
        _ => Ok(()),
    }
}

fn nothing_there(sound: Sound) -> String {
    match sound {
        Sound::Clip => "No clip yet".to_string(),
        Sound::Pad(slot) => format!("Pad {slot} is empty"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::test_support::{new_engine, state_in};
    use crate::settings::{PressTalkKeysSetting, Settings};
    use crate::talk::test_support::FakeOutput;
    use crate::talk::TalkController;
    use ringpad_core::clip::clip_from_vec;
    use ringpad_core::engine::Engine;

    /// Pad 1 has a sound and Ringpad presses the game's talk key, on a key output that presses
    /// nothing. `None` for the engine means audio is stopped.
    fn pressing(dir: &std::path::Path, audio: bool) -> (AppState, Option<Engine>) {
        let state = state_in(dir);
        let settings = Settings {
            press_talk_keys: PressTalkKeysSetting::Clips,
            ..Settings::default()
        };
        let keys = Box::new(FakeOutput::default());
        *state.talk.lock().expect("talk") = TalkController::new(settings, keys, dir.to_path_buf());
        let engine = audio.then(|| {
            let (engine, handle) = new_engine();
            state.runtime.replace_session(handle, &state.paths);
            engine
        });
        let mut session = state.runtime.session.lock().expect("session");
        let sound = clip_from_vec(vec![0.1; 48_000]);
        session.pads.store(1, sound, "pad").expect("store");
        drop(session);
        (state, engine)
    }

    fn holding(state: &AppState) -> bool {
        !state
            .talk
            .lock()
            .expect("talk")
            .snapshot()
            .holding
            .is_empty()
    }

    #[test]
    fn a_press_holds_the_talk_key_first_and_plays_after_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (state, engine) = pressing(dir.path(), true);
        let mut engine = engine.expect("audio runs");
        let begun = begin(&state, Sound::Pad(1)).expect("begin").expect("plays");
        assert_eq!(begun.wait, Duration::from_millis(100));
        assert!(holding(&state));
        start(&state.runtime.session, begun.asked).expect("start");
        engine.render_virtual_mic(&mut [0.0; 480]);
        let session = state.runtime.session.lock().expect("session");
        assert!(session.handle.sending());
    }

    #[test]
    fn with_audio_stopped_a_press_does_not_touch_the_talk_key() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (state, _) = pressing(dir.path(), false);
        assert!(begin(&state, Sound::Pad(1)).expect("no error").is_none());
        assert!(!holding(&state));
        // What is empty still says so.
        assert_eq!(
            begin(&state, Sound::Pad(2)).err().as_deref(),
            Some("Pad 2 is empty")
        );
        assert_eq!(
            begin(&state, Sound::Clip).err().as_deref(),
            Some("No clip yet")
        );
    }

    #[test]
    fn a_restart_of_the_audio_cancels_a_play_that_waits() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (state, _engine) = pressing(dir.path(), true);
        let begun = begin(&state, Sound::Pad(1)).expect("begin").expect("plays");
        let (mut engine, handle) = new_engine();
        state.runtime.replace_session(handle, &state.paths);
        start(&state.runtime.session, begun.asked).expect("no error");
        engine.render_virtual_mic(&mut [0.0; 480]);
        let session = state.runtime.session.lock().expect("session");
        assert!(!session.handle.sending());
    }
}
