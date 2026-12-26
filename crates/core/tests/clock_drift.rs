//! Two devices never run at exactly the same speed: 40 millionths apart is common, 2 samples a
//! second. What piles up between them must not turn into delay.

mod common;

use common::{clip, BLOCK, ENGINE_RATE};
use ringpad_core::actions::{play_pad, Session};
use ringpad_core::engine::{Engine, EngineConfig, FIFO_PRIME_SECONDS};
use ringpad_core::fifo::SampleFifo;

/// The slower device runs a thousandth slow, so a minute here is 25 minutes of real use.
const SLOW: f64 = 0.999;
const BLOCKS_A_SECOND: usize = ENGINE_RATE as usize / BLOCK;
/// What the buffer waits for before it starts, and a block of each device.
const FINE_MS: f64 = FIFO_PRIME_SECONDS as f64 * 1000.0 + 20.0;

fn engine() -> (Engine, Session) {
    let mut config = EngineConfig::new(ENGINE_RATE, ENGINE_RATE, Some(ENGINE_RATE), ENGINE_RATE);
    config.ducking = false;
    config.send_volume = 1.0;
    let (engine, handle) = Engine::new(config);
    (engine, Session::new(handle))
}

/// Says how many frames a device that runs at `speed` takes or gives each block.
struct Clock {
    speed: f64,
    due: f64,
}

impl Clock {
    fn new(speed: f64) -> Self {
        Self { speed, due: 0.0 }
    }

    fn frames(&mut self) -> usize {
        self.due += BLOCK as f64 * self.speed;
        let frames = self.due as usize;
        self.due -= frames as f64;
        frames
    }
}

fn milliseconds(samples: usize) -> f64 {
    samples as f64 * 1000.0 / f64::from(ENGINE_RATE)
}

/// The first sample that is a sound and not the noise of a room.
fn heard(out: &[f32]) -> Option<usize> {
    out.iter().position(|sample| sample.abs() > 0.1)
}

/// A second of the noise a mic picks up in a room, at `rms`: random, with a normal spread.
fn room_noise(rms: f32) -> Vec<f32> {
    let mut state = 1_u64;
    let mut random = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 40) as f32 / (1_u32 << 24) as f32
    };
    let mut normal = || (0..12).map(|_| random()).sum::<f32>() - 6.0;
    (0..ENGINE_RATE).map(|_| normal() * rms).collect()
}

/// How long after the cable a pad is heard in the headphones.
fn pad_delay(engine: &mut Engine, session: &mut Session, headphones: &mut Clock) -> f64 {
    let mut out = vec![0.0; BLOCK];
    play_pad(session, 1).expect("play");
    let mut before = 0;
    for _ in 0..BLOCKS_A_SECOND {
        engine.render_virtual_mic(&mut out);
        let frames = headphones.frames();
        engine.render_headphones(&mut out[..frames]);
        if let Some(at) = heard(&out[..frames]) {
            return milliseconds(before + at);
        }
        before += frames;
    }
    panic!("the pad was not heard");
}

#[test]
fn a_pad_is_heard_as_soon_after_an_hour_as_at_the_start() {
    let (mut engine, mut session) = engine();
    let sound = clip(&[0.5; BLOCK]);
    session.pads.store(1, sound, "pad").expect("store");
    let mut headphones = Clock::new(SLOW);
    let mut out = vec![0.0; BLOCK];
    let mut delays = Vec::new();
    for _ in 0..4 {
        for _ in 0..60 * BLOCKS_A_SECOND {
            engine.render_virtual_mic(&mut out);
            let frames = headphones.frames();
            engine.render_headphones(&mut out[..frames]);
        }
        delays.push(pad_delay(&mut engine, &mut session, &mut headphones));
    }
    assert!(delays.iter().all(|&ms| ms < FINE_MS), "{delays:?} ms");
}

#[test]
fn the_voice_goes_out_as_soon_after_an_hour_in_a_noisy_room() {
    let (mut engine, _session) = engine();
    let mut cable = Clock::new(SLOW);
    let mut out = vec![0.0; BLOCK];
    // -55 dB between the words.
    let room = room_noise(0.0018);
    let mut delays = Vec::new();
    for _ in 0..4 {
        for block in room.chunks(BLOCK).cycle().take(60 * BLOCKS_A_SECOND) {
            engine.on_mic(block);
            let frames = cable.frames();
            engine.render_virtual_mic(&mut out[..frames]);
        }
        let mut before = 0;
        let word = (0..BLOCKS_A_SECOND).find_map(|_| {
            engine.on_mic(&[0.5; BLOCK]);
            let frames = cable.frames();
            engine.render_virtual_mic(&mut out[..frames]);
            let at = heard(&out[..frames]).map(|at| milliseconds(before + at));
            before += frames;
            at
        });
        delays.push(word.expect("heard"));
    }
    assert!(delays.iter().all(|&ms| ms < FINE_MS), "{delays:?} ms");
}

/// Turns of 10 samples in a minute, when the limit of 120 samples is 120 ms.
const MINUTE: usize = 6000;

/// Pulls and pushes 10 samples a turn, `turns` times, and returns what came out.
fn stream(fifo: &mut SampleFifo, turns: usize, mut sound: impl FnMut() -> f32) -> Vec<f32> {
    let mut out = Vec::new();
    for _ in 0..turns {
        out.extend(fifo.pull(10));
        let block: Vec<f32> = (0..10).map(|_| sound()).collect();
        fifo.push(&block);
    }
    out
}

#[test]
fn a_backlog_waits_for_silence_and_no_sound_is_left_out() {
    let mut fifo = SampleFifo::new(120, 30);
    let mut count = 0.0;
    let mut counting = || {
        count += 1.0;
        count
    };
    fifo.push(&(0..100).map(|_| counting()).collect::<Vec<_>>());
    let out = stream(&mut fifo, 2 * MINUTE, counting);
    assert!(out.windows(2).all(|pair| pair[1] == pair[0] + 1.0));
    assert_eq!(fifo.len(), 100);

    stream(&mut fifo, 2 * MINUTE, || 0.0);
    assert!(fifo.len() <= 40, "{} wait", fifo.len());
}
#[test]
fn a_device_that_is_late_now_and_then_cuts_the_sound_only_once() {
    let mut fifo = SampleFifo::new(120, 30);
    fifo.push(&[0.002; 90]);
    let mut holes = Vec::new();
    for _ in 0..10 {
        // Two minutes on time, then a block that comes 60 samples late.
        let mut out = stream(&mut fifo, 2 * MINUTE, || 0.002);
        out.extend(fifo.pull(60));
        fifo.push(&[0.002; 60]);
        holes.push(out.iter().filter(|&&sample| sample == 0.0).count());
    }
    assert!(holes[1..].iter().all(|&hole| hole == 0), "{holes:?}");
}
#[test]
fn a_skip_leaves_no_click_in_the_hum_of_a_room() {
    let mut fifo = SampleFifo::from_seconds(ENGINE_RATE, 0.12, FIFO_PRIME_SECONDS);
    let turn = std::f32::consts::TAU * 50.0 / ENGINE_RATE as f32;
    let mut angle = 0.0_f32;
    let mut hum = |count: usize| -> Vec<f32> {
        let next = |_| {
            angle = (angle + turn) % std::f32::consts::TAU;
            0.009 * angle.sin()
        };
        (0..count).map(next).collect()
    };
    // Three quarters of a wave too many wait: a bare cut would jump from 0 to the full level.
    fifo.push(&hum(1440 + BLOCK + 720));
    let mut last = 0.0;
    let mut step: f32 = 0.0;
    for _ in 0..61 * BLOCKS_A_SECOND {
        for sample in fifo.pull(BLOCK) {
            step = step.max((sample - last).abs());
            last = sample;
        }
        fifo.push(&hum(BLOCK));
    }
    assert_eq!(fifo.len(), 1440 + BLOCK);
    assert!(step < 0.0002, "a step of {step}");
}

/// A device that is late less often than the first watch lasts must not cut the sound every time.
#[test]
fn a_device_that_is_late_every_eleven_minutes_soon_stops_cutting_the_sound() {
    let mut fifo = SampleFifo::new(120, 30);
    fifo.push(&[0.002; 90]);
    let mut holes = Vec::new();
    for _ in 0..10 {
        let mut out = stream(&mut fifo, 11 * MINUTE, || 0.002);
        out.extend(fifo.pull(60));
        fifo.push(&[0.002; 60]);
        holes.push(out.iter().filter(|&&sample| sample == 0.0).count());
    }
    assert!(holes[4..].iter().all(|&hole| hole == 0), "{holes:?}");
}

/// Loud sound for long enough that the buffer knows what is spare, in blocks of 10.
const LOUD: usize = 2000;

/// Sends `sent` through a buffer in which `waiting` samples wait, 10 at a time.
fn through(waiting: usize, sent: &[f32]) -> Vec<f32> {
    let mut fifo = SampleFifo::new(120, 30);
    fifo.push(&sent[..waiting]);
    let mut out = Vec::new();
    for block in sent[waiting..].chunks(10) {
        out.extend(fifo.pull(10));
        fifo.push(block);
    }
    out
}

#[test]
fn a_sound_that_begins_during_a_short_silence_keeps_its_start() {
    for silence in 1..=60 {
        let mut sent = vec![0.5; LOUD];
        sent.extend(vec![0.0; silence]);
        sent.extend((1..=300).map(|n| n as f32));
        let out = through(90, &sent);
        let word: Vec<f32> = out[LOUD..].iter().copied().filter(|&s| s != 0.0).collect();
        let whole: Vec<f32> = (1..=word.len()).map(|n| n as f32).collect();
        assert_eq!(word, whole, "after a silence of {silence} samples");
        let skipped = LOUD + silence + word.len() != out.len();
        assert_eq!(skipped, silence >= 30, "a silence of {silence} samples");
    }
}

#[test]
fn a_skip_of_a_few_samples_blends_the_sound_as_it_was() {
    let room = room_noise(0.0018);
    let mut sent = vec![0.5; LOUD];
    sent.extend(&room[..100]);
    // 3 more samples wait than the 30 it starts with and the 10 of a block.
    let out = through(43, &sent);
    for ahead in 0..40 {
        let share = ((ahead + 1) as f32 / 8.0).min(1.0);
        let wanted = room[ahead] + (room[ahead + 3] - room[ahead]) * share;
        let got = out[LOUD + ahead];
        assert!(
            (got - wanted).abs() < 1e-7,
            "sample {ahead}: {got}, not {wanted}"
        );
    }
}
