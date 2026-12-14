//! Even loudness, the limiter and per-pad play modes, on made-up audio.

mod common;

use common::{assert_all_approx, assert_approx, clip, play_headphones, play_virtual, BLOCK};
use ringpad_core::actions::{grab, play_pad, send_last, stop_all, ActionEvent, Session};
use ringpad_core::engine::{Engine, EngineConfig};
use ringpad_core::loudness::{integrated_lufs, level, PEAK_CEILING, TARGET_LUFS};
use ringpad_core::pads::PlayMode;
use ringpad_core::voices::MAX_VOICES;

const RATE: u32 = 48_000;

fn sine(hz: f32, amplitude: f32, seconds: f32, rate: u32) -> Vec<f32> {
    let n = (seconds * rate as f32) as usize;
    (0..n)
        .map(|i| (std::f32::consts::TAU * hz * i as f32 / rate as f32).sin() * amplitude)
        .collect()
}

/// Short loud hits with quiet between them, like claps: high peaks, little energy.
fn claps(amplitude: f32, seconds: f32) -> Vec<f32> {
    let mut out = sine(220.0, amplitude * 0.02, seconds, RATE);
    for start in (0..out.len()).step_by(RATE as usize / 2) {
        for (i, sample) in out[start..].iter_mut().take(480).enumerate() {
            *sample = (std::f32::consts::TAU * 1_500.0 * i as f32 / RATE as f32).sin() * amplitude;
        }
    }
    out
}

fn peak(samples: &[f32]) -> f32 {
    samples.iter().map(|s| s.abs()).fold(0.0, f32::max)
}

fn lufs(samples: &[f32]) -> f32 {
    integrated_lufs(samples, RATE).expect("not silence")
}

/// A session at 48 kHz with send volume 1, no mic and no ducking, so output is the pads alone.
fn session() -> (Engine, Session) {
    let mut config = EngineConfig::new(RATE, RATE, None, RATE);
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

// ---- measuring

#[test]
fn a_full_scale_997_hz_sine_reads_minus_3_lufs_at_any_rate() {
    // The reference signal of ITU-R BS.1770: one channel, 997 Hz, 0 dBFS reads -3.01 LUFS.
    for rate in [48_000, 44_100, 22_050, 96_000] {
        let measured = integrated_lufs(&sine(997.0, 1.0, 3.0, rate), rate).expect("loud");
        assert_approx(measured, -3.01, 0.05);
    }
    // A tenth of the amplitude is 20 dB down, so 20 LU down.
    assert_approx(lufs(&sine(997.0, 0.1, 3.0, RATE)), -23.01, 0.05);
}

#[test]
fn low_rumble_counts_for_less_than_the_same_level_in_the_voice_range() {
    let rumble = lufs(&sine(40.0, 0.5, 3.0, RATE));
    let voice = lufs(&sine(1_000.0, 0.5, 3.0, RATE));
    let bright = lufs(&sine(4_000.0, 0.5, 3.0, RATE));
    assert!(rumble < voice - 5.0, "{rumble} vs {voice}");
    assert!(bright > voice + 2.0, "{bright} vs {voice}");
}

#[test]
fn silence_between_sounds_does_not_lower_the_reading() {
    let tone = sine(997.0, 0.25, 2.0, RATE);
    let mut with_gap = tone.clone();
    with_gap.extend(vec![0.0; 3 * RATE as usize]);
    with_gap.extend(&tone);
    // Averaged over the whole clip the gap would cost 2.4 LU. Gating leaves only the few blocks
    // that straddle an edge of the tone.
    assert_approx(lufs(&with_gap), lufs(&tone), 0.5);
}

#[test]
fn silence_and_empty_clips_have_no_loudness() {
    assert_eq!(integrated_lufs(&[], RATE), None);
    assert_eq!(integrated_lufs(&vec![0.0; RATE as usize], RATE), None);
    assert_eq!(level(&vec![0.0; 4_800], RATE), vec![0.0; 4_800]);
}

#[test]
fn a_sound_shorter_than_one_block_is_still_measured() {
    let hit = sine(997.0, 0.5, 0.1, RATE);
    assert_approx(lufs(&hit), -9.03, 0.5);
}

// ---- levelling

#[test]
fn quiet_and_loud_sounds_come_out_equally_loud() {
    let quiet = sine(440.0, 0.03, 2.0, RATE);
    let normal = sine(700.0, 0.3, 2.0, RATE);
    let loud = sine(1_200.0, 0.95, 2.0, RATE);
    let before: Vec<f32> = [&quiet, &normal, &loud].iter().map(|s| lufs(s)).collect();
    // 30 LU apart going in: the quiet one is lost in a call, the loud one hurts.
    assert!(before[2] - before[0] > 29.0, "before: {before:?}");

    for sound in [&quiet, &normal, &loud] {
        let levelled = level(sound, RATE);
        let now = lufs(&levelled);
        assert_approx(now, TARGET_LUFS, 0.1);
        assert!(peak(&levelled) <= PEAK_CEILING, "peak {}", peak(&levelled));
        assert_eq!(levelled.len(), sound.len());
    }
}

#[test]
fn a_sound_with_sharp_peaks_stops_at_minus_1_dbfs_and_ends_below_the_target() {
    let sound = claps(0.5, 3.0);
    let levelled = level(&sound, RATE);
    assert_approx(peak(&levelled), PEAK_CEILING, 1e-4);
    assert!(lufs(&levelled) < TARGET_LUFS);
    assert!(lufs(&levelled) > lufs(&sound));
}

#[test]
fn a_nearly_silent_file_is_turned_up_18_db_at_most() {
    let faint = sine(440.0, 0.001, 2.0, RATE);
    let levelled = level(&faint, RATE);
    assert_approx(peak(&levelled) / peak(&faint), 8.0, 0.01);
}

#[test]
fn a_new_clip_is_taken_at_an_even_loudness_when_that_is_on() {
    let quiet_voice = sine(300.0, 0.2, 1.0, RATE);
    for (even, check) in [
        (
            true,
            (|clip: &[f32]| assert_approx(lufs(clip), TARGET_LUFS, 0.2)) as fn(&[f32]),
        ),
        // Off is the level clips had before: the highest sample at 0.9.
        (false, |clip: &[f32]| assert_approx(peak(clip), 0.9, 1e-3)),
    ] {
        let (mut engine, mut session) = session();
        session.even_loudness = even;
        for block in quiet_voice.chunks(BLOCK) {
            engine.on_source(block);
        }
        assert!(matches!(
            grab(&mut session).expect("grab"),
            ActionEvent::Clipped { .. }
        ));
        check(&session.handle.current_send_clip());
    }
}

// ---- the limiter

#[test]
fn eight_pads_at_once_never_pass_full_scale() {
    let (mut engine, mut session) = session();
    // Every pad as loud as a levelled clip gets, and in step, so the peaks add up to 7 times
    // full scale.
    let loud = level(&sine(500.0, 1.0, 1.0, RATE), RATE);
    let hot = PEAK_CEILING / peak(&loud);
    let loud: Vec<f32> = loud.iter().map(|s| s * hot).collect();
    for slot in 1..=8 {
        fill(&mut session, slot, &loud, PlayMode::Overlap);
        play_pad(&mut session, slot).expect("play");
    }
    let sent = play_virtual(&mut engine, 50);
    let heard = play_headphones(&mut engine, 40);
    assert!(peak(&sent) <= 1.0, "sent peak {}", peak(&sent));
    assert!(peak(&heard) <= 1.0, "heard peak {}", peak(&heard));
    // Still a full, loud signal, and a wave rather than a flat top.
    assert!(peak(&sent) > 0.95);
    let settled = &sent[BLOCK * 10..];
    let flat = settled.iter().filter(|s| s.abs() >= 0.999).count();
    assert!(
        flat < settled.len() / 20,
        "{flat} of {} samples are flat",
        settled.len()
    );
}

#[test]
fn one_pad_at_a_normal_level_passes_the_limiter_untouched() {
    let (mut engine, mut session) = session();
    let sound = level(&sine(500.0, 0.4, 0.5, RATE), RATE);
    fill(&mut session, 1, &sound, PlayMode::Overlap);
    play_pad(&mut session, 1).expect("play");
    let sent = play_virtual(&mut engine, 10);
    assert_eq!(&sent[..BLOCK * 10], &sound[..BLOCK * 10]);
}

// ---- play modes

#[test]
fn a_pad_plays_alone_unless_told_otherwise() {
    let (mut engine, mut session) = session();
    session
        .pads
        .store(1, clip(&vec![0.2; RATE as usize]), "a")
        .expect("store");
    session
        .pads
        .store(2, clip(&vec![0.3; RATE as usize]), "b")
        .expect("store");
    assert_eq!(
        session.pads.get(1).expect("slot").expect("pad").mode,
        PlayMode::Restart
    );

    play_pad(&mut session, 1).expect("play");
    assert_all_approx(&play_virtual(&mut engine, 2), 0.2, 1e-6);
    // The second pad replaces the first, which fades out under it within the first block.
    play_pad(&mut session, 2).expect("play");
    play_virtual(&mut engine, 1);
    assert_all_approx(&play_virtual(&mut engine, 2), 0.3, 1e-6);
    assert_eq!(session.playing_pad, Some(2));
}

#[test]
fn overlap_pads_add_up_and_a_second_press_adds_another_copy() {
    let (mut engine, mut session) = session();
    fill(
        &mut session,
        1,
        &vec![0.2; RATE as usize],
        PlayMode::Overlap,
    );
    fill(
        &mut session,
        2,
        &vec![0.3; RATE as usize],
        PlayMode::Overlap,
    );

    play_pad(&mut session, 1).expect("play");
    play_pad(&mut session, 2).expect("play");
    assert_all_approx(&play_virtual(&mut engine, 2), 0.5, 1e-6);
    assert!(session.handle.pad_voice_playing(1));
    assert!(session.handle.pad_voice_playing(2));
    assert!(session.handle.sending());
    assert!(!session.handle.send_player_playing());

    play_pad(&mut session, 1).expect("play");
    assert_all_approx(&play_virtual(&mut engine, 2), 0.7, 1e-6);
}

#[test]
fn an_overlap_pad_plays_over_the_clip_being_sent() {
    let (mut engine, mut session) = session();
    session
        .handle
        .load_send_clip(clip(&vec![0.4; RATE as usize]))
        .expect("load");
    fill(
        &mut session,
        1,
        &vec![0.2; RATE as usize],
        PlayMode::Overlap,
    );
    send_last(&mut session).expect("send");
    play_virtual(&mut engine, 1);
    play_pad(&mut session, 1).expect("play");
    assert_all_approx(&play_virtual(&mut engine, 2), 0.6, 1e-6);
    assert!(session.handle.send_player_playing());
}

#[test]
fn a_pad_that_plays_alone_cuts_the_overlapping_ones() {
    let (mut engine, mut session) = session();
    fill(
        &mut session,
        1,
        &vec![0.2; RATE as usize],
        PlayMode::Overlap,
    );
    fill(&mut session, 2, &vec![0.1; RATE as usize], PlayMode::Loop);
    fill(
        &mut session,
        3,
        &vec![0.4; RATE as usize],
        PlayMode::Restart,
    );
    play_pad(&mut session, 1).expect("play");
    play_pad(&mut session, 2).expect("play");
    assert_all_approx(&play_virtual(&mut engine, 2), 0.3, 1e-6);

    play_pad(&mut session, 3).expect("play");
    // The stopped sound fades out within the first block (8 ms).
    play_virtual(&mut engine, 1);
    assert_all_approx(&play_virtual(&mut engine, 2), 0.4, 1e-6);
    assert!(!session.handle.pad_voice_playing(1));
    assert!(!session.handle.pad_voice_playing(2));
}

#[test]
fn a_stop_pad_stops_on_the_second_press_and_starts_again_on_the_third() {
    let (mut engine, mut session) = session();
    fill(&mut session, 4, &vec![0.25; RATE as usize], PlayMode::Stop);

    assert_eq!(
        play_pad(&mut session, 4).expect("play"),
        ActionEvent::PlayingPad { slot: 4 }
    );
    assert_all_approx(&play_virtual(&mut engine, 2), 0.25, 1e-6);
    assert_eq!(
        play_pad(&mut session, 4).expect("stop"),
        ActionEvent::StoppedPad { slot: 4 }
    );
    // The stopped sound fades out within the first block (8 ms).
    play_virtual(&mut engine, 1);
    assert_all_approx(&play_virtual(&mut engine, 2), 0.0, 1e-6);
    assert!(!session.handle.sending());
    assert_eq!(
        play_pad(&mut session, 4).expect("play"),
        ActionEvent::PlayingPad { slot: 4 }
    );
    assert_all_approx(&play_virtual(&mut engine, 2), 0.25, 1e-6);
}

#[test]
fn two_quick_presses_stop_a_pad_even_before_the_audio_thread_has_run() {
    let (mut engine, mut session) = session();
    fill(&mut session, 4, &vec![0.25; RATE as usize], PlayMode::Stop);
    assert_eq!(
        play_pad(&mut session, 4).expect("play"),
        ActionEvent::PlayingPad { slot: 4 }
    );
    assert_eq!(
        play_pad(&mut session, 4).expect("stop"),
        ActionEvent::StoppedPad { slot: 4 }
    );
    assert_all_approx(&play_virtual(&mut engine, 2), 0.0, 1e-6);
    assert!(!session.handle.pad_voice_playing(4));
}

#[test]
fn a_loop_pad_goes_round_until_it_is_pressed_again() {
    let (mut engine, mut session) = session();
    // A ramp one and a half blocks long, so the join falls inside a block.
    let ramp: Vec<f32> = (0..720).map(|i| i as f32 / 1_000.0).collect();
    fill(&mut session, 1, &ramp, PlayMode::Loop);
    play_pad(&mut session, 1).expect("play");
    let sent = play_virtual(&mut engine, 6);
    for (i, sample) in sent.iter().enumerate() {
        assert_approx(*sample, ramp[i % ramp.len()], 1e-6);
    }
    assert!(session.handle.pad_voice_playing(1));

    assert_eq!(
        play_pad(&mut session, 1).expect("stop"),
        ActionEvent::StoppedPad { slot: 1 }
    );
    // The stopped sound fades out within the first block (8 ms).
    play_virtual(&mut engine, 1);
    assert_all_approx(&play_virtual(&mut engine, 2), 0.0, 1e-6);
}

#[test]
fn a_pad_that_ends_is_no_longer_playing() {
    let (mut engine, mut session) = session();
    fill(&mut session, 2, &vec![0.2; BLOCK], PlayMode::Stop);
    play_pad(&mut session, 2).expect("play");
    play_virtual(&mut engine, 3);
    assert!(!session.handle.pad_voice_playing(2));
    assert!(!session.handle.sending());
    // So the next press plays it rather than "stopping" a sound that is over.
    assert_eq!(
        play_pad(&mut session, 2).expect("play"),
        ActionEvent::PlayingPad { slot: 2 }
    );
}

#[test]
fn overlap_pads_keep_their_own_volume() {
    let (mut engine, mut session) = session();
    fill(
        &mut session,
        1,
        &vec![0.8; RATE as usize],
        PlayMode::Overlap,
    );
    session.pads.set_volume(1, 0.5).expect("volume");
    play_pad(&mut session, 1).expect("play");
    assert_all_approx(&play_virtual(&mut engine, 2), 0.4, 1e-6);
}

#[test]
fn stop_stops_every_pad_and_loop() {
    let (mut engine, mut session) = session();
    fill(&mut session, 1, &vec![0.2; RATE as usize], PlayMode::Loop);
    fill(
        &mut session,
        2,
        &vec![0.2; RATE as usize],
        PlayMode::Overlap,
    );
    play_pad(&mut session, 1).expect("play");
    play_pad(&mut session, 2).expect("play");
    play_virtual(&mut engine, 1);
    stop_all(&mut session).expect("stop");
    // The stopped sound fades out within the first block (8 ms).
    play_virtual(&mut engine, 1);
    assert_all_approx(&play_virtual(&mut engine, 2), 0.0, 1e-6);
    assert!(!session.handle.sending());
}

#[test]
fn more_presses_than_voices_replace_the_oldest_sound() {
    let (mut engine, mut session) = session();
    fill(
        &mut session,
        1,
        &vec![0.01; RATE as usize],
        PlayMode::Overlap,
    );
    fill(
        &mut session,
        2,
        &vec![0.02; RATE as usize],
        PlayMode::Overlap,
    );
    play_pad(&mut session, 2).expect("play");
    for _ in 0..MAX_VOICES {
        play_pad(&mut session, 1).expect("play");
        play_virtual(&mut engine, 1);
    }
    // Pad 2 was the oldest voice, so it made room: sixteen copies of pad 1 are left.
    assert_all_approx(
        &play_virtual(&mut engine, 1),
        0.01 * MAX_VOICES as f32,
        1e-5,
    );
    assert!(!session.handle.pad_voice_playing(2));
    session.handle.collect_garbage();
}
