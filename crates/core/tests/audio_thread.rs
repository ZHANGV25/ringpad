//! The audio thread must not allocate or free memory while it applies pad changes: either can wait
//! on a lock, and a late block is heard as a crackle. This counts both on the thread that renders.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use common::{clip, BLOCK};
use ringpad_core::actions::{
    play_pad, play_tone, send_last, set_pad_mode, set_pad_mute_mic, set_pad_volume, stop_all,
    Session,
};
use ringpad_core::engine::{Engine, EngineConfig};
use ringpad_core::pads::PlayMode;

const RATE: u32 = 48_000;

thread_local! {
    static MEMORY_CALLS: Cell<usize> = const { Cell::new(0) };
}

struct Counting;

fn count() {
    let _ = MEMORY_CALLS.try_with(|calls| calls.set(calls.get() + 1));
}

// SAFETY: every call goes straight to the system allocator with the arguments it came with.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        System.alloc(layout)
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        count();
        System.dealloc(pointer, layout);
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count();
        System.realloc(pointer, layout, size)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Runs one round of audio callbacks and returns how often they allocated or freed.
fn memory_calls_in_a_block(engine: &mut Engine, out: &mut [f32], mic: &[f32]) -> usize {
    let before = MEMORY_CALLS.with(Cell::get);
    engine.on_mic(mic);
    engine.render_virtual_mic(out);
    engine.render_headphones(out);
    MEMORY_CALLS.with(Cell::get) - before
}

#[test]
fn pad_changes_never_allocate_or_free_on_the_audio_thread() {
    let mut counted = MEMORY_CALLS.with(Cell::get);
    drop(vec![1_u8; 64]);
    counted = MEMORY_CALLS.with(Cell::get) - counted;
    assert!(counted >= 2, "the counter works");

    let (mut engine, handle) = Engine::new(EngineConfig::new(RATE, RATE, Some(RATE), RATE));
    let mut session = Session::new(handle);
    let mic = vec![0.2; BLOCK];
    let mut out = vec![0.0; BLOCK];
    for (slot, mode) in [
        (1, PlayMode::Restart),
        (2, PlayMode::Overlap),
        (3, PlayMode::Stop),
        (4, PlayMode::Loop),
    ] {
        session
            .pads
            .store(slot, clip(&vec![0.5; BLOCK * 5]), "pad")
            .expect("store");
        session.pads.set_mode(slot, mode).expect("mode");
    }
    for turn in 0..200_usize {
        // The control thread's half, not counted: presses, slider moves and stops.
        for slot in 1..=4 {
            if turn % (slot + 2) == 0 {
                play_pad(&mut session, slot).expect("play");
            }
            set_pad_volume(&mut session, slot, (turn % 10) as f32 / 10.0).expect("volume");
            set_pad_mute_mic(&mut session, slot, turn % 7 < 3).expect("mute");
        }
        if turn % 7 == 5 {
            // Stops the pad, as clearing it does.
            let slot = 1 + turn % 4;
            let mode = session.pads.get(slot).expect("slot").expect("pad").mode;
            set_pad_mode(&mut session, slot, mode).expect("mode");
        }
        if turn % 50 == 49 {
            stop_all(&mut session).expect("stop");
        }
        let calls = memory_calls_in_a_block(&mut engine, &mut out, &mic);
        assert_eq!(calls, 0, "turn {turn}");
        session.handle.collect_garbage();
    }
}

type Step = (&'static str, fn(&mut Session));

/// A new engine starts with empty clips in its players. Whatever replaces them first must not free
/// them on the audio thread either.
#[test]
fn the_first_sounds_on_a_new_engine_never_allocate_or_free_on_the_audio_thread() {
    const LOAD: Step = ("load a clip", |session| {
        session.handle.load_send_clip(sound()).expect("load");
    });
    const PAD: Step = ("play a Restart pad", |session| {
        play_pad(session, 1).expect("play");
    });
    const SEND: Step = ("send the clip", |session| {
        send_last(session).expect("send");
    });
    const PREVIEW: Step = ("preview a clip", |session| {
        session.handle.play_preview_clip(sound()).expect("preview");
    });
    const TONE: Step = ("play the test tone", |session| {
        play_tone(session, sound()).expect("tone");
    });
    for steps in [
        [LOAD, PAD, SEND, PREVIEW, TONE],
        [PAD, LOAD, PREVIEW, SEND, TONE],
        [TONE, PREVIEW, LOAD, SEND, PAD],
    ] {
        let (mut engine, handle) = Engine::new(EngineConfig::new(RATE, RATE, Some(RATE), RATE));
        let mut session = Session::new(handle);
        session.pads.store(1, sound(), "pad").expect("store");
        let mic = vec![0.2; BLOCK];
        let mut out = vec![0.0; BLOCK];
        for (what, step) in steps {
            step(&mut session);
            let calls = memory_calls_in_a_block(&mut engine, &mut out, &mic);
            assert_eq!(calls, 0, "{what}");
            session.handle.collect_garbage();
        }
    }
}

fn sound() -> std::sync::Arc<[f32]> {
    clip(&vec![0.5; BLOCK * 5])
}
