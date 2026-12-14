//! Stopping, starting and restarting the audio, on a stand-in for Windows (`audio_backend::fake`).

use std::sync::Arc;

use ringpad_core::engine::Engine;

use super::test_support::state_on;
use super::*;
use crate::audio_backend::fake::FakeAudio;
use crate::settings::MicModeSetting;

const BLOCK: usize = 480;
const MIC: f32 = 0.25;

/// The loudest sample the team hears over some blocks with someone talking.
fn loudest(engine: &mut Engine) -> f32 {
    let mut loudest = 0.0_f32;
    let mut out = [0.0; BLOCK];
    for _ in 0..20 {
        engine.on_mic(&[MIC; BLOCK]);
        engine.render_virtual_mic(&mut out);
        loudest = out
            .iter()
            .fold(loudest, |most, sample| most.max(sample.abs()));
    }
    loudest
}

/// Starts the audio with someone talking all the while, and returns the loudest sample that had
/// gone out by the time the start came back. `meanwhile` runs as the devices open.
fn heard_during_a_start(
    settings: Settings,
    meanwhile: impl Fn(&AppRuntime) + Send + Sync + 'static,
) -> f32 {
    let dir = tempfile::tempdir().expect("tempdir");
    let audio = FakeAudio::new();
    let state = state_on(dir.path(), settings.clone(), &audio);
    let heard = Arc::new(Mutex::new(None));
    let (runtime, out) = (Arc::clone(&state.runtime), Arc::clone(&heard));
    audio.on_start(move |_, engine| {
        meanwhile(&runtime);
        *out.lock().expect("heard") = Some(loudest(engine));
    });
    let status = state.runtime.start_audio(&settings, &state.paths);
    assert!(matches!(status, EngineStatus::Running { .. }), "{status:?}");
    let heard = heard.lock().expect("heard").expect("the audio ran");
    heard
}

fn push_to_talk() -> Settings {
    Settings {
        mic_mode: MicModeSetting::PushToTalk,
        ..Settings::default()
    }
}

#[test]
fn a_muted_mic_is_silent_from_the_first_sample_of_a_restart() {
    assert_eq!(heard_during_a_start(push_to_talk(), |_| ()), 0.0);
}

#[test]
fn a_mic_muted_while_the_devices_open_is_silent_at_once() {
    let mute = |runtime: &AppRuntime| runtime.set_mic_open(false);
    assert_eq!(heard_during_a_start(Settings::default(), mute), 0.0);
}

#[test]
fn an_open_mic_is_heard_through_a_restart() {
    let open = |runtime: &AppRuntime| runtime.set_mic_open(true);
    assert_eq!(heard_during_a_start(Settings::default(), |_| ()), MIC);
    assert_eq!(heard_during_a_start(push_to_talk(), open), MIC);
}

#[test]
fn the_mic_switch_works_on_the_engine_that_runs_now() {
    let dir = tempfile::tempdir().expect("tempdir");
    let audio = FakeAudio::new();
    let state = state_on(dir.path(), Settings::default(), &audio);
    for _ in 0..2 {
        state
            .runtime
            .start_audio(&Settings::default(), &state.paths);
    }
    let started = audio.started();
    assert!(started[0].engine.lock().expect("engine").is_none());
    let mut engine = started[1].engine.lock().expect("engine");
    let engine = engine.as_mut().expect("runs");
    assert_eq!(loudest(engine), MIC);
    state.runtime.set_mic_open(false);
    loudest(engine);
    assert_eq!(loudest(engine), 0.0);
    state.runtime.set_mic_open(true);
    assert_eq!(loudest(engine), MIC);
}
