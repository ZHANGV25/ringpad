//! "Mute my mic while this pad plays", on made-up audio: a steady mic, so its level can be read off
//! the output, and pads of digital silence, so nothing else is in it.

mod common;

use common::{assert_all_approx, assert_approx, clip, BLOCK};
use ringpad_core::actions::{
    clear_pad, play_pad, send_last, set_pad_mode, set_pad_mute_mic, stop_all, Session,
};
use ringpad_core::engine::{Engine, EngineConfig};
use ringpad_core::pads::PlayMode;
use ringpad_core::voices::MAX_VOICES;

const RATE: u32 = 48_000;
const MIC: f32 = 0.3;
/// Blocks (10 ms each) after which a muted mic is back for certain: it takes 150 ms.
const BACK: usize = 20;
const EVERY_MODE: [PlayMode; 4] = [
    PlayMode::Restart,
    PlayMode::Overlap,
    PlayMode::Stop,
    PlayMode::Loop,
];
/// The steepest a level may move between two samples without being a click: no steeper than a
/// full-scale wave at 20 Hz, the lowest note people hear (see `live_volume.rs`).
const CLICK_STEP: f32 = std::f32::consts::TAU * 20.0 / RATE as f32;

/// A session whose mic has been on long enough to come out at its full level.
fn talking(ducking: bool) -> (Engine, Session) {
    let mut config = EngineConfig::new(RATE, RATE, Some(RATE), RATE);
    config.send_volume = 1.0;
    config.ducking = ducking;
    let (mut engine, handle) = Engine::new(config);
    let session = Session::new(handle);
    speak(&mut engine, 10);
    assert_all_approx(&speak(&mut engine, 1), MIC, 1e-6);
    (engine, session)
}

/// The person talks for `blocks` blocks; returns what the team hears.
fn speak(engine: &mut Engine, blocks: usize) -> Vec<f32> {
    let mut heard = Vec::new();
    for _ in 0..blocks {
        engine.on_mic(&[MIC; BLOCK]);
        let mut out = [0.0; BLOCK];
        engine.render_virtual_mic(&mut out);
        heard.extend(out);
    }
    heard
}

fn fill(session: &mut Session, slot: usize, blocks: usize, mode: PlayMode, mute_mic: bool) {
    session
        .pads
        .store(slot, clip(&vec![0.0; BLOCK * blocks]), "pad")
        .expect("store");
    session.pads.set_mode(slot, mode).expect("mode");
    session.pads.set_mute_mic(slot, mute_mic).expect("mute");
}

fn largest_step(samples: &[f32]) -> f32 {
    samples
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0, f32::max)
}

// ---- off and on

#[test]
fn a_pad_leaves_the_mic_alone_unless_told_otherwise() {
    for mode in EVERY_MODE {
        let (mut engine, mut session) = talking(false);
        session
            .pads
            .store(1, clip(&vec![0.0; BLOCK * 10]), "pad")
            .expect("store");
        session.pads.set_mode(1, mode).expect("mode");
        assert!(!session.pads.get(1).expect("slot").expect("pad").mute_mic);
        play_pad(&mut session, 1).expect("play");
        assert_all_approx(&speak(&mut engine, 8), MIC, 1e-6);
    }
}

#[test]
fn the_mic_fades_out_and_stays_out_for_as_long_as_the_pad_sounds() {
    for mode in EVERY_MODE {
        let (mut engine, mut session) = talking(false);
        fill(&mut session, 1, 100, mode, true);
        play_pad(&mut session, 1).expect("play");
        let heard = speak(&mut engine, 100);
        assert!(
            heard[0] > MIC * 0.9,
            "{mode:?}: it fades, it does not stop dead"
        );
        // The limit is for a full-scale sound, so a mic at 0.3 gets 0.3 of it.
        assert!(
            largest_step(&heard[..BLOCK * 99]) <= CLICK_STEP * MIC,
            "{mode:?}"
        );
        assert_all_approx(&heard[BLOCK * 2..], 0.0, 1e-6);
    }
}

#[test]
fn the_pad_itself_is_not_changed_and_has_the_whole_room() {
    let (mut engine, mut session) = talking(false);
    session
        .pads
        .store(1, clip(&vec![0.9; BLOCK * 200]), "pad")
        .expect("store");
    session.pads.set_mute_mic(1, true).expect("mute");
    play_pad(&mut session, 1).expect("play");
    speak(&mut engine, 180);
    // Under a voice at 0.3 the limiter would hold this pad at 0.7.
    assert_all_approx(&speak(&mut engine, 10), 0.9, 1e-4);
}

#[test]
fn it_works_the_same_with_lower_my_voice_on() {
    let (mut engine, mut session) = talking(true);
    fill(&mut session, 1, 20, PlayMode::Restart, true);
    play_pad(&mut session, 1).expect("play");
    assert_all_approx(&speak(&mut engine, 20)[BLOCK * 2..], 0.0, 1e-6);
    let back = speak(&mut engine, BACK);
    assert!(largest_step(&back) <= CLICK_STEP);
    assert_all_approx(&back[BLOCK * (BACK - 1)..], MIC, 1e-6);
}

// ---- every way the mic comes back

/// How a pad that mutes the mic stops sounding.
type Ending = (&'static str, &'static [PlayMode], fn(&mut Session));

const PRESSED_OFF: &[PlayMode] = &[PlayMode::Stop, PlayMode::Loop];

/// Pad 1 mutes the mic and is sounding. Pad 2 plays alone and does not mute, and a clip is loaded.
const ENDINGS: &[Ending] = &[
    ("pressed again", PRESSED_OFF, |session| {
        play_pad(session, 1).expect("press");
    }),
    ("stop all", &EVERY_MODE, |session| {
        stop_all(session).expect("stop all");
    }),
    ("stop sending", &EVERY_MODE, |session| {
        session.handle.stop_send().expect("stop");
    }),
    ("another pad that plays alone", &EVERY_MODE, |session| {
        play_pad(session, 2).expect("press");
    }),
    ("the clip is sent", &EVERY_MODE, |session| {
        send_last(session).expect("send");
    }),
    ("the test tone", &EVERY_MODE, |session| {
        session
            .handle
            .play_send_clip(clip(&[0.0; BLOCK]))
            .expect("tone");
    }),
    ("it is cleared", &EVERY_MODE, |session| {
        clear_pad(session, 1).expect("clear");
    }),
    ("its play mode is changed", &EVERY_MODE, |session| {
        let now = session.pads.get(1).expect("slot").expect("pad").mode;
        let other = if now == PlayMode::Loop {
            PlayMode::Restart
        } else {
            PlayMode::Loop
        };
        set_pad_mode(session, 1, other).expect("mode");
    }),
    ("the setting is turned off", &EVERY_MODE, |session| {
        set_pad_mute_mic(session, 1, false).expect("off");
    }),
];

#[test]
fn the_mic_comes_back_smoothly_however_the_pad_stops() {
    for (how, modes, end) in ENDINGS {
        for mode in *modes {
            let (mut engine, mut session) = talking(false);
            session
                .handle
                .load_send_clip(clip(&vec![0.0; BLOCK * 5]))
                .expect("load");
            fill(&mut session, 1, 500, *mode, true);
            fill(&mut session, 2, 5, PlayMode::Restart, false);
            play_pad(&mut session, 1).expect("play");
            let muted = speak(&mut engine, 10);
            assert_all_approx(&muted[BLOCK * 9..], 0.0, 1e-6);

            end(&mut session);
            let back = speak(&mut engine, BACK);
            assert!(
                largest_step(&back) <= CLICK_STEP * MIC,
                "{mode:?}, {how}: a jump"
            );
            assert!(
                back.windows(2).all(|pair| pair[1] >= pair[0]),
                "{mode:?}, {how}: it only rises"
            );
            assert_all_approx(&back[BLOCK * (BACK - 1)..], MIC, 1e-6);
            assert!(
                session.handle.mic_open(),
                "{mode:?}, {how}: the person's own switch was never touched"
            );
        }
    }
}

#[test]
fn the_mic_comes_back_when_the_sound_ends_by_itself() {
    for mode in [PlayMode::Restart, PlayMode::Overlap, PlayMode::Stop] {
        let (mut engine, mut session) = talking(false);
        // It ends in the middle of a block.
        session
            .pads
            .store(1, clip(&vec![0.0; BLOCK * 10 + 100]), "pad")
            .expect("store");
        session.pads.set_mode(1, mode).expect("mode");
        session.pads.set_mute_mic(1, true).expect("mute");
        play_pad(&mut session, 1).expect("play");
        let muted = speak(&mut engine, 10);
        assert_all_approx(&muted[BLOCK * 2..], 0.0, 1e-6);
        let back = speak(&mut engine, BACK + 1);
        assert_all_approx(&back[..100], 0.0, 1e-6);
        assert!(largest_step(&back) <= CLICK_STEP * MIC, "{mode:?}");
        assert_all_approx(&back[BLOCK * BACK..], MIC, 1e-6);
    }
}

#[test]
fn the_mic_comes_back_when_newer_sounds_push_the_pad_out() {
    let (mut engine, mut session) = talking(false);
    fill(&mut session, 1, 500, PlayMode::Loop, true);
    fill(&mut session, 2, 500, PlayMode::Overlap, false);
    play_pad(&mut session, 1).expect("play");
    speak(&mut engine, 5);
    for _ in 0..MAX_VOICES {
        assert_approx(speak(&mut engine, 1)[BLOCK - 1], 0.0, 1e-6);
        play_pad(&mut session, 2).expect("play");
    }
    assert_all_approx(&speak(&mut engine, BACK)[BLOCK * (BACK - 1)..], MIC, 1e-6);
}

#[test]
fn a_pad_stopped_before_it_was_heard_never_touches_the_mic() {
    let (mut engine, mut session) = talking(false);
    fill(&mut session, 1, 500, PlayMode::Loop, true);
    play_pad(&mut session, 1).expect("play");
    play_pad(&mut session, 1).expect("stop");
    fill(&mut session, 3, 500, PlayMode::Restart, true);
    play_pad(&mut session, 3).expect("play");
    stop_all(&mut session).expect("stop");
    assert_all_approx(&speak(&mut engine, 5), MIC, 1e-6);
}

#[test]
fn an_empty_sound_never_mutes() {
    let (mut engine, mut session) = talking(false);
    for (slot, mode) in [(1, PlayMode::Restart), (2, PlayMode::Loop)] {
        fill(&mut session, slot, 0, mode, true);
        play_pad(&mut session, slot).expect("play");
    }
    assert_all_approx(&speak(&mut engine, 5), MIC, 1e-6);
}

// ---- several pads

#[test]
fn the_mic_stays_out_until_the_last_pad_that_mutes_it_ends() {
    let (mut engine, mut session) = talking(false);
    // One in each lane, two copies of an overlap pad, and one that does not mute.
    fill(&mut session, 1, 10, PlayMode::Restart, true);
    fill(&mut session, 2, 20, PlayMode::Overlap, true);
    fill(&mut session, 3, 500, PlayMode::Loop, false);
    play_pad(&mut session, 1).expect("play");
    play_pad(&mut session, 2).expect("play");
    play_pad(&mut session, 3).expect("play");
    speak(&mut engine, 10);
    play_pad(&mut session, 2).expect("a second copy");
    // Pad 1 ended at block 10, the first copy of pad 2 at block 20, the second at block 30.
    assert_all_approx(&speak(&mut engine, 20), 0.0, 1e-6);
    // The loop without the setting still sounds, and does not hold the mic.
    assert_all_approx(&speak(&mut engine, BACK)[BLOCK * (BACK - 1)..], MIC, 1e-6);
    assert!(session.handle.pad_voice_playing(3));
}

#[test]
fn the_setting_can_be_changed_while_the_pad_sounds() {
    for mode in EVERY_MODE {
        let (mut engine, mut session) = talking(false);
        fill(&mut session, 1, 500, mode, false);
        play_pad(&mut session, 1).expect("play");
        assert_all_approx(&speak(&mut engine, 3), MIC, 1e-6);
        set_pad_mute_mic(&mut session, 1, true).expect("on");
        assert_all_approx(&speak(&mut engine, 5)[BLOCK * 2..], 0.0, 1e-6);
        set_pad_mute_mic(&mut session, 1, false).expect("off");
        assert_all_approx(&speak(&mut engine, BACK)[BLOCK * (BACK - 1)..], MIC, 1e-6);
        assert!(!session.pads.get(1).expect("slot").expect("pad").mute_mic);
    }
}

// ---- the person's own mute

#[test]
fn a_mic_the_person_turned_off_stays_off_when_the_pad_ends() {
    for before_the_pad in [true, false] {
        for mode in EVERY_MODE {
            let (mut engine, mut session) = talking(false);
            fill(&mut session, 1, 500, mode, true);
            if before_the_pad {
                session.handle.set_mic_open(false);
                speak(&mut engine, 2);
            }
            play_pad(&mut session, 1).expect("play");
            speak(&mut engine, 5);
            session.handle.set_mic_open(false);
            speak(&mut engine, 2);
            stop_all(&mut session).expect("stop");
            assert_all_approx(&speak(&mut engine, BACK), 0.0, 1e-6);
            assert!(!session.handle.mic_open());
            // And it is theirs to turn on again.
            session.handle.set_mic_open(true);
            assert_all_approx(&speak(&mut engine, 2)[BLOCK..], MIC, 1e-6);
        }
    }
}

#[test]
fn turning_the_mic_on_during_the_pad_waits_for_the_pad() {
    let (mut engine, mut session) = talking(false);
    fill(&mut session, 1, 500, PlayMode::Loop, true);
    session.handle.set_mic_open(false);
    play_pad(&mut session, 1).expect("play");
    speak(&mut engine, 5);
    session.handle.set_mic_open(true);
    assert_all_approx(&speak(&mut engine, 5), 0.0, 1e-6);
    play_pad(&mut session, 1).expect("stop");
    assert_all_approx(&speak(&mut engine, BACK)[BLOCK * (BACK - 1)..], MIC, 1e-6);
}

#[test]
fn the_setting_is_kept_when_audio_is_stopped() {
    let (engine, mut session) = talking(false);
    fill(&mut session, 1, 1, PlayMode::Loop, false);
    drop(engine);
    for turn in 0..200 {
        set_pad_mute_mic(&mut session, 1, turn % 2 == 0).expect("switch");
    }
    set_pad_mute_mic(&mut session, 1, true).expect("on");
    assert!(session.pads.get(1).expect("slot").expect("pad").mute_mic);
    stop_all(&mut session).expect("the queue still has room for a stop");
}
