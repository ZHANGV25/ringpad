//! Moving a pad's volume while the pad sounds, on made-up audio.

mod common;

use common::{
    assert_all_approx, assert_approx, clip, feed_mic, play_headphones, play_virtual, BLOCK,
};
use ringpad_core::actions::{play_pad, send_last, set_pad_volume, stop_all, Session};
use ringpad_core::engine::{Engine, EngineConfig};
use ringpad_core::loudness::{integrated_lufs, level};
use ringpad_core::pads::PlayMode;

const RATE: u32 = 48_000;
const EVERY_MODE: [PlayMode; 4] = [
    PlayMode::Restart,
    PlayMode::Overlap,
    PlayMode::Stop,
    PlayMode::Loop,
];

/// The largest jump from one sample to the next that is not a click.
///
/// A click is a jump: it puts energy at every pitch at once. A full-scale wave at 20 Hz, the lowest
/// note people hear, moves by at most 2 pi * 20 / 48000 = 0.0026 of full scale between two samples.
/// A level that never moves faster than that is as gentle as the slowest sound there is. For scale:
/// a full-scale 1 kHz tone moves 0.13 a sample, and a jump from full volume to none moves 1.0.
const CLICK_STEP: f32 = std::f32::consts::TAU * 20.0 / RATE as f32;

fn new_session(mic: bool) -> (Engine, Session) {
    let mut config = EngineConfig::new(RATE, RATE, mic.then_some(RATE), RATE);
    config.send_volume = 1.0;
    config.monitor_volume = 1.0;
    config.ducking = false;
    let (engine, handle) = Engine::new(config);
    (engine, Session::new(handle))
}

fn fill(session: &mut Session, slot: usize, samples: &[f32], mode: PlayMode) {
    session
        .pads
        .store(slot, clip(samples), "pad")
        .expect("store");
    session.pads.set_mode(slot, mode).expect("mode");
}

fn sine(hz: f32, amplitude: f32, seconds: f32) -> Vec<f32> {
    let n = (seconds * RATE as f32) as usize;
    (0..n)
        .map(|i| (std::f32::consts::TAU * hz * i as f32 / RATE as f32).sin() * amplitude)
        .collect()
}

fn peak(samples: &[f32]) -> f32 {
    samples.iter().map(|s| s.abs()).fold(0.0, f32::max)
}

fn largest_step(samples: &[f32]) -> f32 {
    samples
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0, f32::max)
}

fn render(engine: &mut Engine, samples: usize) -> Vec<f32> {
    let mut out = vec![0.0; samples];
    engine.render_virtual_mic(&mut out);
    out
}

// ---- at once

#[test]
fn the_slider_changes_a_sounding_pad_within_one_block_in_every_mode() {
    for mode in EVERY_MODE {
        let (mut engine, mut session) = new_session(false);
        fill(&mut session, 1, &vec![0.5; RATE as usize], mode);
        play_pad(&mut session, 1).expect("play");
        assert_all_approx(&play_virtual(&mut engine, 2), 0.5, 1e-6);

        set_pad_volume(&mut session, 1, 0.2).expect("volume");
        let block = play_virtual(&mut engine, 1);
        assert!(
            block[0] < 0.5,
            "{mode:?}: the first sample is already lower"
        );
        assert_approx(block[BLOCK - 1], 0.1, 1e-6);
        // Up again, and it stays there.
        set_pad_volume(&mut session, 1, 0.8).expect("volume");
        assert_approx(play_virtual(&mut engine, 1)[BLOCK - 1], 0.4, 1e-6);
        assert_all_approx(&play_virtual(&mut engine, 3), 0.4, 1e-6);
        assert_eq!(
            session.pads.get(1).expect("slot").expect("pad").volume,
            0.8,
            "{mode:?}"
        );
    }
}

#[test]
fn the_person_hears_the_change_in_the_headphones_too() {
    for mode in EVERY_MODE {
        let (mut engine, mut session) = new_session(false);
        fill(&mut session, 1, &vec![0.5; RATE as usize], mode);
        play_pad(&mut session, 1).expect("play");
        let mut heard = Vec::new();
        for block in 0..30 {
            if block == 15 {
                set_pad_volume(&mut session, 1, 0.2).expect("volume");
            }
            play_virtual(&mut engine, 1);
            heard.extend(play_headphones(&mut engine, 1));
        }
        assert_approx(heard[BLOCK * 14], 0.5, 1e-3);
        assert_approx(heard[BLOCK * 29], 0.1, 1e-3);
    }
}

#[test]
fn every_copy_of_an_overlap_pad_follows() {
    let (mut engine, mut session) = new_session(false);
    fill(
        &mut session,
        1,
        &vec![0.2; RATE as usize],
        PlayMode::Overlap,
    );
    play_pad(&mut session, 1).expect("play");
    play_virtual(&mut engine, 1);
    play_pad(&mut session, 1).expect("play");
    assert_all_approx(&play_virtual(&mut engine, 1), 0.4, 1e-6);
    set_pad_volume(&mut session, 1, 0.5).expect("volume");
    play_virtual(&mut engine, 1);
    assert_all_approx(&play_virtual(&mut engine, 1), 0.2, 1e-6);
}

#[test]
fn a_volume_set_before_the_pad_is_heard_is_its_level_from_the_first_sample() {
    for mode in EVERY_MODE {
        let (mut engine, mut session) = new_session(false);
        fill(&mut session, 1, &vec![0.5; RATE as usize], mode);
        play_pad(&mut session, 1).expect("play");
        set_pad_volume(&mut session, 1, 0.4).expect("volume");
        assert_all_approx(&play_virtual(&mut engine, 2), 0.2, 1e-6);
    }
}

// ---- without a click

#[test]
fn no_move_of_the_slider_is_a_click() {
    for mode in EVERY_MODE {
        let (mut engine, mut session) = new_session(false);
        // A steady full-scale level is the worst case: every jump in the output is the slider's.
        fill(&mut session, 1, &vec![1.0; RATE as usize * 2], mode);
        play_pad(&mut session, 1).expect("play");
        let mut sent = render(&mut engine, BLOCK);
        // Whole jumps, as a click on the far end of the slider gives, then a fast drag: a new level
        // every 37 samples, so each one lands while the last is still on its way.
        for volume in [0.0, 1.0, 0.0, 1.0] {
            set_pad_volume(&mut session, 1, volume).expect("volume");
            sent.extend(render(&mut engine, BLOCK));
        }
        for turn in 0..200 {
            let volume = if turn % 3 == 0 { 1.0 } else { 0.0 };
            set_pad_volume(&mut session, 1, volume).expect("volume");
            sent.extend(render(&mut engine, 37));
        }
        let step = largest_step(&sent);
        assert!(step <= CLICK_STEP, "{mode:?}: a jump of {step}");
        assert!(peak(&sent) <= 1.0);
        assert!(
            sent.contains(&0.0) && sent.contains(&1.0),
            "{mode:?}: it got to both ends"
        );
    }
}

#[test]
fn a_stop_in_the_middle_of_a_volume_change_is_no_click_and_stays_stopped() {
    for mode in EVERY_MODE {
        let (mut engine, mut session) = new_session(false);
        fill(&mut session, 1, &vec![1.0; RATE as usize], mode);
        play_pad(&mut session, 1).expect("play");
        let mut sent = render(&mut engine, BLOCK);
        set_pad_volume(&mut session, 1, 0.3).expect("volume");
        sent.extend(render(&mut engine, 100));
        stop_all(&mut session).expect("stop");
        sent.extend(render(&mut engine, 100));
        // The slider moved up while the pad fades out does not bring it back.
        set_pad_volume(&mut session, 1, 1.0).expect("volume");
        sent.extend(render(&mut engine, BLOCK));
        let step = largest_step(&sent);
        assert!(step <= CLICK_STEP, "{mode:?}: a jump of {step}");
        assert_all_approx(&render(&mut engine, BLOCK), 0.0, 1e-6);
        assert!(!session.handle.sending());
    }
}

// ---- only that pad

#[test]
fn other_pads_and_the_clip_keep_their_level() {
    let (mut engine, mut session) = new_session(false);
    session
        .handle
        .load_send_clip(clip(&vec![0.4; RATE as usize]))
        .expect("load");
    fill(&mut session, 1, &vec![0.2; RATE as usize], PlayMode::Loop);
    fill(&mut session, 2, &vec![0.1; RATE as usize], PlayMode::Loop);
    fill(
        &mut session,
        3,
        &vec![0.3; RATE as usize],
        PlayMode::Restart,
    );
    // Pad 3 plays on the send player, then the clip takes its place there.
    play_pad(&mut session, 3).expect("play");
    play_virtual(&mut engine, 1);
    send_last(&mut session).expect("send");
    play_pad(&mut session, 1).expect("play");
    play_pad(&mut session, 2).expect("play");
    play_virtual(&mut engine, 1);
    assert_all_approx(&play_virtual(&mut engine, 1), 0.7, 1e-6);

    set_pad_volume(&mut session, 3, 0.0).expect("volume");
    assert_all_approx(&play_virtual(&mut engine, 2), 0.7, 1e-6);
    set_pad_volume(&mut session, 1, 0.5).expect("volume");
    play_virtual(&mut engine, 1);
    assert_all_approx(&play_virtual(&mut engine, 2), 0.6, 1e-6);
}

#[test]
fn the_next_press_starts_at_the_new_level_and_the_clip_at_its_own() {
    let (mut engine, mut session) = new_session(false);
    session
        .handle
        .load_send_clip(clip(&vec![0.4; RATE as usize]))
        .expect("load");
    fill(
        &mut session,
        1,
        &vec![0.8; RATE as usize],
        PlayMode::Restart,
    );
    play_pad(&mut session, 1).expect("play");
    play_virtual(&mut engine, 1);
    set_pad_volume(&mut session, 1, 0.5).expect("volume");
    play_virtual(&mut engine, 1);
    play_pad(&mut session, 1).expect("play again");
    play_virtual(&mut engine, 1);
    assert_all_approx(&play_virtual(&mut engine, 1), 0.4, 1e-6);
    send_last(&mut session).expect("send");
    play_virtual(&mut engine, 1);
    assert_all_approx(&play_virtual(&mut engine, 1), 0.4, 1e-6);
}

// ---- even loudness and the limiter

#[test]
fn an_evened_out_pad_moves_by_exactly_what_the_slider_says() {
    for mode in EVERY_MODE {
        let (mut engine, mut session) = new_session(false);
        let sound = level(&sine(700.0, 0.05, 8.0), RATE);
        fill(&mut session, 1, &sound, mode);
        play_pad(&mut session, 1).expect("play");
        let before = play_virtual(&mut engine, 300);
        set_pad_volume(&mut session, 1, 0.5).expect("volume");
        play_virtual(&mut engine, 1);
        let after = play_virtual(&mut engine, 300);
        let before = integrated_lufs(&before, RATE).expect("loud");
        let after = integrated_lufs(&after, RATE).expect("loud");
        assert_approx(before - after, 6.02, 0.05);
    }
}

#[test]
fn turning_pads_up_into_the_limiter_stays_under_full_scale_and_keeps_the_voice() {
    for mode in [PlayMode::Overlap, PlayMode::Loop] {
        let (mut engine, mut session) = new_session(true);
        let loud = sine(500.0, 0.89, 1.0);
        for slot in 1..=4 {
            fill(&mut session, slot, &loud, mode);
            session.pads.set_volume(slot, 0.05).expect("volume");
            play_pad(&mut session, slot).expect("play");
        }
        let mut sent = Vec::new();
        for block in 0..80 {
            // All four go from nearly nothing to full, one block after another.
            if (20..24).contains(&block) {
                set_pad_volume(&mut session, block - 19, 1.0).expect("volume");
            }
            feed_mic(&mut engine, 0.3, 1);
            sent.extend(play_virtual(&mut engine, 1));
        }
        assert!(peak(&sent) <= 1.0, "{mode:?}: peak {}", peak(&sent));
        // The voice is a steady level under whole waves of a sine, so the mean is the voice.
        let during = &sent[BLOCK * 30..BLOCK * 70];
        let mean = during.iter().sum::<f32>() / during.len() as f32;
        assert!(
            (20.0 * (mean / 0.3).log10()).abs() < 1.0,
            "{mode:?}: the voice came out at {mean}"
        );
        // And the pads did get loud: they fill the room the voice leaves.
        let swing = during.iter().map(|s| (s - mean).abs()).fold(0.0, f32::max);
        assert!(swing > 0.5, "{mode:?}: swing {swing}");
    }
}

#[test]
fn turning_a_stack_down_lets_the_limiter_go_back_to_changing_nothing() {
    let (mut engine, mut session) = new_session(false);
    let loud = vec![0.9; BLOCK];
    for slot in 1..=4 {
        fill(&mut session, slot, &loud, PlayMode::Loop);
        play_pad(&mut session, slot).expect("play");
    }
    assert!(peak(&play_virtual(&mut engine, 10)) <= 1.0);
    for slot in 1..=4 {
        set_pad_volume(&mut session, slot, 0.1).expect("volume");
    }
    play_virtual(&mut engine, 100);
    assert_all_approx(&play_virtual(&mut engine, 2), 0.36, 1e-6);
}

// ---- with no audio running

#[test]
fn the_volume_is_kept_when_audio_is_stopped_however_far_the_slider_is_dragged() {
    let (engine, mut session) = new_session(false);
    fill(&mut session, 1, &[0.5; 64], PlayMode::Loop);
    // No audio thread: nothing takes commands off the queue, which holds 64.
    drop(engine);
    for turn in 0..=500 {
        set_pad_volume(&mut session, 1, turn as f32 / 500.0).expect("volume");
    }
    set_pad_volume(&mut session, 1, 0.25).expect("volume");
    assert_eq!(
        session.pads.get(1).expect("slot").expect("pad").volume,
        0.25
    );
    stop_all(&mut session).expect("the queue still has room for a stop");
}
