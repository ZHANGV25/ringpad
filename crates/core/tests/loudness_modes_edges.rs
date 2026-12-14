//! Odd sounds and awkward presses for even loudness, the limiter and play modes.

mod common;

use common::{assert_all_approx, clip, feed_mic, play_headphones, play_virtual, BLOCK};
use ringpad_core::actions::{play_pad, stop_all, ActionEvent, Session};
use ringpad_core::engine::{Engine, EngineConfig};
use ringpad_core::loudness::{integrated_lufs, level, level_gain, MAX_LEVEL_GAIN, PEAK_CEILING};
use ringpad_core::pads::PlayMode;

const RATE: u32 = 48_000;

fn sine(hz: f32, amplitude: f32, seconds: f32) -> Vec<f32> {
    let n = (seconds * RATE as f32) as usize;
    (0..n)
        .map(|i| (std::f32::consts::TAU * hz * i as f32 / RATE as f32).sin() * amplitude)
        .collect()
}

fn peak(samples: &[f32]) -> f32 {
    samples.iter().map(|s| s.abs()).fold(0.0, f32::max)
}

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

// ---- odd sounds

#[test]
fn silence_and_tiny_clips_come_out_finite_and_the_same_length() {
    for samples in [
        vec![],
        vec![0.0; 1],
        vec![0.0; 48_000],
        vec![0.5; 1],
        vec![0.5, -0.5, 0.25],
        sine(1_000.0, 0.3, 0.004),
        vec![1e-9; 4_800],
    ] {
        let out = level(&samples, RATE);
        assert_eq!(out.len(), samples.len());
        assert!(out.iter().all(|s| s.is_finite()));
        assert!(peak(&out) <= PEAK_CEILING);
        if peak(&samples) == 0.0 {
            assert_eq!(out, samples);
        }
    }
}

#[test]
fn one_loud_hit_in_a_quiet_sound_is_not_pumped_into_the_ceiling() {
    // Five seconds of quiet talk with one 10 ms hit near full scale.
    let mut samples = sine(300.0, 0.02, 5.0);
    for (i, sample) in samples[96_000..96_480].iter_mut().enumerate() {
        *sample = (std::f32::consts::TAU * 1_500.0 * i as f32 / RATE as f32).sin() * 0.95;
    }
    let gain = level_gain(&samples, RATE);
    let out = level(&samples, RATE);
    // One gain for the whole sound: no sample is flattened, so the wave keeps its shape.
    for (before, after) in samples.iter().zip(&out) {
        assert!((before * gain - after).abs() < 1e-6);
    }
    assert!(gain <= PEAK_CEILING / 0.95 + 1e-6, "gain {gain}");
    assert!(peak(&out) <= PEAK_CEILING);
}

#[test]
fn a_sound_that_is_already_clipped_is_turned_down_not_up() {
    // A square wave at full scale: as loud as a file can be.
    let square: Vec<f32> = sine(400.0, 1.0, 2.0)
        .iter()
        .map(|s| if *s >= 0.0 { 1.0 } else { -1.0 })
        .collect();
    let gain = level_gain(&square, RATE);
    assert!(gain < 0.3, "gain {gain}");
    let out = level(&square, RATE);
    let loudness = integrated_lufs(&out, RATE).expect("loud");
    assert!((loudness + 18.0).abs() < 0.2, "{loudness} LUFS");
}

#[test]
fn hiss_is_never_turned_up_more_than_18_db() {
    let hiss = sine(3_000.0, 0.001, 1.0);
    assert!(level_gain(&hiss, RATE) <= MAX_LEVEL_GAIN);
    assert!(peak(&level(&hiss, RATE)) <= 0.001 * MAX_LEVEL_GAIN + 1e-6);
}

#[test]
fn a_broken_sample_does_not_spread_to_the_rest_of_the_sound() {
    let mut samples = sine(500.0, 0.2, 1.0);
    samples[100] = f32::NAN;
    samples[200] = f32::INFINITY;
    let gain = level_gain(&samples, RATE);
    assert!(gain.is_finite() && gain >= 0.0, "gain {gain}");
    let out = level(&samples, RATE);
    let broken = out.iter().filter(|s| !s.is_finite()).count();
    assert!(broken <= 1, "{broken} samples are not numbers");
    assert!(peak(&out[300..]) > 0.0, "the sound went silent");
}

// ---- the limiter

#[test]
fn a_voice_spoken_under_stacked_pads_stays_under_full_scale_and_comes_back() {
    let (mut engine, mut session) = new_session(true);
    let loud = vec![0.89; BLOCK * 10];
    for slot in 1..=4 {
        fill(&mut session, slot, &loud, PlayMode::Overlap);
        play_pad(&mut session, slot).expect("play");
    }
    let mut sent = Vec::new();
    for _ in 0..100 {
        feed_mic(&mut engine, 0.3, 1);
        sent.extend(play_virtual(&mut engine, 1));
    }
    assert!(peak(&sent) <= 1.0);
    let (mut plain, _plain_session) = new_session(true);
    let mut alone = Vec::new();
    for _ in 0..100 {
        feed_mic(&mut plain, 0.3, 1);
        alone.extend(play_virtual(&mut plain, 1));
    }
    assert!(peak(&alone[BLOCK * 30..]) > 0.25, "the voice is not there");
    // The limiter lets go over about half a second; a second after the pads end the voice is
    // exactly what it is without them.
    assert_eq!(&sent[BLOCK * 90..], &alone[BLOCK * 90..]);
}

#[test]
fn the_same_stack_is_held_under_full_scale_in_the_headphones_too() {
    let (mut engine, mut session) = new_session(false);
    let loud = vec![0.89; BLOCK * 20];
    for slot in 1..=4 {
        fill(&mut session, slot, &loud, PlayMode::Overlap);
        play_pad(&mut session, slot).expect("play");
    }
    let sent = play_virtual(&mut engine, 10);
    let heard = play_headphones(&mut engine, 10);
    assert!(peak(&sent) <= 1.0 && peak(&sent) > 0.9);
    assert!(
        peak(&heard) <= 1.0 && peak(&heard) > 0.5,
        "{}",
        peak(&heard)
    );
    assert!(heard.iter().all(|s| s.is_finite()));
}

// ---- awkward presses

#[test]
fn a_stop_pad_pressed_again_leaves_the_other_pads_playing() {
    let (mut engine, mut session) = new_session(false);
    fill(
        &mut session,
        1,
        &vec![0.2; RATE as usize],
        PlayMode::Restart,
    );
    fill(&mut session, 2, &vec![0.1; RATE as usize], PlayMode::Stop);
    fill(&mut session, 3, &vec![0.05; RATE as usize], PlayMode::Loop);
    play_pad(&mut session, 1).expect("play");
    play_pad(&mut session, 2).expect("play");
    play_pad(&mut session, 3).expect("play");
    assert_all_approx(&play_virtual(&mut engine, 2), 0.35, 1e-6);
    assert_eq!(
        play_pad(&mut session, 2).expect("stop"),
        ActionEvent::StoppedPad { slot: 2 }
    );
    // The stopped sound fades out within the first block (8 ms).
    play_virtual(&mut engine, 1);
    assert_all_approx(&play_virtual(&mut engine, 2), 0.25, 1e-6);
    assert!(session.handle.pad_voice_playing(3));
    assert!(!session.handle.pad_voice_playing(2));
}

#[test]
fn after_stop_all_the_next_press_of_a_stop_pad_plays_it() {
    let (mut engine, mut session) = new_session(false);
    fill(&mut session, 2, &vec![0.1; RATE as usize], PlayMode::Stop);
    fill(&mut session, 3, &vec![0.05; RATE as usize], PlayMode::Loop);
    play_pad(&mut session, 2).expect("play");
    play_pad(&mut session, 3).expect("play");
    play_virtual(&mut engine, 1);
    // Stop all and the next press arrive before the audio thread runs again, as two quick keys do.
    stop_all(&mut session).expect("stop all");
    assert_eq!(
        play_pad(&mut session, 2).expect("play"),
        ActionEvent::PlayingPad { slot: 2 }
    );
    assert_eq!(
        play_pad(&mut session, 3).expect("play"),
        ActionEvent::PlayingPad { slot: 3 }
    );
    // The stopped sound fades out within the first block (8 ms).
    play_virtual(&mut engine, 1);
    assert_all_approx(&play_virtual(&mut engine, 2), 0.15, 1e-6);
}

#[test]
fn after_a_pad_that_plays_alone_cuts_a_stop_pad_the_next_press_plays_it() {
    let (mut engine, mut session) = new_session(false);
    fill(
        &mut session,
        1,
        &vec![0.2; RATE as usize],
        PlayMode::Restart,
    );
    fill(&mut session, 2, &vec![0.1; RATE as usize], PlayMode::Stop);
    play_pad(&mut session, 2).expect("play");
    play_virtual(&mut engine, 1);
    play_pad(&mut session, 1).expect("play");
    assert_eq!(
        play_pad(&mut session, 2).expect("play"),
        ActionEvent::PlayingPad { slot: 2 }
    );
    // The stopped sound fades out within the first block (8 ms).
    play_virtual(&mut engine, 1);
    assert_all_approx(&play_virtual(&mut engine, 2), 0.3, 1e-6);
}

#[test]
fn a_pad_emptied_while_it_loops_goes_quiet_and_is_not_marked_playing() {
    let (mut engine, mut session) = new_session(false);
    fill(&mut session, 3, &vec![0.05; BLOCK], PlayMode::Loop);
    play_pad(&mut session, 3).expect("play");
    play_virtual(&mut engine, 3);
    session.pads.clear(3).expect("clear");
    session.handle.stop_pad_voices(3).expect("stop");
    // The stopped sound fades out within the first block (8 ms).
    play_virtual(&mut engine, 1);
    assert_all_approx(&play_virtual(&mut engine, 2), 0.0, 1e-6);
    assert!(!session.handle.pad_voice_playing(3));
    assert!(!session.handle.sending());
    assert_eq!(
        play_pad(&mut session, 3).expect("empty"),
        ActionEvent::EmptyPad { slot: 3 }
    );
}

#[test]
fn a_hundred_fast_presses_of_an_overlap_pad_stay_under_full_scale() {
    let (mut engine, mut session) = new_session(false);
    fill(
        &mut session,
        1,
        &vec![0.5; RATE as usize],
        PlayMode::Overlap,
    );
    let mut sent = Vec::new();
    for _ in 0..100 {
        play_pad(&mut session, 1).expect("play");
        sent.extend(play_virtual(&mut engine, 1));
    }
    assert!(peak(&sent) <= 1.0);
    assert!(sent.iter().all(|s| s.is_finite()));
}

// ---- the voice keeps its level

fn db(ratio: f32) -> f32 {
    20.0 * ratio.log10()
}

#[test]
fn a_steady_voice_keeps_its_level_under_one_four_and_eight_loud_pads() {
    for voice in [0.1_f32, 0.3, 0.6] {
        for pads in [1_usize, 4, 8] {
            let (mut engine, mut session) = new_session(true);
            let loud = sine(500.0, 0.89, 1.0);
            // The voice is already there when the pads start.
            let mut sent = Vec::new();
            for block in 0..80 {
                if block == 20 {
                    for slot in 1..=pads {
                        fill(&mut session, slot, &loud, PlayMode::Overlap);
                        play_pad(&mut session, slot).expect("play");
                    }
                }
                feed_mic(&mut engine, voice, 1);
                sent.extend(play_virtual(&mut engine, 1));
            }
            assert!(peak(&sent) <= 1.0, "{pads} pads: peak {}", peak(&sent));
            // The voice is a steady level and the pads a sine around it, so the middle of the
            // output over whole waves of the sine is the voice.
            let during = &sent[BLOCK * 30..BLOCK * 70];
            let mean = during.iter().sum::<f32>() / during.len() as f32;
            assert!(
                db(mean / voice).abs() < 1.0,
                "{pads} pads, voice {voice}: the voice came out at {mean}"
            );
            // The pads are still there, in the room the voice leaves.
            let swing = during.iter().map(|s| (s - mean).abs()).fold(0.0, f32::max);
            assert!(swing > (1.0 - voice) * 0.5, "{pads} pads: swing {swing}");
        }
    }
}

#[test]
fn pads_with_no_voice_use_the_whole_of_full_scale() {
    let (mut engine, mut session) = new_session(true);
    let loud = sine(500.0, 0.89, 0.5);
    for slot in 1..=4 {
        fill(&mut session, slot, &loud, PlayMode::Overlap);
        play_pad(&mut session, slot).expect("play");
    }
    let mut sent = Vec::new();
    for _ in 0..20 {
        feed_mic(&mut engine, 0.0, 1);
        sent.extend(play_virtual(&mut engine, 1));
    }
    assert!(peak(&sent) > 0.95 && peak(&sent) <= 1.0);
}

#[test]
fn a_voice_near_full_scale_still_never_passes_it() {
    let (mut engine, mut session) = new_session(true);
    let loud = sine(500.0, 0.89, 0.5);
    for slot in 1..=8 {
        fill(&mut session, slot, &loud, PlayMode::Overlap);
        play_pad(&mut session, slot).expect("play");
    }
    let mut sent = Vec::new();
    for _ in 0..30 {
        feed_mic(&mut engine, 1.5, 1);
        sent.extend(play_virtual(&mut engine, 1));
    }
    assert!(peak(&sent) <= 1.0);
    assert!(sent.iter().all(|s| s.is_finite()));
}

// ---- a grab keeps a soft ending

#[test]
fn a_quiet_grab_that_fades_out_does_not_end_on_a_click() {
    let (mut engine, mut session) = new_session(false);
    session.even_loudness = true;
    session.seconds = 3.0;
    let fade: Vec<f32> = (0..96_000)
        .map(|i| {
            let t = i as f32 / RATE as f32;
            0.06 * (-3.0 * t).exp() * (std::f32::consts::TAU * 440.0 * t).sin()
        })
        .collect();
    for block in fade.chunks(BLOCK) {
        engine.on_source(block);
    }
    assert!(matches!(
        ringpad_core::actions::grab(&mut session).expect("grab"),
        ActionEvent::Clipped { .. }
    ));
    let clip = session.handle.current_send_clip();
    let tail_peak = peak(&clip[clip.len() - 480..]);
    assert!(tail_peak < 0.03, "the clip ends at {tail_peak}");
    assert!(peak(&clip) <= PEAK_CEILING);
}

// ---- a stop is not a click

/// The largest jump between two samples next to each other.
fn largest_step(samples: &[f32]) -> f32 {
    samples
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0, f32::max)
}

#[test]
fn a_stop_or_loop_pad_fades_out_when_stopped_and_on_stop_all() {
    for (mode, by_stop_all) in [
        (PlayMode::Stop, false),
        (PlayMode::Loop, false),
        (PlayMode::Stop, true),
        (PlayMode::Loop, true),
    ] {
        let (mut engine, mut session) = new_session(false);
        // A steady level: any jump in the output is the stop itself.
        fill(&mut session, 2, &vec![0.8; RATE as usize], mode);
        play_pad(&mut session, 2).expect("play");
        let mut sent = play_virtual(&mut engine, 3);
        if by_stop_all {
            stop_all(&mut session).expect("stop all");
        } else {
            play_pad(&mut session, 2).expect("stop");
        }
        assert!(!session.handle.pad_voice_playing(2));
        sent.extend(play_virtual(&mut engine, 3));
        // Without a fade the step is the whole 0.8; an 8 ms ramp moves 0.8 / 384 a sample.
        let step = largest_step(&sent[BLOCK..]);
        assert!(
            step < 0.01,
            "{mode:?}, stop all {by_stop_all}: a jump of {step}"
        );
        assert_all_approx(&sent[BLOCK * 4..], 0.0, 1e-6);
        assert!(!session.handle.sending());
        assert!(!session.handle.pad_voice_playing(2));
    }
}

#[test]
fn a_pad_stopped_before_it_was_heard_makes_no_sound_at_all() {
    let (mut engine, mut session) = new_session(false);
    fill(&mut session, 2, &vec![0.8; RATE as usize], PlayMode::Stop);
    play_pad(&mut session, 2).expect("play");
    play_pad(&mut session, 2).expect("stop");
    assert_all_approx(&play_virtual(&mut engine, 2), 0.0, 1e-6);
}
