//! A play can start a moment after it was asked for, once the game's talk key is down. What the
//! person does in that moment counts.

mod common;

use common::{clip, BLOCK};
use ringpad_core::actions::{
    ask, clear_pad, play_asked, play_pad, set_pad_mode, stop_all, ActionError, ActionEvent, Session,
};
use ringpad_core::delayed::Sound;
use ringpad_core::engine::{Engine, EngineConfig};
use ringpad_core::pads::PlayMode;

const RATE: u32 = 48_000;
const MIC: f32 = 0.25;
const PAD: f32 = 0.5;
const CLIP: f32 = 0.125;

type Cancel = fn(&mut Session) -> Result<(), ActionError>;

/// What ends pad 1 before its sound has started.
const CANCELS: [(&str, Cancel); 3] = [
    ("stopped", |session| stop_all(session).map(|_| ())),
    ("cleared", |session| clear_pad(session, 1)),
    ("mode changed", |session| {
        set_pad_mode(session, 1, PlayMode::Overlap)
    }),
];

/// Pads 1 and 2 loop and mute the mic, and a clip is loaded.
fn board() -> (Engine, Session) {
    let mut config = EngineConfig::new(RATE, RATE, Some(RATE), RATE);
    config.send_volume = 1.0;
    config.ducking = false;
    let (engine, handle) = Engine::new(config);
    let mut session = Session::new(handle);
    for slot in [1, 2] {
        let sound = clip(&vec![PAD; BLOCK * 3]);
        session.pads.store(slot, sound, "pad").expect("store");
        session.pads.set_mode(slot, PlayMode::Loop).expect("mode");
        session.pads.set_mute_mic(slot, true).expect("mute");
    }
    let sound = clip(&vec![CLIP; BLOCK * 100]);
    session.handle.load_send_clip(sound).expect("load");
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

fn assert_heard(engine: &mut Engine, expected: f32, what: &str) {
    let last = heard(engine, 30);
    assert!((last - expected).abs() < 1e-3, "{what}: {last}");
}

#[test]
fn a_pad_ended_before_its_sound_starts_never_starts_and_leaves_the_mic_alone() {
    for (how, cancel) in CANCELS {
        let (mut engine, mut session) = board();
        let asked = ask(&mut session, Sound::Pad(1)).expect("audio runs");
        cancel(&mut session).expect("cancel");
        let event = play_asked(&mut session, asked).expect("play");
        assert_heard(&mut engine, MIC, how);
        assert!(!session.handle.sending(), "{how}");
        assert_eq!(event, ActionEvent::Cancelled, "{how}");
    }
}

#[test]
fn a_stop_cancels_the_clip_too() {
    let (mut engine, mut session) = board();
    let asked = ask(&mut session, Sound::Clip).expect("audio runs");
    stop_all(&mut session).expect("stop");
    play_asked(&mut session, asked).expect("play");
    assert_heard(&mut engine, MIC, "the clip");
}

#[test]
fn a_play_nobody_cancelled_starts() {
    let (mut engine, mut session) = board();
    let asked = ask(&mut session, Sound::Pad(1)).expect("audio runs");
    assert_heard(&mut engine, MIC, "not yet");
    let event = play_asked(&mut session, asked).expect("play");
    assert_eq!(event, ActionEvent::PlayingPad { slot: 1 });
    assert_heard(&mut engine, PAD, "the pad, with the mic muted");

    let (mut engine, mut session) = board();
    let asked = ask(&mut session, Sound::Clip).expect("audio runs");
    let event = play_asked(&mut session, asked).expect("play");
    assert_eq!(event, ActionEvent::SendingClip);
    assert_heard(&mut engine, MIC + CLIP, "the clip over the mic");
}

#[test]
fn only_what_was_asked_for_before_the_stop_is_cancelled() {
    let (mut engine, mut session) = board();
    let first = ask(&mut session, Sound::Pad(1)).expect("audio runs");
    stop_all(&mut session).expect("stop");
    let second = ask(&mut session, Sound::Pad(1)).expect("audio runs");
    play_asked(&mut session, first).expect("play");
    assert_heard(&mut engine, MIC, "the first press");
    play_asked(&mut session, second).expect("play");
    assert_heard(&mut engine, PAD, "the press after the stop");
}

#[test]
fn ending_one_pad_cancels_no_other_pad_and_not_the_clip() {
    let others: [(Cancel, &str); 2] = [
        (|session| clear_pad(session, 1), "cleared"),
        (
            |session| set_pad_mode(session, 1, PlayMode::Stop),
            "mode changed",
        ),
    ];
    for (cancel, how) in others {
        for (sound, expected) in [(Sound::Pad(2), PAD), (Sound::Clip, MIC + CLIP)] {
            let (mut engine, mut session) = board();
            let asked = ask(&mut session, sound).expect("audio runs");
            cancel(&mut session).expect("cancel");
            play_asked(&mut session, asked).expect("play");
            assert_heard(&mut engine, expected, how);
        }
    }
}

#[test]
fn with_audio_stopped_there_is_no_play_to_wait_for() {
    let (engine, mut session) = board();
    drop(engine);
    assert!(ask(&mut session, Sound::Pad(1)).is_none());
    assert!(ask(&mut session, Sound::Clip).is_none());
    // As before, the press itself is no error.
    play_pad(&mut session, 1).expect("play");
}
