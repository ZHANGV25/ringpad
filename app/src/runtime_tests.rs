use super::test_support::{new_engine, state_in, state_with};
use super::*;
use crate::audio_backend::fake::device;

fn devices(default_output: &str) -> Vec<DeviceInfo> {
    vec![
        device(
            "phones",
            DeviceDirection::Output,
            default_output == "phones",
        ),
        device(
            "speakers",
            DeviceDirection::Output,
            default_output == "speakers",
        ),
        device("spdif", DeviceDirection::Output, false),
        device("cable", DeviceDirection::Output, false),
        device("mic", DeviceDirection::Input, true),
    ]
}

fn planned(settings: &Settings, devices: &[DeviceInfo]) -> Result<AudioPlan, EngineStatus> {
    plan_audio(settings, devices, &Arc::default())
}

fn key(settings: &Settings, devices: &[DeviceInfo]) -> String {
    planned(settings, devices)
        .map(|plan| plan.key)
        .unwrap_or_default()
}

/// Plays a steady sound under a steady voice. Returns the last sample the team hears, and the
/// last one in the headphones.
fn heard(state: &AppState, engine: &mut Engine, sound: f32, voice: f32) -> (f32, f32) {
    let clip = ringpad_core::clip::clip_from_vec(vec![sound; 48_000]);
    let play = |session: &mut Session| session.handle.play_send_clip(clip);
    play(&mut state.runtime.session.lock().expect("session")).expect("play");
    let (mut team, mut phones) = ([0.0; 480], [0.0; 480]);
    for _ in 0..40 {
        engine.on_mic(&[voice; 480]);
        engine.render_virtual_mic(&mut team);
        engine.render_headphones(&mut phones);
    }
    (team[479], phones[479])
}

fn close(actual: f32, expected: f32) {
    assert!(
        (actual - expected).abs() < 1e-3,
        "{actual} is not {expected}"
    );
}

#[test]
fn levels_changed_while_waiting_for_an_app_are_kept_when_it_opens() {
    let dir = tempfile::tempdir().expect("tempdir");
    let when_the_wait_began = Settings {
        send_volume: 0.9,
        monitor_volume: 0.8,
        ducking: true,
        grab_seconds: 5.0,
        even_loudness: true,
        ..Settings::default()
    };
    let state = state_with(dir.path(), when_the_wait_began.clone());
    let now = Settings {
        send_volume: 0.2,
        monitor_volume: 0.3,
        ducking: false,
        grab_seconds: 9.0,
        even_loudness: false,
        ..when_the_wait_began.clone()
    };
    crate::command_support::apply_live_settings(&state, &when_the_wait_began, &now);

    // The app opens, and audio restarts.
    let (mut engine, handle) = new_engine();
    state.runtime.replace_session(handle, &state.paths);

    let (team, phones) = heard(&state, &mut engine, 1.0, 0.0);
    close(team, 0.2);
    close(phones, 0.3);
    close(heard(&state, &mut engine, 0.0, 0.5).0, 0.5);
    let session = state.runtime.session.lock().expect("session");
    assert_eq!((session.seconds, session.even_loudness), (9.0, false));
}

#[test]
fn the_first_engine_starts_at_the_saved_levels() {
    let dir = tempfile::tempdir().expect("tempdir");
    let saved = Settings {
        send_volume: 0.25,
        monitor_volume: 0.35,
        ducking: false,
        ..Settings::default()
    };
    let state = state_with(dir.path(), saved);
    let (mut engine, handle) = new_engine();
    state.runtime.replace_session(handle, &state.paths);
    let (team, phones) = heard(&state, &mut engine, 1.0, 0.0);
    close(team, 0.25);
    close(phones, 0.35);
    close(heard(&state, &mut engine, 0.0, 0.5).0, 0.5);
}

/// The UI's fake engine is held to the same result (`fakePadModes.test.ts`).
#[test]
fn a_clip_saved_over_a_pad_replaces_the_sound_and_leaves_the_settings() {
    use ringpad_core::pads::PlayMode;

    let dir = tempfile::tempdir().expect("tempdir");
    let state = state_in(dir.path());
    let mut session = state.runtime.session.lock().expect("session");
    let clip = |level| ringpad_core::clip::clip_from_vec(vec![level; 8]);
    let pads = &mut session.pads;
    pads.store(2, clip(0.1), "Pad 2").expect("store");
    pads.set_volume(2, 0.3).expect("volume");
    pads.set_hotkey(2, Some("f5".to_string())).expect("hotkey");
    pads.set_mode(2, PlayMode::Loop).expect("mode");
    pads.set_mute_mic(2, true).expect("mute");
    crate::command_support::save_pad_metadata(&state, &session.pads).expect("save");

    session.handle.load_send_clip(clip(0.7)).expect("load");
    ringpad_core::actions::save_current_to_pad(&mut session, 2).expect("save");
    // What both the command and the hotkey do next.
    crate::command_support::finish_saved_pad(&state, &mut session, 2).expect("finish");

    let pad = session.pads.get(2).expect("slot").expect("pad");
    assert_eq!(pad.clip[0], 0.7);
    assert_eq!((pad.name.as_str(), pad.volume), ("Pad 2", 0.3));
    assert_eq!(pad.hotkey.as_deref(), Some("f5"));
    assert_eq!((pad.mode, pad.mute_mic), (PlayMode::Loop, true));
    let on_disk = PadsStore::load(&state.paths.pads_json).expect("load");
    let saved = on_disk.get(2).expect("slot");
    assert_eq!((saved.name.as_str(), saved.volume), ("Pad 2", 0.3));
    assert_eq!(saved.hotkey.as_deref(), Some("f5"));
    assert!(saved.mute_mic);
}

#[test]
fn a_volume_set_while_audio_restarts_is_not_undone_by_the_restart() {
    let dir = tempfile::tempdir().expect("tempdir");
    let state = state_in(dir.path());
    let set_volume = |volume| {
        let mut session = state.runtime.session.lock().expect("session");
        ringpad_core::actions::set_pad_volume(&mut session, 1, volume).expect("volume");
        crate::command_support::save_pad_metadata(&state, &session.pads).expect("save");
    };
    let sound = ringpad_core::clip::clip_from_vec(vec![0.1; 8]);
    let store = |session: &mut Session| session.pads.store(1, sound, "Pad 1");
    store(&mut state.runtime.session.lock().expect("session")).expect("store");
    set_volume(0.9);

    // The restart has its new engine when the slider moves once more.
    let (_, handle) = Engine::new(EngineConfig::new(48_000, 48_000, None, 48_000));
    set_volume(0.2);
    state.runtime.replace_session(handle, &state.paths);

    // Any later save writes what the session holds.
    let session = state.runtime.session.lock().expect("session");
    crate::command_support::save_pad_metadata(&state, &session.pads).expect("save");
    let saved = PadsStore::load(&state.paths.pads_json).expect("load");
    assert_eq!(saved.get(1).expect("slot").volume, 0.2);
}

#[test]
fn a_new_default_output_restarts_only_sources_that_follow_it() {
    let follows = Settings {
        headphones: Some("phones".to_string()),
        ..Settings::default()
    };
    assert_ne!(
        key(&follows, &devices("phones")),
        key(&follows, &devices("speakers"))
    );

    let app = Settings {
        source: SourceSetting::App {
            exe: "Discord.exe".to_string(),
            name: "Discord".to_string(),
        },
        ..follows
    };
    assert_eq!(
        key(&app, &devices("phones")),
        key(&app, &devices("speakers"))
    );
}

#[test]
fn relays_only_a_recorded_device() {
    let spdif = Settings {
        source: SourceSetting::Device {
            id: "spdif".to_string(),
        },
        relay_source: true,
        ..Settings::default()
    };
    let plan = planned(&spdif, &devices("phones")).expect("plan");
    assert!(plan.config.forward_source);
    assert_eq!(plan.label, "spdif name");

    let default = Settings {
        relay_source: true,
        ..Settings::default()
    };
    let plan = planned(&default, &devices("phones")).expect("plan");
    assert!(!plan.config.forward_source);
    assert_eq!(plan.label, "what you hear");
}

#[test]
fn needs_setup_without_a_cable_and_names_a_missing_device() {
    let no_cable: Vec<_> = devices("phones")
        .into_iter()
        .filter(|device| device.virtual_cable.is_none())
        .collect();
    assert!(matches!(
        planned(&Settings::default(), &no_cable),
        Err(EngineStatus::NeedsSetup { .. })
    ));
    let gone = SourceSetting::Device {
        id: "usb".to_string(),
    };
    assert_eq!(
        source_label(&gone, &devices("phones")),
        "a disconnected device"
    );
}

#[test]
fn every_setting_that_needs_a_restart_is_in_the_key() {
    let second_cable = DeviceInfo {
        virtual_cable: Some(ringpad_windows::VirtualCable::VbCable),
        ..device("cable2", DeviceDirection::Output, false)
    };
    let mut listed = devices("phones");
    listed.push(second_cable);
    let record = |id: &str| SourceSetting::Device { id: id.to_string() };
    let base = Settings {
        source: record("phones"),
        ..Settings::default()
    };
    let changes: [(&str, Settings); 6] = [
        (
            "source",
            Settings {
                source: SourceSetting::Default,
                ..base.clone()
            },
        ),
        (
            "relay",
            Settings {
                relay_source: !base.relay_source,
                ..base.clone()
            },
        ),
        (
            "mic off",
            Settings {
                mic_enabled: !base.mic_enabled,
                ..base.clone()
            },
        ),
        (
            "headphones",
            Settings {
                headphones: Some("spdif".to_string()),
                ..base.clone()
            },
        ),
        (
            "cable",
            Settings {
                virtual_output: Some("cable2".to_string()),
                ..base.clone()
            },
        ),
        (
            "history",
            Settings {
                history_seconds: base.history_seconds + 10.0,
                ..base.clone()
            },
        ),
    ];
    for (what, next) in changes {
        assert!(
            crate::command_support::needs_audio_restart(&base, &next),
            "{what}"
        );
        assert_ne!(key(&base, &listed), key(&next, &listed), "{what}");
    }
}

/// Pad 2 gets its name in one way or another, then a new sound.
#[test]
fn a_new_sound_takes_over_an_automatic_name_and_leaves_a_typed_one() {
    type Name = fn(&AppState);
    let names: [(&str, Name, bool); 6] = [
        ("typed", |state| type_name(state, "Airhorn"), true),
        (
            "typed over a file's name",
            |state| {
                import(state, "boing");
                type_name(state, "Airhorn");
            },
            true,
        ),
        ("a clip's", |_| (), false),
        ("a file's", |state| import(state, "boing"), false),
        (
            "typed and emptied again",
            |state| {
                type_name(state, "Airhorn");
                type_name(state, "  ");
            },
            false,
        ),
        (
            "the automatic one, typed",
            |state| {
                type_name(state, "Airhorn");
                type_name(state, "Pad 2");
            },
            false,
        ),
    ];
    for (how, name, typed) in names {
        for reopened in [false, true] {
            let dir = tempfile::tempdir().expect("tempdir");
            let mut state = state_in(dir.path());
            save_clip(&state);
            name(&state);
            if reopened {
                let saved = PadsStore::load(&state.paths.pads_json).expect("load");
                state = AppState::new(state.paths.clone(), Settings::default(), saved);
            }
            save_clip(&state);
            let expected = if typed { "Airhorn" } else { "Pad 2" };
            assert_eq!(
                names_of_pad_2(&state),
                [expected; 2],
                "{how}, a clip, {reopened}"
            );
            import(&state, "horn");
            let expected = if typed { "Airhorn" } else { "horn" };
            assert_eq!(
                names_of_pad_2(&state),
                [expected; 2],
                "{how}, a file, {reopened}"
            );
        }
    }
}

fn type_name(state: &AppState, name: &str) {
    let mut session = state.runtime.session.lock().expect("session");
    crate::command_support::rename_pad(state, &mut session, 2, name).expect("rename");
}

fn save_clip(state: &AppState) {
    let mut session = state.runtime.session.lock().expect("session");
    let clip = ringpad_core::clip::clip_from_vec(vec![0.7; 480]);
    session.handle.load_send_clip(clip).expect("load");
    ringpad_core::actions::save_current_to_pad(&mut session, 2).expect("save");
    crate::command_support::finish_saved_pad(state, &mut session, 2).expect("finish");
}

fn import(state: &AppState, name: &str) {
    let file = state.paths.data_dir.join(format!("{name}.wav"));
    ringpad_core::clip_files::save_wav(&[0.2; 4_800], 48_000, &file).expect("wav");
    let mut session = state.runtime.session.lock().expect("session");
    let mut store = state.pads_store.lock().expect("store");
    let slots = &state.paths.slots_dir;
    crate::import::import_pad_file(&file, 2, slots, &mut session.pads, &mut store, false)
        .expect("import");
    store.save(&state.paths.pads_json).expect("save");
}

/// On the board, and in the file.
fn names_of_pad_2(state: &AppState) -> [String; 2] {
    let session = state.runtime.session.lock().expect("session");
    let pad = session.pads.get(2).expect("slot").expect("pad");
    let saved = PadsStore::load(&state.paths.pads_json).expect("load");
    [pad.name.clone(), saved.get(2).expect("slot").name.clone()]
}
