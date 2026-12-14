//! A stop always arrives. The audio thread can fall behind so far that the command queue fills up;
//! a stop that finds it full waits and goes first, so no pad plays on with nothing left to stop it
//! and no pad keeps the mic muted.

mod common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use common::{clip, BLOCK};
use ringpad_core::actions::{
    clear_pad, play_pad, set_pad_mode, set_pad_volume, stop_all, ActionError, ActionEvent, Session,
};
use ringpad_core::engine::{Engine, EngineConfig};
use ringpad_core::pads::PlayMode;

const RATE: u32 = 48_000;
const PAD: f32 = 0.5;
const MIC: f32 = 0.25;

type End = fn(&mut Session) -> Result<(), ActionError>;

/// Every way to end pad 1.
const ENDS: [(&str, End); 4] = [
    ("cleared", |session| clear_pad(session, 1)),
    ("mode changed", |session| {
        set_pad_mode(session, 1, PlayMode::Overlap)
    }),
    ("pressed again", |session| play_pad(session, 1).map(|_| ())),
    ("stopped", |session| stop_all(session).map(|_| ())),
];

/// Pad 1 loops and mutes the mic, and the queue is full: the audio thread has stood still while a
/// slider moved.
fn behind() -> (Engine, Session) {
    let mut config = EngineConfig::new(RATE, RATE, Some(RATE), RATE);
    config.send_volume = 1.0;
    config.ducking = false;
    let (mut engine, handle) = Engine::new(config);
    let mut session = Session::new(handle);
    for slot in [1, 2] {
        let sound = clip(&vec![PAD; BLOCK * 3]);
        session.pads.store(slot, sound, "pad").expect("store");
    }
    session.pads.set_mode(1, PlayMode::Loop).expect("mode");
    session.pads.set_mute_mic(1, true).expect("mute");
    play_pad(&mut session, 1).expect("play");
    assert_eq!(heard(&mut engine, 5), PAD);
    let full = (0..1_000).any(|_| set_pad_volume(&mut session, 2, 0.5).is_err());
    assert!(full, "the queue fills up");
    (engine, session)
}

/// The last sample the team hears after some blocks with someone talking.
fn heard(engine: &mut Engine, blocks: usize) -> f32 {
    let mut out = [0.0; BLOCK];
    for _ in 0..blocks {
        engine.on_mic(&[MIC; BLOCK]);
        engine.render_virtual_mic(&mut out);
    }
    out[BLOCK - 1]
}

#[test]
fn a_pad_ended_with_the_queue_full_stops_and_gives_the_mic_back() {
    for (how, end) in ENDS {
        let (mut engine, mut session) = behind();
        end(&mut session).unwrap_or_else(|error| panic!("{how}: {error}"));
        assert!(!session.handle.pad_voice_playing(1), "{how}");
        // The audio thread catches up, and the app's next tick passes the stop on.
        heard(&mut engine, 1);
        session.handle.send_waiting_stops();
        let last = heard(&mut engine, 30);
        assert!((last - MIC).abs() < 1e-3, "{how}: {last}");
        assert!(!session.handle.sending(), "{how}");
    }
}

#[test]
fn a_stop_that_waited_goes_before_what_was_pressed_after_it() {
    for (how, end) in ENDS {
        let (mut engine, mut session) = behind();
        end(&mut session).unwrap_or_else(|error| panic!("{how}: {error}"));
        heard(&mut engine, 1);
        // No tick in between: the press itself passes the stop on first. Pad 2 plays over others,
        // so it is not what ends pad 1.
        session.pads.set_mode(2, PlayMode::Overlap).expect("mode");
        play_pad(&mut session, 2).expect("play");
        heard(&mut engine, 1);
        assert!(session.handle.pad_voice_playing(2), "{how}: pad 2 plays");
        assert!(
            !session.handle.pad_voice_playing(1),
            "{how}: pad 1 does not"
        );
        let last = heard(&mut engine, 30);
        assert!((last - MIC).abs() < 1e-3, "{how}: {last}");
    }
}

#[test]
fn many_stops_with_the_queue_full_take_no_more_room() {
    let (mut engine, mut session) = behind();
    for _ in 0..1_000 {
        session.handle.stop_pad(1);
        session.handle.stop_send();
        session.handle.stop_preview();
        session.handle.stop_all();
    }
    heard(&mut engine, 1);
    play_pad(&mut session, 2).expect("there is room again");
    heard(&mut engine, 1);
    assert!(session.handle.send_player_playing());
}

/// The stop waits outside the queue, and the audio thread, which knows nothing of it yet, goes on
/// reporting the pad as playing.
#[test]
fn a_pad_pressed_again_after_a_stop_that_waits_starts_again() {
    let (mut engine, mut session) = behind();
    let stopped = play_pad(&mut session, 1).expect("stop");
    assert_eq!(stopped, ActionEvent::StoppedPad { slot: 1 });
    heard(&mut engine, 1);
    assert!(!session.handle.pad_voice_playing(1), "it was asked to stop");
    let started = play_pad(&mut session, 1).expect("start");
    assert_eq!(started, ActionEvent::PlayingPad { slot: 1 });
    assert_eq!(
        heard(&mut engine, 30),
        PAD,
        "it plays, and the mic is muted"
    );
    assert!(session.handle.pad_voice_playing(1));
}

/// A press can also land between two steps of the audio thread: it has taken the last command and
/// not reported yet, or reports while the next command is on its way.
#[test]
fn every_second_press_stops_a_loop_however_the_audio_thread_is_timed() {
    let (mut engine, mut session) = behind();
    heard(&mut engine, 1);
    stop_all(&mut session).expect("stop");
    let done = AtomicBool::new(false);
    thread::scope(|scope| {
        scope.spawn(|| {
            let mut out = [0.0; 16];
            while !done.load(Ordering::Acquire) {
                engine.render_virtual_mic(&mut out);
            }
        });
        for press in 0..20_000 {
            let event = loop {
                match play_pad(&mut session, 1) {
                    Ok(event) => break event,
                    // Full for a moment: the press did nothing, and the person presses again.
                    Err(_) => thread::yield_now(),
                }
            };
            session.handle.collect_garbage();
            let expected = if press % 2 == 0 {
                ActionEvent::PlayingPad { slot: 1 }
            } else {
                ActionEvent::StoppedPad { slot: 1 }
            };
            if event != expected {
                done.store(true, Ordering::Release);
            }
            assert_eq!(event, expected, "press {press}");
        }
        done.store(true, Ordering::Release);
    });
}

#[test]
fn a_pad_that_ended_by_itself_is_no_longer_asked_for() {
    let (mut engine, mut session) = behind();
    heard(&mut engine, 1);
    stop_all(&mut session).expect("stop");
    session.pads.set_mode(2, PlayMode::Stop).expect("mode");
    play_pad(&mut session, 2).expect("play");
    assert!(session.handle.pad_voice_playing(2), "asked for");
    heard(&mut engine, 1);
    assert!(session.handle.pad_voice_playing(2), "playing");
    heard(&mut engine, 5);
    assert!(!session.handle.pad_voice_playing(2), "ended");
}
