//! Starts the clip or a pad, for a click and for a hotkey.
//!
//! When Ringpad presses the game's talk key, the key goes down first and the sound follows a moment
//! later on a thread of its own. `ringpad_core::delayed` keeps those in order.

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
}

/// Plays `sound`, after the talk key when that is on, or stops a pad that a second press stops. With
/// audio stopped it does nothing: the status says why it is quiet.
pub fn play(app: &AppHandle, state: &AppState, sound: Sound) -> Result<(), String> {
    let Some(Begun { asked, wait }) = begin(state, sound, |talk| emit_talk(app, state, talk))?
    else {
        emit_playback(app, state);
        return Ok(());
    };
    if wait.is_zero() {
        start(&state.runtime.session, asked)?;
        emit_playback(app, state);
        return Ok(());
    }
    let thread_app = app.clone();
    let thread = std::thread::Builder::new()
        .name("ringpad-talk-play".to_string())
        .spawn(move || {
            std::thread::sleep(wait);
            let state = thread_app.state::<AppState>();
            if let Err(error) = start(&state.runtime.session, asked) {
                emit_error(&thread_app, error);
            }
            emit_playback(&thread_app, state.inner());
        });
    if thread.is_err() {
        // Now and without the lead, or it would wait for the next press to start it.
        start(&state.runtime.session, asked)?;
        emit_playback(app, state);
    }
    Ok(())
}

/// Notes the play, then presses the talk key and has `tell` pass that on. `None` when nothing is to
/// start, see [`actions::ask`].
fn begin(
    state: &AppState,
    sound: Sound,
    tell: impl FnOnce(TalkState),
) -> Result<Option<Begun>, String> {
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
    let mut talk = state.talk.lock().map_err(lock_error)?;
    let (wait, changed) = talk.before_clip(now_seconds());
    if let Some(changed) = changed {
        tell(changed);
    }
    Ok(Some(Begun { asked, wait }))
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
    use std::sync::Arc;
    use std::time::Instant;

    /// Pad 1 has a sound and Ringpad presses the game's talk key, on a key output that presses
    /// nothing. `None` for the engine means audio is stopped.
    fn pressing(dir: &std::path::Path, audio: bool) -> (AppState, Option<Engine>) {
        let state = state_in(dir);
        let settings = Settings {
            press_talk_keys: PressTalkKeysSetting::Clips,
            ..Settings::default()
        };
        let keys = Box::new(FakeOutput::default());
        *state.talk.lock().expect("talk") =
            TalkController::new(settings, keys, dir.to_path_buf(), Arc::default());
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
        // Told in turn: nobody else can change the talk state in between.
        let tell = |_| assert!(state.talk.try_lock().is_err());
        let begun = begin(&state, Sound::Pad(1), tell)
            .expect("begin")
            .expect("plays");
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
        assert!(begin(&state, Sound::Pad(1), |_| ())
            .expect("no error")
            .is_none());
        assert!(!holding(&state));
        // What is empty still says so.
        assert_eq!(
            begin(&state, Sound::Pad(2), |_| ()).err().as_deref(),
            Some("Pad 2 is empty")
        );
        assert_eq!(
            begin(&state, Sound::Clip, |_| ()).err().as_deref(),
            Some("No clip yet")
        );
    }

    #[test]
    fn a_second_press_during_the_lead_has_the_last_word() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (state, engine) = pressing(dir.path(), true);
        let mut engine = engine.expect("audio runs");
        {
            let mut session = state.runtime.session.lock().expect("session");
            let sound = clip_from_vec(vec![0.2; 48_000]);
            session.pads.store(2, sound, "pad").expect("store");
        }
        let press = |slot| {
            begin(&state, Sound::Pad(slot), |_| ())
                .expect("begin")
                .expect("plays")
        };
        let pressed = Instant::now();
        let (first, second) = (press(1), press(2));
        // The key went down for the first one, and the game needs all of the lead.
        assert!(second.wait <= first.wait && second.wait + pressed.elapsed() >= first.wait);
        for begun in [second, first] {
            start(&state.runtime.session, begun.asked).expect("start");
            engine.render_virtual_mic(&mut [0.0; 480]);
        }
        let session = state.runtime.session.lock().expect("session");
        assert_eq!(session.playing_pad, Some(2));
    }

    #[test]
    fn a_restart_of_the_audio_cancels_a_play_that_waits() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (state, _engine) = pressing(dir.path(), true);
        let begun = begin(&state, Sound::Pad(1), |_| ())
            .expect("begin")
            .expect("plays");
        let (mut engine, handle) = new_engine();
        state.runtime.replace_session(handle, &state.paths);
        start(&state.runtime.session, begun.asked).expect("no error");
        engine.render_virtual_mic(&mut [0.0; 480]);
        let session = state.runtime.session.lock().expect("session");
        assert!(!session.handle.sending());
    }
}
