//! The audio thread hands every clip it is done with back to the control thread, which frees it.
//! However many sounds are played, and however late the control thread tidies up, none is lost.

mod common;

use std::sync::Weak;

use common::{clip, BLOCK};
use ringpad_core::actions::{play_pad, play_tone, send_last, stop_all, Session};
use ringpad_core::engine::{Engine, EngineConfig};
use ringpad_core::pads::PlayMode;

const RATE: u32 = 48_000;
const SOUNDS: usize = 3_000;

type Play = fn(&mut Session, std::sync::Arc<[f32]>);

/// Every way a sound gets to the audio thread.
const WAYS: [(&str, Play); 5] = [
    ("a pad over others", |session, sound| {
        session.pads.store(1, sound, "pad").expect("store");
        session.pads.set_mode(1, PlayMode::Overlap).expect("mode");
        play_pad(session, 1).expect("play");
    }),
    ("a pad alone", |session, sound| {
        session.pads.store(2, sound, "pad").expect("store");
        play_pad(session, 2).expect("play");
    }),
    ("the clip", |session, sound| {
        session.handle.load_send_clip(sound).expect("load");
        send_last(session).expect("send");
    }),
    ("a preview", |session, sound| {
        session.handle.play_preview_clip(sound).expect("preview");
    }),
    ("the test tone", |session, sound| {
        play_tone(session, sound).expect("tone");
    }),
];

/// Plays `SOUNDS` new sounds, the audio thread taking them `at_once` at a time, and never tidies up
/// on the side. Returns the most that were in memory at any time, and how many still are when all
/// is stopped and tidied.
fn in_memory(play: Play, at_once: usize) -> (usize, usize) {
    let (mut engine, handle) = Engine::new(EngineConfig::new(RATE, RATE, None, RATE));
    let mut session = Session::new(handle);
    let mut alive: Vec<Weak<[f32]>> = Vec::new();
    let mut most = 0;
    let mut out = [0.0; BLOCK];
    let mut render = |engine: &mut Engine| {
        engine.render_virtual_mic(&mut out);
        engine.render_headphones(&mut out);
    };
    for number in 0..SOUNDS {
        let sound = clip(&[0.1; BLOCK * 3]);
        alive.push(std::sync::Arc::downgrade(&sound));
        play(&mut session, sound);
        if number % at_once == 0 {
            render(&mut engine);
        }
        alive.retain(|sound| sound.strong_count() > 0);
        most = most.max(alive.len());
    }
    stop_all(&mut session).expect("stop");
    // What stays on is replaced: the pads and the loaded clips.
    for slot in [1, 2] {
        let _ = session.pads.clear(slot);
    }
    let nothing = clip(&[]);
    session
        .handle
        .load_send_clip(nothing.clone())
        .expect("unload");
    session
        .handle
        .play_send_clip(nothing.clone())
        .expect("unload");
    session.handle.play_preview_clip(nothing).expect("unload");
    for _ in 0..20 {
        render(&mut engine);
        session.handle.collect_garbage();
    }
    alive.retain(|sound| sound.strong_count() > 0);
    (most, alive.len())
}

#[test]
fn every_sound_is_freed_again_however_many_play() {
    for at_once in [1, 20] {
        for (way, play) in WAYS {
            let (most, left) = in_memory(play, at_once);
            assert_eq!(left, 0, "{way}, {at_once} at once: never freed");
            assert!(most < 160, "{way}, {at_once} at once: {most} in memory");
        }
    }
}
