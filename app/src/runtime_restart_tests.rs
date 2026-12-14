//! Stopping, starting and restarting the audio, on a stand-in for Windows (`audio_backend::fake`).

use std::cell::RefCell;
use std::sync::{mpsc, Arc};
use std::thread;

use ringpad_core::engine::Engine;

use super::test_support::state_on;
use super::*;
use crate::audio_backend::fake::{FakeAudio, Started};
use crate::settings::MicModeSetting;
use crate::shown_status::{show_status, tick_status};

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
    let state = state_on(dir.path(), settings, &audio);
    let heard = Arc::new(Mutex::new(None));
    let (runtime, out) = (Arc::clone(&state.runtime), Arc::clone(&heard));
    audio.on_start(move |_, engine| {
        meanwhile(&runtime);
        *out.lock().expect("heard") = Some(loudest(engine));
    });
    let status = start(&state);
    assert!(
        matches!(status, Some(EngineStatus::Running { .. })),
        "{status:?}"
    );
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
    let mute = |runtime: &AppRuntime| runtime.mic_open.store(false, Ordering::Release);
    assert_eq!(heard_during_a_start(Settings::default(), mute), 0.0);
}

#[test]
fn an_open_mic_is_heard_through_a_restart() {
    let open = |runtime: &AppRuntime| runtime.mic_open.store(true, Ordering::Release);
    assert_eq!(heard_during_a_start(Settings::default(), |_| ()), MIC);
    assert_eq!(heard_during_a_start(push_to_talk(), open), MIC);
}

#[test]
fn the_mic_switch_works_on_the_engine_that_runs_now() {
    let dir = tempfile::tempdir().expect("tempdir");
    let audio = FakeAudio::new();
    let state = state_on(dir.path(), Settings::default(), &audio);
    for _ in 0..2 {
        start(&state);
    }
    let started = audio.started();
    assert!(started[0].engine.lock().expect("engine").is_none());
    let mut engine = started[1].engine.lock().expect("engine");
    let engine = engine.as_mut().expect("runs");
    assert_eq!(loudest(engine), MIC);
    state.runtime.mic_open.store(false, Ordering::Release);
    loudest(engine);
    assert_eq!(loudest(engine), 0.0);
    state.runtime.mic_open.store(true, Ordering::Release);
    assert_eq!(loudest(engine), MIC);
}

fn with_headphones(id: &str) -> Settings {
    Settings {
        headphones: Some(id.to_string()),
        ..Settings::default()
    }
}

fn recording_an_app() -> Settings {
    Settings {
        source: SourceSetting::App {
            exe: "game.exe".to_string(),
            name: "Game".to_string(),
        },
        ..Settings::default()
    }
}

fn change(state: &AppState, next: Settings) {
    *state.settings.lock().expect("settings") = next;
}

fn start(state: &AppState) -> Option<EngineStatus> {
    state.runtime.start_audio(&state.settings, &state.paths)
}

/// The one start that still runs. Pads, volume and the clip go through the session's handle, so
/// this also checks that the handle belongs to it.
fn the_one_that_runs(state: &AppState, audio: &FakeAudio) -> Arc<Started> {
    let runs: Vec<_> = audio
        .started()
        .into_iter()
        .filter(|started| started.engine.lock().expect("engine").is_some())
        .collect();
    assert_eq!(runs.len(), 1, "audio that runs");
    let sound = ringpad_core::clip::clip_from_vec(vec![0.5; BLOCK * 4]);
    let mut session = state.runtime.session.lock().expect("session");
    session.handle.play_send_clip(sound).expect("play");
    let mut engine = runs[0].engine.lock().expect("engine");
    let mut out = [0.0; BLOCK];
    engine.as_mut().expect("runs").render_virtual_mic(&mut out);
    assert!(
        out[BLOCK - 1] > 0.0,
        "the session plays on the audio that runs"
    );
    Arc::clone(&runs[0])
}

#[test]
fn a_slow_start_does_not_put_older_settings_over_newer_ones() {
    let dir = tempfile::tempdir().expect("tempdir");
    let audio = FakeAudio::new();
    let state = state_on(dir.path(), with_headphones("phones"), &audio);
    // The first start takes until the second one is done, or a moment when that one has to wait.
    let (begun_tx, begun) = mpsc::channel();
    let (done, done_rx) = mpsc::channel();
    let done_rx = Mutex::new(done_rx);
    audio.on_start(move |config, _| {
        if config.headphones_id.as_deref() == Some("phones") {
            begun_tx.send(()).expect("begun");
            let wait = Duration::from_millis(300);
            let _ = done_rx.lock().expect("done").recv_timeout(wait);
        }
    });
    thread::scope(|scope| {
        scope.spawn(|| start(&state));
        begun.recv().expect("the first start");
        change(&state, with_headphones("speakers"));
        start(&state);
        let _ = done.send(());
    });
    let runs = the_one_that_runs(&state, &audio);
    assert_eq!(runs.config.headphones_id.as_deref(), Some("speakers"));
}

#[test]
fn many_restarts_at_once_leave_one_engine_and_the_session_on_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let audio = FakeAudio::new();
    let state = state_on(dir.path(), Settings::default(), &audio);
    // Devices do not all open equally fast.
    audio.on_start(|config, _| {
        if config.headphones_id.as_deref() == Some("phones") {
            thread::sleep(Duration::from_millis(2));
        }
    });
    for _ in 0..25 {
        thread::scope(|scope| {
            for id in ["phones", "speakers", "phones", "speakers"] {
                let state = &state;
                scope.spawn(move || {
                    for _ in 0..4 {
                        change(state, with_headphones(id));
                        start(state);
                    }
                });
            }
        });
        let runs = the_one_that_runs(&state, &audio);
        let wanted = state.settings.lock().expect("settings").headphones.clone();
        assert_eq!(runs.config.headphones_id, wanted);
    }
}

#[test]
fn a_restart_that_a_newer_one_covers_is_dropped() {
    let dir = tempfile::tempdir().expect("tempdir");
    let audio = FakeAudio::new();
    let state = state_on(dir.path(), with_headphones("phones"), &audio);
    let runtime = &state.runtime;
    change(&state, with_headphones("speakers"));
    let asked = runtime.asked_now();
    // Another thread gets its turn first. It reads the settings as they are by then.
    assert!(start(&state).is_some());
    let late = runtime.restart(asked, &state.settings, &state.paths, Restart::Always);
    assert_eq!(late, None);
    assert_eq!(audio.started().len(), 1);
    // Asked for after that start, it counts.
    assert!(start(&state).is_some());
    assert_eq!(audio.started().len(), 2);
}

#[test]
fn a_retry_never_brings_back_settings_from_before_a_change() {
    let dir = tempfile::tempdir().expect("tempdir");
    let audio = FakeAudio::new();
    let state = state_on(dir.path(), recording_an_app(), &audio);
    let waiting = start(&state);
    assert!(
        matches!(waiting, Some(EngineStatus::Waiting { .. })),
        "{waiting:?}"
    );

    // The person records what they hear instead, with the cable gone for a moment.
    let all = audio.devices().expect("devices");
    let no_cable = all.iter().filter(|device| device.id != "cable");
    audio.set_devices(no_cable.cloned().collect());
    change(&state, Settings::default());
    let status = start(&state);
    assert!(
        matches!(status, Some(EngineStatus::NeedsSetup { .. })),
        "{status:?}"
    );
    audio.set_devices(all);
    audio.set_apps_open(true);
    state.runtime.retry_audio(&state.settings, &state.paths);
    let game = SourceSpec::App("game.exe".to_string());
    let recorded = |started: &Arc<Started>| started.config.source == game;
    assert!(
        !audio.started().iter().any(recorded),
        "the game was recorded"
    );
    state.runtime.refresh_audio(&state.settings, &state.paths);
    let runs = the_one_that_runs(&state, &audio);
    assert_eq!(runs.config.source, SourceSpec::DefaultOutputLoopback);
}

#[test]
fn recording_starts_once_the_app_opens_and_waits_again_when_it_closes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let audio = FakeAudio::new();
    let state = state_on(dir.path(), recording_an_app(), &audio);
    let retry = || state.runtime.retry_audio(&state.settings, &state.paths);
    let rebind = || {
        state
            .runtime
            .rebind_closed_app(&state.settings, &state.paths)
    };
    start(&state);
    assert_eq!((retry(), rebind()), (None, None), "still closed");
    assert_eq!(audio.started().len(), 1);

    audio.set_apps_open(true);
    let status = retry();
    assert!(
        matches!(status, Some(EngineStatus::Running { .. })),
        "{status:?}"
    );
    let runs = the_one_that_runs(&state, &audio);
    assert_eq!(runs.config.source, SourceSpec::App("game.exe".to_string()));
    assert_eq!((retry(), rebind()), (None, None), "it records");

    audio.set_apps_open(false);
    let status = rebind();
    assert!(
        matches!(status, Some(EngineStatus::Waiting { .. })),
        "{status:?}"
    );
    let runs = the_one_that_runs(&state, &audio);
    assert_eq!(runs.config.source, SourceSpec::Nothing);
}

#[test]
fn a_device_change_restarts_only_when_it_matters() {
    let dir = tempfile::tempdir().expect("tempdir");
    let audio = FakeAudio::new();
    let state = state_on(dir.path(), with_headphones("phones"), &audio);
    let refresh = || state.runtime.refresh_audio(&state.settings, &state.paths);
    assert!(refresh().is_some(), "nothing runs yet");
    assert_eq!(refresh(), None, "nothing changed");
    let all = audio.devices().expect("devices");
    let no_mic = all.iter().filter(|device| device.id != "mic");
    audio.set_devices(no_mic.cloned().collect());
    assert!(refresh().is_some(), "the mic is gone");
    assert_eq!(audio.started().len(), 2);
}

/// Two restarts can report their status in the wrong order. The app asks again every two seconds,
/// so the answer must be the last start's also when that one failed.
#[test]
fn the_status_is_the_one_of_the_last_start_also_when_it_failed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let audio = FakeAudio::new();
    let state = state_on(dir.path(), Settings::default(), &audio);
    assert_eq!(state.runtime.audio_status(), None);
    assert_eq!(start(&state), state.runtime.audio_status());
    audio.set_devices(Vec::new());
    let failed = start(&state);
    assert!(
        matches!(failed, Some(EngineStatus::NeedsSetup { .. })),
        "{failed:?}"
    );
    assert_eq!(state.runtime.audio_status(), failed);
}

/// The audio thread can end by itself: a device fails, or the thread panics.
#[test]
fn a_refresh_starts_audio_that_ended_by_itself() {
    let dir = tempfile::tempdir().expect("tempdir");
    let audio = FakeAudio::new();
    let state = state_on(dir.path(), Settings::default(), &audio);
    start(&state);
    let ended = Arc::clone(&audio.started()[0]);
    let reason = "Audio stopped unexpectedly".to_string();
    ended.engine.lock().expect("engine").take();
    *ended.status.lock().expect("status") = ringpad_windows::ServiceStatus::Stopped {
        reason: reason.clone(),
    };
    let status = state.runtime.audio_status();
    assert_eq!(status, Some(EngineStatus::Stopped { reason }));
    let status = state.runtime.refresh_audio(&state.settings, &state.paths);
    assert!(
        matches!(status, Some(EngineStatus::Running { .. })),
        "{status:?}"
    );
    the_one_that_runs(&state, &audio);
}

/// The timer and the talk key each change the talk state on a thread of their own and tell the
/// window about it afterwards. Whoever tells it last must not decide about the mic.
#[test]
fn the_mic_follows_the_talk_key_and_not_the_last_message_about_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let audio = FakeAudio::new();
    let state = state_on(dir.path(), push_to_talk(), &audio);
    let key = |down| {
        let mut talk = state.talk.lock().expect("talk");
        talk.on_talk_key(down).expect("changed")
    };
    let heard = || {
        let runs = audio.started().pop().expect("started");
        let mut engine = runs.engine.lock().expect("engine");
        let engine = engine.as_mut().expect("runs");
        loudest(engine);
        loudest(engine)
    };
    for (last, level) in [(false, 0.0), (true, MIC)] {
        start(&state);
        key(!last);
        assert_eq!(heard(), MIC - level, "before the last change");
        key(last);
        assert_eq!(heard(), level, "after it");
        start(&state);
        assert_eq!(heard(), level, "after a restart");
        if last {
            key(false);
        } else {
            // The second round starts from a held key.
            key(true);
        }
    }
}

/// Ends the audio that runs now, as a device that fails or a panic does.
fn end_by_itself(audio: &FakeAudio) -> EngineStatus {
    let ended = audio.started().pop().expect("started");
    let reason = "Audio stopped unexpectedly".to_string();
    *ended.status.lock().expect("status") = ringpad_windows::ServiceStatus::Stopped {
        reason: reason.clone(),
    };
    EngineStatus::Stopped { reason }
}

/// The audio fails, a restart brings it back, and it fails again before the timer has looked.
#[test]
fn audio_that_fails_again_right_after_a_restart_is_shown_as_stopped() {
    let dir = tempfile::tempdir().expect("tempdir");
    let audio = FakeAudio::new();
    let state = state_on(dir.path(), Settings::default(), &audio);
    let told = RefCell::new(Vec::new());
    let numbers = RefCell::new(Vec::new());
    let tell = |shown: &ShownStatus| {
        told.borrow_mut().push(shown.status.clone());
        numbers.borrow_mut().push(shown.number);
    };
    start(&state);
    show_status(&state, tell);
    let stopped = end_by_itself(&audio);
    tick_status(&state, tell);
    assert_eq!(told.borrow().last(), Some(&stopped));

    start(&state);
    show_status(&state, tell);
    assert!(matches!(
        told.borrow().last(),
        Some(EngineStatus::Running { .. })
    ));
    end_by_itself(&audio);
    tick_status(&state, tell);
    assert_eq!(told.borrow().last(), Some(&stopped));
    // A window that opens now gets it with the number it was told with.
    let shown = state.status.lock().expect("status").clone();
    assert_eq!(shown.status, stopped);
    assert_eq!(Some(&shown.number), numbers.borrow().last());
    // And once only.
    tick_status(&state, tell);
    assert_eq!(told.borrow().len(), 4, "{:?}", told.borrow());
    assert_eq!(numbers.into_inner(), [1, 2, 3, 4], "each is newer");
}

/// Whoever restarted the audio shows its status a moment later. By then it can be over.
#[test]
fn a_restart_shows_the_status_as_it_is_by_then() {
    let dir = tempfile::tempdir().expect("tempdir");
    let audio = FakeAudio::new();
    let state = state_on(dir.path(), Settings::default(), &audio);
    let last = RefCell::new(None);
    let tell = |shown: &ShownStatus| *last.borrow_mut() = Some(shown.status.clone());
    start(&state);
    let stopped = end_by_itself(&audio);
    tick_status(&state, tell);
    show_status(&state, tell);
    assert_eq!(last.into_inner(), Some(stopped));
}

/// Stopping waits for the audio thread to end. Nobody who asks for the status waits along.
#[test]
fn the_status_can_be_read_while_the_audio_stops() {
    let dir = tempfile::tempdir().expect("tempdir");
    let audio = FakeAudio::new();
    let state = state_on(dir.path(), Settings::default(), &audio);
    let (runtime, free) = (Arc::downgrade(&state.runtime), Arc::new(Mutex::new(None)));
    let seen = Arc::clone(&free);
    audio.on_stop(move || {
        // Gone when the test is over and all of it is dropped.
        let Some(runtime) = runtime.upgrade() else {
            return;
        };
        let free = runtime.audio.try_lock().is_ok();
        *seen.lock().expect("seen") = Some(free);
    });
    let before = start(&state).expect("started");
    show_status(&state, |_| ());
    start(&state);
    assert_eq!(*free.lock().expect("free"), Some(true));
    // In between there is no audio to ask about, and what was shown stays.
    state.runtime.stop_audio();
    show_status(&state, |status| panic!("{status:?}"));
    assert_eq!(state.status.lock().expect("status").status, before);
}
