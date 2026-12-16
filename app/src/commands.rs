//! Tauri commands matching the UI IPC contract.

use ringpad_core::actions;
use ringpad_core::clip::clip_from_vec;
use ringpad_core::delayed::Sound;
use ringpad_core::keys::is_valid_key_name;
use serde_json::{Map, Value};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_opener::OpenerExt as _;

use crate::changes::{self, change_settings, Changed, Order};
use crate::command_support::{
    self, emit, emit_status, lock_error, needs_audio_restart, next_clip_id, pad_by_slot,
    slot_one_based, string_error, virtual_capture_hint,
};
use crate::dto::{
    self, AudioApp, ClipInfo, DeviceInfo, MicUser, PadInfo, ShownSettings, ShownTalk, Snapshot,
};
use crate::import;
use crate::pads_store::PlayModeSetting;
use crate::play;
use crate::runtime::AppState;
use crate::settings;
use crate::shown_status::show_status;

pub(crate) use crate::command_support::{
    emit_error, emit_pads, emit_playback, emit_talk, finish_saved_pad, now_seconds,
    save_pad_metadata,
};

/// Returns a complete UI snapshot.
#[tauri::command]
pub async fn get_snapshot(state: State<'_, AppState>) -> Result<Snapshot, String> {
    read_snapshot(&state, || {
        ringpad_windows::devices::list_devices().map_err(string_error)
    })
}

/// Everything the window shows, with the devices `list_devices` reads. Each part is numbered as it
/// is read (see [`crate::readings`]), so the window can tell it from the older one of an event that
/// comes later.
fn read_snapshot(
    state: &AppState,
    list_devices: impl FnOnce() -> Result<Vec<ringpad_windows::DeviceInfo>, String>,
) -> Result<Snapshot, String> {
    let (devices, devices_raw) = state.readings.devices(list_devices)?;
    let settings = {
        let settings = state.settings.lock().map_err(lock_error)?;
        state.readings.settings(settings.clone())
    };
    let virtual_capture_hint =
        virtual_capture_hint(&devices_raw, settings.settings.virtual_output.as_deref());
    let status = state.status.lock().map_err(lock_error)?.clone();
    let pads = command_support::read_pads(state)?;
    let playback = command_support::read_playback(state)?;
    let talk = command_support::read_talk(state)?;
    Ok(Snapshot {
        page: state.newest.next_page(),
        version: env!("CARGO_PKG_VERSION"),
        backend: ringpad_windows::backend_name(),
        status,
        settings,
        devices,
        clip: command_support::read_clip(state)?,
        pads,
        playback,
        virtual_capture_hint,
        talk,
    })
}

/// Lists audio devices, and tells the window of them too.
#[tauri::command]
pub async fn list_devices(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<DeviceInfo>, String> {
    let (devices, _) = command_support::read_devices(&state)?;
    emit(&app, "devices", devices.clone());
    Ok(devices.devices)
}

/// Lists apps with audio sessions.
#[tauri::command]
pub async fn list_audio_apps() -> Result<Vec<AudioApp>, String> {
    Ok(ringpad_windows::sessions::list_audio_apps()
        .map_err(string_error)?
        .into_iter()
        .map(AudioApp::from)
        .collect())
}

/// Apps recording from any microphone right now, and whether it is Ringpad's (the recording
/// side of the virtual cable Ringpad plays into, such as "CABLE Output"). Discord records
/// while in a call or on its Voice & Video page. Sessions an app has stopped using linger
/// in Windows' list, so only active ones count.
#[tauri::command]
pub async fn mic_users(state: State<'_, AppState>) -> Result<Vec<MicUser>, String> {
    let chosen = state
        .settings
        .lock()
        .map_err(lock_error)?
        .virtual_output
        .clone();
    let devices = ringpad_windows::devices::list_devices().map_err(string_error)?;
    let ringpad_mic = ringpad_windows::devices::pick_virtual_output(&devices, chosen.as_deref())
        .ok()
        .and_then(|output| ringpad_windows::devices::matching_capture_side(&output, &devices))
        .map(|capture| capture.id);
    let mut users = Vec::new();
    for mic in devices
        .iter()
        .filter(|device| device.direction == ringpad_windows::DeviceDirection::Input)
    {
        let apps = ringpad_windows::sessions::apps_using_device(&mic.id).map_err(string_error)?;
        users.extend(
            apps.into_iter()
                .filter(|app| app.active)
                .map(|app| MicUser {
                    pid: app.pid,
                    exe: app.exe_name,
                    name: app.display_name,
                    mic: mic.name.clone(),
                    ringpad: ringpad_mic.as_deref() == Some(mic.id.as_str()),
                }),
        );
    }
    Ok(users)
}

/// Updates settings by JSON patch. `order` says which of two patches is the newer one.
#[tauri::command]
pub async fn update_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    patch: Map<String, Value>,
    order: Order,
) -> Result<settings::Settings, String> {
    let report = |settings: &ShownSettings, talk: Option<ShownTalk>| {
        if let Some(talk) = talk {
            emit(&app, "talk", talk);
        }
        emit(&app, "settings", settings.clone());
    };
    let Changed { previous, settings } = change_settings(&state, patch, order, report)?;
    if needs_audio_restart(&previous, &settings) {
        // Does nothing when another restart began since: that one took these settings with it.
        let _ = state.runtime.start_audio(&state.settings, &state.paths);
        show_status(&state, |status| emit_status(&app, status));
    }
    Ok(settings)
}

/// Captures a clip from recent history.
#[tauri::command]
pub async fn grab_clip(app: AppHandle, state: State<'_, AppState>) -> Result<ClipInfo, String> {
    let event = {
        let mut session = state.runtime.session.lock().map_err(lock_error)?;
        actions::grab(&mut session).map_err(string_error)?
    };
    match event {
        actions::ActionEvent::Clipped { path, .. } => {
            let clip = {
                let session = state.runtime.session.lock().map_err(lock_error)?;
                session.handle.current_send_clip()
            };
            let id = next_clip_id(&state);
            let info = dto::clip_info(&clip, 48_000, path.as_deref(), &id);
            let shown = command_support::keep_clip(&state, info.clone())?;
            emit(&app, "clip", shown);
            emit_playback(&app, &state);
            Ok(info)
        }
        actions::ActionEvent::NothingHeard { seconds } => Err(format!(
            "Nothing heard in the last {} s",
            seconds.round() as u32
        )),
        _ => Err("Clip failed".to_string()),
    }
}

/// Previews the current clip.
#[tauri::command]
pub async fn preview_clip(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    {
        let mut session = state.runtime.session.lock().map_err(lock_error)?;
        let clip = session.handle.current_send_clip();
        if clip.is_empty() {
            return Err("No clip yet".to_string());
        }
        session
            .handle
            .play_preview_clip(clip)
            .map_err(string_error)?;
    }
    emit_playback(&app, &state);
    Ok(())
}

/// Sends the current clip.
#[tauri::command]
pub async fn send_clip(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    play::play(&app, state.inner(), Sound::Clip)
}

/// Stops all playback.
#[tauri::command]
pub async fn stop_all(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    {
        let mut session = state.runtime.session.lock().map_err(lock_error)?;
        actions::stop_all(&mut session).map_err(string_error)?;
        let _ = session.arm.consume(now_seconds());
    }
    {
        let mut talk = state.talk.lock().map_err(lock_error)?;
        if let Some(talk) = talk.stop() {
            emit_talk(&app, &state, talk);
        }
    }
    emit_playback(&app, &state);
    Ok(())
}

/// Saves the current clip to a pad.
#[tauri::command]
pub async fn save_clip_to_pad(
    app: AppHandle,
    state: State<'_, AppState>,
    slot: usize,
) -> Result<PadInfo, String> {
    let one = slot_one_based(slot)?;
    let event = {
        let mut session = state.runtime.session.lock().map_err(lock_error)?;
        let event = actions::save_current_to_pad(&mut session, one).map_err(string_error)?;
        if matches!(event, actions::ActionEvent::SavedToPad { .. }) {
            finish_saved_pad(&state, &mut session, one)?;
        }
        event
    };
    match event {
        actions::ActionEvent::SavedToPad { .. } => {
            emit_pads(&app, &state)?;
            emit_playback(&app, &state);
            pad_by_slot(&state, one)
        }
        actions::ActionEvent::NothingToSave => Err("No clip to save".to_string()),
        _ => Err("Pad save failed".to_string()),
    }
}

/// Plays a pad.
#[tauri::command]
pub async fn play_pad(
    app: AppHandle,
    state: State<'_, AppState>,
    slot: usize,
) -> Result<(), String> {
    play::play(&app, state.inner(), Sound::Pad(slot_one_based(slot)?))
}

/// Imports an audio file into a pad.
#[tauri::command]
pub async fn import_pad(
    app: AppHandle,
    state: State<'_, AppState>,
    slot: usize,
    path: String,
) -> Result<PadInfo, String> {
    let one = slot_one_based(slot)?;
    {
        let mut session = state.runtime.session.lock().map_err(lock_error)?;
        let mut store = state.pads_store.lock().map_err(lock_error)?;
        let even_loudness = session.even_loudness;
        import::import_pad_file(
            &PathBuf::from(path),
            one,
            &state.paths.slots_dir,
            &mut session.pads,
            &mut store,
            even_loudness,
        )
        .map_err(string_error)?;
        store.save(&state.paths.pads_json).map_err(string_error)?;
    }
    emit_pads(&app, &state)?;
    pad_by_slot(&state, one)
}

/// Asks for a sound file to put on a pad. `None` when the picker is closed without one.
#[tauri::command]
pub async fn pick_sound_file(window: tauri::WebviewWindow) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    window
        .dialog()
        .file()
        .set_parent(&window)
        .set_title("Add a sound")
        .add_filter("Sound", &import::SOUND_EXTENSIONS)
        .blocking_pick_file()
        .map(|file| {
            file.into_path()
                .map(|path| path.to_string_lossy().into_owned())
        })
        .transpose()
        .map_err(string_error)
}

/// Renames a filled pad.
#[tauri::command]
pub async fn rename_pad(
    app: AppHandle,
    state: State<'_, AppState>,
    slot: usize,
    name: String,
) -> Result<PadInfo, String> {
    let one = slot_one_based(slot)?;
    {
        let mut session = state.runtime.session.lock().map_err(lock_error)?;
        command_support::rename_pad(&state, &mut session, one, &name)?;
    }
    emit_pads(&app, &state)?;
    pad_by_slot(&state, one)
}

/// Sets pad volume, also for the pad while it sounds. `order` says which of two is the newer one.
#[tauri::command]
pub async fn set_pad_volume(
    app: AppHandle,
    state: State<'_, AppState>,
    slot: usize,
    volume: f32,
    order: Order,
) -> Result<PadInfo, String> {
    let one = slot_one_based(slot)?;
    if changes::set_pad_volume(&state, one, volume, order)? {
        emit_pads(&app, &state)?;
    }
    pad_by_slot(&state, one)
}

/// Sets what a press does to a pad: restart, overlap, stop or loop.
#[tauri::command]
pub async fn set_pad_mode(
    app: AppHandle,
    state: State<'_, AppState>,
    slot: usize,
    mode: PlayModeSetting,
) -> Result<PadInfo, String> {
    let one = slot_one_based(slot)?;
    {
        let mut session = state.runtime.session.lock().map_err(lock_error)?;
        actions::set_pad_mode(&mut session, one, mode.into()).map_err(string_error)?;
        save_pad_metadata(&state, &session.pads)?;
    }
    emit_pads(&app, &state)?;
    emit_playback(&app, &state);
    pad_by_slot(&state, one)
}

/// Sets whether the person's mic goes quiet while a pad sounds, also for the pad while it sounds.
#[tauri::command]
pub async fn set_pad_mute_mic(
    app: AppHandle,
    state: State<'_, AppState>,
    slot: usize,
    mute_mic: bool,
) -> Result<PadInfo, String> {
    let one = slot_one_based(slot)?;
    {
        let mut session = state.runtime.session.lock().map_err(lock_error)?;
        let heard = actions::set_pad_mute_mic(&mut session, one, mute_mic);
        save_pad_metadata(&state, &session.pads)?;
        heard.map_err(string_error)?;
    }
    emit_pads(&app, &state)?;
    pad_by_slot(&state, one)
}

/// Sets pad hotkey.
#[tauri::command]
pub async fn set_pad_hotkey(
    app: AppHandle,
    state: State<'_, AppState>,
    slot: usize,
    hotkey: Option<String>,
) -> Result<PadInfo, String> {
    let one = slot_one_based(slot)?;
    if let Some(key) = hotkey.as_deref() {
        if !is_valid_key_name(key) {
            return Err(format!("Invalid key: {key}"));
        }
        let settings = state.settings.lock().map_err(lock_error)?;
        if settings
            .hotkeys
            .talk
            .as_deref()
            .is_some_and(|talk| talk.eq_ignore_ascii_case(key))
            || settings
                .game_talk_keys
                .iter()
                .any(|talk| talk.eq_ignore_ascii_case(key))
        {
            return Err(format!("Pad hotkey {key} conflicts with talk keys"));
        }
    }
    {
        let mut session = state.runtime.session.lock().map_err(lock_error)?;
        session.pads.set_hotkey(one, hotkey).map_err(string_error)?;
        save_pad_metadata(&state, &session.pads)?;
    }
    emit_pads(&app, &state)?;
    pad_by_slot(&state, one)
}

/// Clears a pad, and stops it if it is playing.
#[tauri::command]
pub async fn clear_pad(
    app: AppHandle,
    state: State<'_, AppState>,
    slot: usize,
) -> Result<(), String> {
    let one = slot_one_based(slot)?;
    {
        let mut session = state.runtime.session.lock().map_err(lock_error)?;
        actions::clear_pad(&mut session, one).map_err(string_error)?;
        let _ = std::fs::remove_file(import::slot_path(&state.paths.slots_dir, one));
        let mut store = state.pads_store.lock().map_err(lock_error)?;
        store.reset_slot(one);
        store.save(&state.paths.pads_json).map_err(string_error)?;
    }
    emit_pads(&app, &state)?;
    Ok(())
}

/// Starts one-shot key capture.
#[tauri::command]
pub async fn begin_key_capture(state: State<'_, AppState>) -> Result<(), String> {
    state.key_capture.store(true, Ordering::Release);
    Ok(())
}

/// Cancels one-shot key capture.
#[tauri::command]
pub async fn cancel_key_capture(state: State<'_, AppState>) -> Result<(), String> {
    state.key_capture.store(false, Ordering::Release);
    Ok(())
}

/// Plays a 1-second 440 Hz test tone.
#[tauri::command]
pub async fn play_test_tone(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    let samples: Vec<f32> = (0..48_000)
        .map(|index| {
            let phase = index as f32 * 440.0 * std::f32::consts::TAU / 48_000.0;
            phase.sin() * 0.3
        })
        .collect();
    {
        let mut session = state.runtime.session.lock().map_err(lock_error)?;
        actions::play_tone(&mut session, clip_from_vec(samples)).map_err(string_error)?;
    }
    emit_playback(&app, &state);
    Ok(())
}

/// Tests game talk-key pressing for two seconds.
#[tauri::command]
pub async fn test_talk_keys(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    {
        let mut talk = state.talk.lock().map_err(lock_error)?;
        if let Some(talk) = talk.start_test(now_seconds())? {
            emit_talk(&app, &state, talk);
        }
    }
    let release_app = app.clone();
    std::thread::Builder::new()
        .name("ringpad-talk-test".to_string())
        .spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(2));
            let state = release_app.state::<AppState>();
            let Ok(mut talk) = state.talk.lock() else {
                return;
            };
            if let Some(talk) = talk.finish_test() {
                emit_talk(&release_app, &state, talk);
            }
        })
        .map_err(string_error)?;
    Ok(())
}

/// Opens an external HTTPS URL.
#[tauri::command]
pub async fn open_external(app: AppHandle, url: String) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("Only https links can be opened".to_string());
    }
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(string_error)
}

/// Opens the clips folder.
#[tauri::command]
pub async fn open_clips_folder(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    app.opener()
        .open_path(
            state.paths.clips_dir.to_string_lossy().to_string(),
            None::<&str>,
        )
        .map_err(string_error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::test_support::state_in;

    /// A window opens while a setting changes, and the snapshot can get there after the change's
    /// event. Whatever was read later has the higher number.
    #[test]
    fn a_snapshot_is_numbered_against_the_events_around_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = state_in(dir.path());
        let before = read_snapshot(&state, no_devices).expect("snapshot");
        assert!(before.talk.talk.mic_open);
        // Push-to-talk with no key yet: the mic goes off.
        let patch = serde_json::json!({ "grabSeconds": 9.0, "micMode": "pushToTalk" });
        let patch = patch.as_object().expect("object").clone();
        let (mut told, mut talk) = (None, None);
        let order = Order { page: 1, count: 1 };
        let report = |now: &ShownSettings, changed| (told, talk) = (Some(now.clone()), changed);
        change_settings(&state, patch, order, report).expect("set");
        let (told, talk) = (told.expect("told"), talk.expect("the mic went off"));
        let pads = command_support::read_pads(&state).expect("pads");
        let playback = command_support::read_playback(&state).expect("playback");
        assert!(told.number > before.settings.number);
        assert!(!talk.talk.mic_open);
        assert!(talk.number > before.talk.number);
        assert!(pads.number > before.pads.number);
        assert!(playback.number > before.playback.number);
        assert_eq!(before.clip.clip, None);
        let clip = command_support::keep_clip(&state, clip_info("clip-1")).expect("clip");
        assert!(clip.number > before.clip.number);
        let (devices, _) = state.readings.devices(no_devices).expect("devices");
        assert!(devices.number > before.devices.number);

        let after = read_snapshot(&state, no_devices).expect("snapshot");
        assert_eq!(after.settings.settings.grab_seconds, 9.0);
        assert!(after.settings.number > told.number);
        assert!(!after.talk.talk.mic_open);
        assert!(after.talk.number > talk.number);
        assert!(after.pads.number > pads.number);
        assert!(after.playback.number > playback.number);
        assert_eq!(after.clip.clip, clip.clip);
        assert!(after.clip.number > clip.number);
        assert!(after.devices.number > devices.number);
    }

    fn no_devices() -> Result<Vec<ringpad_windows::DeviceInfo>, String> {
        Ok(Vec::new())
    }

    /// Two clips grabbed at once: the one kept last has the higher number, whichever was told
    /// first, and the window ends at the clip a snapshot would show.
    #[test]
    fn the_clip_kept_last_has_the_higher_number() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = state_in(dir.path());
        let kept: Vec<_> = std::thread::scope(|scope| {
            let grabs: Vec<_> = (0..8)
                .map(|grab| {
                    let state = &state;
                    scope.spawn(move || {
                        let id = format!("clip-{grab}");
                        command_support::keep_clip(state, clip_info(&id)).expect("clip")
                    })
                })
                .collect();
            grabs
                .into_iter()
                .map(|grab| grab.join().expect("grab"))
                .collect()
        });
        let shown = kept.iter().max_by_key(|clip| clip.number).expect("shown");
        let now = command_support::read_clip(&state).expect("clip");
        assert_eq!(now.clip, shown.clip);
    }

    fn clip_info(id: &str) -> ClipInfo {
        ClipInfo {
            id: id.to_string(),
            seconds: 1.0,
            peaks: Vec::new(),
            saved_path: None,
        }
    }
}
