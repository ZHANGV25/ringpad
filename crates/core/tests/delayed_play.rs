//! A play can start a moment after it was asked for, once the game's talk key is down. What the
//! person does in that moment counts.

mod common;

use common::{clip, BLOCK};
use ringpad_core::actions::{
    ask, clear_pad, play_asked, play_pad, save_current_to_pad, set_pad_mode, stop_all, ActionError,
    ActionEvent, Session,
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

/// Pads 3 and 4 play alone, pad 5 over others. Pads 1 and 2 loop and mute the mic. All that sounds
/// together stays below full scale, so the limiter never touches what is measured.
fn mixed_board() -> (Engine, Session) {
    let (engine, mut session) = board();
    for (slot, level, mode) in [
        (3, 0.2, PlayMode::Restart),
        (4, 0.4, PlayMode::Restart),
        (5, 0.0625, PlayMode::Overlap),
    ] {
        let sound = clip(&vec![level; BLOCK * 100]);
        session.pads.store(slot, sound, "pad").expect("store");
        session.pads.set_mode(slot, mode).expect("mode");
    }
    (engine, session)
}

/// Presses `first` and then `second` while the talk key goes down. Their threads wake in either
/// order, and the audio runs on in between.
fn press_both(first: usize, second: usize, expected: f32, what: &str) {
    for second_wakes_first in [false, true] {
        let (mut engine, mut session) = mixed_board();
        let mut waiting: Vec<_> = [first, second]
            .into_iter()
            .filter_map(|slot| ask(&mut session, Sound::Pad(slot)))
            .collect();
        if second_wakes_first {
            waiting.reverse();
        }
        for asked in waiting {
            play_asked(&mut session, asked).expect("play");
            heard(&mut engine, 3);
        }
        let what = format!("{what}, second wakes first: {second_wakes_first}");
        assert_heard(&mut engine, expected, &what);
    }
}

#[test]
fn of_two_pads_that_play_alone_the_last_one_pressed_plays() {
    press_both(3, 4, MIC + 0.4, "3 then 4");
    press_both(4, 3, MIC + 0.2, "4 then 3");
    press_both(3, 3, MIC + 0.2, "3 twice");
}

#[test]
fn a_loop_pressed_twice_before_it_starts_is_never_heard() {
    let (mut engine, mut session) = mixed_board();
    let waiting = [(); 2].map(|()| ask(&mut session, Sound::Pad(1)));
    for asked in waiting.into_iter().flatten() {
        play_asked(&mut session, asked).expect("play");
        assert_heard(&mut engine, MIC, "a loop twice");
    }
    // The two presses are settled: the next one starts it.
    let asked = ask(&mut session, Sound::Pad(1)).expect("a start");
    play_asked(&mut session, asked).expect("play");
    assert_heard(&mut engine, PAD, "a third press");
}

#[test]
fn a_pad_over_others_is_not_cut_by_the_one_pressed_before_it() {
    press_both(3, 5, MIC + 0.2 + 0.0625, "alone, then over it");
    press_both(5, 3, MIC + 0.2, "over others, then alone");
    press_both(3, 1, PAD + 0.2, "alone, then a loop");
    press_both(1, 5, PAD + 0.0625, "a loop, then over it");
    press_both(5, 5, MIC + 0.0625 * 2.0, "two copies");
}

#[test]
fn the_clip_and_a_pad_that_plays_alone_replace_each_other() {
    for (sounds, expected) in [
        ([Sound::Clip, Sound::Pad(3)], MIC + 0.2),
        ([Sound::Pad(3), Sound::Clip], MIC + CLIP),
    ] {
        let (mut engine, mut session) = mixed_board();
        let waiting = sounds.map(|sound| ask(&mut session, sound));
        for asked in waiting.into_iter().flatten().rev() {
            play_asked(&mut session, asked).expect("play");
            heard(&mut engine, 3);
        }
        assert_heard(&mut engine, expected, &format!("{sounds:?}"));
    }
}

/// Nothing starts, so there is nothing to hold the talk key for.
#[test]
fn a_press_that_stops_a_loop_does_so_at_once() {
    let (mut engine, mut session) = mixed_board();
    let asked = ask(&mut session, Sound::Pad(1)).expect("a start");
    play_asked(&mut session, asked).expect("play");
    assert_heard(&mut engine, PAD, "it loops");
    assert!(ask(&mut session, Sound::Pad(1)).is_none());
    assert_heard(&mut engine, MIC, "it stopped");
    // And the next press starts it again.
    let asked = ask(&mut session, Sound::Pad(1)).expect("a start");
    play_asked(&mut session, asked).expect("play");
    assert_heard(&mut engine, PAD, "it loops again");
}

#[test]
fn a_press_with_nothing_to_play_cancels_nothing() {
    let (mut engine, mut session) = mixed_board();
    session.handle.load_send_clip(clip(&[])).expect("unload");
    let asked = ask(&mut session, Sound::Pad(4)).expect("a start");
    assert!(ask(&mut session, Sound::Clip).is_none(), "no clip");
    assert!(ask(&mut session, Sound::Pad(9)).is_none(), "an empty pad");
    play_asked(&mut session, asked).expect("play");
    assert_heard(&mut engine, MIC + 0.4, "pad 4");
}

/// Clip is pressed again before the sent one has started. Nobody has checked the new one yet.
#[test]
fn send_sends_the_clip_that_was_loaded_when_it_was_pressed() {
    let (mut engine, mut session) = board();
    let asked = ask(&mut session, Sound::Clip).expect("audio runs");
    let newer = clip(&vec![0.0625; BLOCK * 100]);
    session
        .handle
        .load_send_clip(newer.clone())
        .expect("load the newer one");
    session.handle.play_preview_clip(newer).expect("preview");
    let event = play_asked(&mut session, asked).expect("play");
    assert_eq!(event, ActionEvent::SendingClip);
    assert_heard(&mut engine, MIC + CLIP, "the clip that was sent");
    engine.render_headphones(&mut [0.0; BLOCK]);
    assert!(
        session.handle.previewing(),
        "the newer one is still checked"
    );
    // The newer one is the loaded one, for the next press.
    let asked = ask(&mut session, Sound::Clip).expect("audio runs");
    play_asked(&mut session, asked).expect("play");
    assert_heard(&mut engine, MIC + 0.0625, "the newer clip");
}

/// A clip is saved, or a file added, over a pad that was just pressed.
#[test]
fn a_pad_plays_the_sound_it_had_when_it_was_pressed() {
    for (slot, mode, sound) in [(3, PlayMode::Restart, 0.2), (5, PlayMode::Overlap, 0.0625)] {
        let (mut engine, mut session) = mixed_board();
        let asked = ask(&mut session, Sound::Pad(slot)).expect("audio runs");
        let newer = clip(&vec![0.4; BLOCK * 100]);
        session.pads.store(slot, newer, "new").expect("store");
        session.pads.set_mode(slot, mode).expect("mode");
        // The pad itself stays, so a volume set by now counts.
        session.pads.set_volume(slot, 0.5).expect("volume");
        play_asked(&mut session, asked).expect("play");
        let what = format!("{mode:?}");
        assert_heard(&mut engine, MIC + sound * 0.5, &what);
        stop_all(&mut session).expect("stop");
        let asked = ask(&mut session, Sound::Pad(slot)).expect("audio runs");
        play_asked(&mut session, asked).expect("play");
        assert_heard(&mut engine, MIC + 0.4 * 0.5, &what);
    }
}

/// Save does not wait for the talk key, so no other clip can get in between.
#[test]
fn save_stores_the_clip_that_is_loaded_when_it_is_pressed() {
    let (_engine, mut session) = board();
    let loaded = session.handle.current_send_clip();
    ask(&mut session, Sound::Clip).expect("audio runs");
    save_current_to_pad(&mut session, 3).expect("save");
    let newer = clip(&[0.0625; BLOCK]);
    session.handle.load_send_clip(newer).expect("load");
    let pad = session.pads.get(3).expect("a slot").expect("filled");
    assert_eq!(pad.clip, loaded);
}

/// The pad in front of it cuts the loop, so the press starts it again, as it would with no lead.
#[test]
fn a_loop_pressed_behind_a_waiting_sound_that_plays_alone_starts_again() {
    const LOOP: f32 = PAD * 0.5;
    for (sound, level) in [(Sound::Pad(3), 0.2), (Sound::Clip, CLIP)] {
        for loop_wakes_first in [false, true] {
            let what = format!("{sound:?}, loop wakes first: {loop_wakes_first}");
            let (mut engine, mut session) = mixed_board();
            // The old round fades out as the new one starts: both together stay below full scale.
            session.pads.set_volume(1, 0.5).expect("volume");
            play_pad(&mut session, 1).expect("loop");
            assert_heard(&mut engine, LOOP, &what);
            let alone = ask(&mut session, sound).expect("a start");
            let again = ask(&mut session, Sound::Pad(1)).expect("a start, not a stop");
            assert_heard(&mut engine, LOOP, &what);
            let mut waiting = [alone, again];
            if loop_wakes_first {
                waiting.reverse();
            }
            for asked in waiting {
                play_asked(&mut session, asked).expect("play");
                heard(&mut engine, 3);
            }
            assert_heard(&mut engine, LOOP + level, &what);
            // Nothing that plays alone waits any more, so this press stops it.
            assert!(ask(&mut session, Sound::Pad(1)).is_none(), "{what}");
            assert_heard(&mut engine, MIC + level, &what);
        }
    }
}

/// The sound in front of it is cancelled, so nothing cuts the loop: the press stops it after all.
#[test]
fn a_loop_pressed_behind_a_cancelled_sound_stops() {
    let (mut engine, mut session) = mixed_board();
    play_pad(&mut session, 1).expect("loop");
    ask(&mut session, Sound::Pad(3)).expect("a start");
    let again = ask(&mut session, Sound::Pad(1)).expect("waits with it");
    clear_pad(&mut session, 3).expect("clear");
    play_asked(&mut session, again).expect("play");
    assert_heard(&mut engine, MIC, "the loop");
}
