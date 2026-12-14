//! Clearing a pad, or changing what a press does to it, while it sounds. Both stop it like Stop
//! does, in whichever lane it plays, and leave every other sound alone.

mod common;

use common::{assert_all_approx, clip, BLOCK};
use ringpad_core::actions::{
    clear_pad, play_pad, send_last, set_pad_mode, set_pad_volume, stop_all, ActionError, Session,
};
use ringpad_core::engine::{Engine, EngineConfig};
use ringpad_core::pads::PlayMode;
use ringpad_core::voices::STOP_FADE_SAMPLES;

const RATE: u32 = 48_000;
const LEVEL: f32 = 0.8;
const FADE: usize = STOP_FADE_SAMPLES as usize;
const EVERY_MODE: [PlayMode; 4] = [
    PlayMode::Restart,
    PlayMode::Overlap,
    PlayMode::Stop,
    PlayMode::Loop,
];
/// The steepest a level may move between two samples without being a click: no steeper than a
/// full-scale wave at 20 Hz, the lowest note people hear (see `live_volume.rs`).
const CLICK_STEP: f32 = std::f32::consts::TAU * 20.0 / RATE as f32;

type End = fn(&mut Session) -> Result<(), ActionError>;

/// The two ways a pad is taken away under a sound, for pad 1.
const ENDS: [(&str, End); 2] = [
    ("cleared", |session| clear_pad(session, 1)),
    ("its mode changed", |session| {
        let now = session.pads.get(1)?.expect("pad").mode;
        let other = if now == PlayMode::Overlap {
            PlayMode::Restart
        } else {
            PlayMode::Overlap
        };
        set_pad_mode(session, 1, other)
    }),
];

fn start() -> (Engine, Session) {
    let mut config = EngineConfig::new(RATE, RATE, None, RATE);
    config.send_volume = 1.0;
    config.monitor_volume = 1.0;
    let (engine, handle) = Engine::new(config);
    (engine, Session::new(handle))
}

fn fill(session: &mut Session, slot: usize, level: f32, mode: PlayMode) {
    session
        .pads
        .store(slot, clip(&vec![level; BLOCK * 200]), "pad")
        .expect("store");
    session.pads.set_mode(slot, mode).expect("mode");
}

fn render(engine: &mut Engine, blocks: usize) -> Vec<f32> {
    let mut heard = vec![0.0; BLOCK * blocks];
    for block in heard.chunks_mut(BLOCK) {
        engine.render_virtual_mic(block);
    }
    heard
}

fn largest_step(samples: &[f32]) -> f32 {
    samples
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0, f32::max)
}

#[test]
fn it_fades_out_exactly_like_stop_in_every_mode() {
    for mode in EVERY_MODE {
        let heard = |end: End| {
            let (mut engine, mut session) = start();
            fill(&mut session, 1, LEVEL, mode);
            play_pad(&mut session, 1).expect("play");
            let mut heard = render(&mut engine, 5);
            assert_all_approx(&heard, LEVEL, 1e-6);
            end(&mut session).expect("end");
            heard.extend(render(&mut engine, 5));
            assert!(!session.handle.sending(), "{mode:?}: it counts as stopped");
            assert!(!session.handle.send_player_playing());
            assert!(!session.handle.pad_voice_playing(1));
            heard
        };
        let stopped = heard(|session| stop_all(session).map(|_| ()));
        for (how, end) in ENDS {
            let ended = heard(end);
            assert_eq!(ended, stopped, "{mode:?}, {how}");
            assert!(largest_step(&ended) <= CLICK_STEP, "{mode:?}, {how}");
            assert_all_approx(&ended[BLOCK * 5 + FADE..], 0.0, 0.0);
        }
    }
}

#[test]
fn it_stops_in_the_headphones_too() {
    for (how, end) in ENDS {
        let (mut engine, mut session) = start();
        fill(&mut session, 1, LEVEL, PlayMode::Restart);
        play_pad(&mut session, 1).expect("play");
        let mut heard = Vec::new();
        for block in 0..40 {
            if block == 20 {
                assert!(heard.ends_with(&[LEVEL; 8]), "{how}: it was heard");
                end(&mut session).expect("end");
            }
            engine.render_virtual_mic(&mut [0.0; BLOCK]);
            let mut out = [0.0; BLOCK];
            engine.render_headphones(&mut out);
            heard.extend(out);
        }
        assert_all_approx(&heard[BLOCK * 35..], 0.0, 1e-6);
    }
}

#[test]
fn only_that_pad_stops() {
    for (how, end) in ENDS {
        // Another pad on the send player, and one on a voice.
        let (mut engine, mut session) = start();
        fill(&mut session, 1, 0.1, PlayMode::Restart);
        fill(&mut session, 2, 0.2, PlayMode::Restart);
        fill(&mut session, 3, 0.4, PlayMode::Loop);
        play_pad(&mut session, 1).expect("play");
        play_pad(&mut session, 2).expect("takes the send player");
        play_pad(&mut session, 3).expect("play");
        render(&mut engine, 2);
        end(&mut session).expect("end");
        assert_all_approx(&render(&mut engine, 5), 0.6, 1e-6);
        assert!(session.handle.pad_voice_playing(3), "{how}");

        // The clip, and the test tone, after the pad had the send player.
        let (mut engine, mut session) = start();
        fill(&mut session, 1, 0.1, PlayMode::Restart);
        let sound = clip(&vec![0.5; BLOCK * 200]);
        session.handle.load_send_clip(sound.clone()).expect("load");
        play_pad(&mut session, 1).expect("play");
        render(&mut engine, 2);
        send_last(&mut session).expect("send");
        render(&mut engine, 2);
        end(&mut session).expect("end");
        assert_all_approx(&render(&mut engine, 5), 0.5, 1e-6);
        session.handle.play_send_clip(sound).expect("tone");
        render(&mut engine, 2);
        end(&mut session).ok();
        assert_all_approx(&render(&mut engine, 5), 0.5, 1e-6);
    }
}

#[test]
fn a_pad_under_others_leaves_them_playing() {
    for (how, end) in ENDS {
        let (mut engine, mut session) = start();
        fill(&mut session, 1, 0.2, PlayMode::Restart);
        fill(&mut session, 2, 0.4, PlayMode::Loop);
        play_pad(&mut session, 1).expect("play");
        play_pad(&mut session, 2).expect("play over it");
        assert_all_approx(&render(&mut engine, 2), 0.6, 1e-6);
        end(&mut session).expect("end");
        let heard = render(&mut engine, 5);
        assert_all_approx(&heard[FADE..], 0.4, 1e-6);
        assert!(session.handle.sending(), "{how}: pad 2 still sounds");
        assert!(session.handle.pad_voice_playing(2), "{how}");
    }
}

#[test]
fn a_pad_that_was_not_heard_yet_leaves_nothing() {
    for (how, end) in ENDS {
        for mode in EVERY_MODE {
            let (mut engine, mut session) = start();
            fill(&mut session, 1, LEVEL, mode);
            play_pad(&mut session, 1).expect("play");
            end(&mut session).expect("end");
            assert!(
                render(&mut engine, 3).iter().all(|sample| *sample == 0.0),
                "{mode:?}, {how}"
            );
        }
    }
}

#[test]
fn the_pad_plays_again_the_new_way_and_the_bank_is_right() {
    let (mut engine, mut session) = start();
    fill(&mut session, 1, LEVEL, PlayMode::Restart);
    play_pad(&mut session, 1).expect("play");
    render(&mut engine, 2);
    set_pad_mode(&mut session, 1, PlayMode::Loop).expect("mode");
    set_pad_volume(&mut session, 1, 0.5).expect("volume");
    render(&mut engine, 2);
    play_pad(&mut session, 1).expect("play");
    assert_all_approx(&render(&mut engine, 2), LEVEL * 0.5, 1e-6);
    assert!(session.handle.pad_voice_playing(1));
    clear_pad(&mut session, 1).expect("clear");
    assert!(session.pads.get(1).expect("slot").is_none());
    assert!(clear_pad(&mut session, 99).is_err());
    assert!(set_pad_mode(&mut session, 99, PlayMode::Loop).is_err());
}
