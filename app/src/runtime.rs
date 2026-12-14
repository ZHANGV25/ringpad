//! Runtime ownership for audio, input, watcher, and shared app state.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ringpad_core::actions::{load_slots, Session};
use ringpad_core::engine::{Engine, EngineConfig, EngineHandle};
use ringpad_windows::devices::{pick_headphones, pick_mic, pick_virtual_output};
use ringpad_windows::{
    BackendError, DeviceDirection, DeviceInfo, DeviceWatcher, HotkeyListener, ServiceConfig,
    SourceSpec,
};

use crate::audio_backend::{AudioBackend, RunningAudio, WindowsAudio};
use crate::dto::{ClipInfo, EngineStatus};
use crate::pads_store::PadsStore;
use crate::paths::AppPaths;
use crate::settings::{Settings, SourceSetting};

/// Shared application state managed by Tauri.
pub struct AppState {
    /// Resolved data paths.
    pub paths: AppPaths,
    /// Current settings.
    pub settings: Mutex<Settings>,
    /// Pad metadata.
    pub pads_store: Mutex<PadsStore>,
    /// Running backend pieces.
    pub runtime: Arc<AppRuntime>,
    /// One-shot key capture flag.
    pub key_capture: AtomicBool,
    /// Whether Quit was explicitly requested.
    pub quit: AtomicBool,
    /// False while the main window is minimized: its webview sleeps and gets no meters or peaks.
    pub window_awake: AtomicBool,
    /// Monotonic clip id fallback.
    pub clip_counter: AtomicU64,
    /// Last captured clip DTO.
    pub last_clip: Mutex<Option<ClipInfo>>,
    /// Last reported status.
    pub status: Mutex<EngineStatus>,
    /// Talk controller.
    pub talk: Mutex<crate::talk::TalkController>,
}

/// Runtime pieces that must be stopped explicitly.
pub struct AppRuntime {
    /// Core session and engine handle.
    pub session: Arc<Mutex<Session>>,
    backend: Box<dyn AudioBackend>,
    audio: Mutex<Option<Box<dyn RunningAudio>>>,
    hotkeys: Mutex<Option<HotkeyListener>>,
    watcher: Mutex<Option<DeviceWatcher>>,
    retry: Mutex<Option<Settings>>,
    /// Identifies the devices the running service uses; see `plan_audio`.
    running_key: Mutex<Option<String>>,
    /// What the running service records, for the status line.
    label: Mutex<String>,
    /// The app the running service waits for, while it records nothing.
    waiting_for: Mutex<Option<String>>,
    /// The person's mic switch. Every engine shares it, so it holds across restarts.
    mic_open: Arc<AtomicBool>,
}

impl AppState {
    /// Builds app state around persisted settings and metadata.
    pub fn new(paths: AppPaths, settings: Settings, pads_store: PadsStore) -> Self {
        Self::with_backend(paths, settings, pads_store, Box::new(WindowsAudio))
    }

    fn with_backend(
        paths: AppPaths,
        settings: Settings,
        pads_store: PadsStore,
        backend: Box<dyn AudioBackend>,
    ) -> Self {
        let talk = crate::talk::TalkController::new(
            settings.clone(),
            Box::new(ringpad_windows::KeyPresser::new()),
            paths.data_dir.clone(),
        );
        let mic_open = Arc::new(AtomicBool::new(talk.mic_open()));
        let mut config = EngineConfig::new(48_000, 48_000, None, 48_000);
        config.mic_open = Arc::clone(&mic_open);
        let (_, handle) = Engine::new(config);
        let mut session = Session::new(handle);
        session.seconds = settings.grab_seconds;
        session.even_loudness = settings.even_loudness;
        session.clips_dir = Some(paths.clips_dir.clone());
        session.slots_dir = Some(paths.slots_dir.clone());
        let _ = load_slots(&mut session);
        pads_store.apply_to_bank(&mut session.pads);
        session.handle.set_send_volume(settings.send_volume);
        session.handle.set_monitor_volume(settings.monitor_volume);
        session.handle.set_ducking(settings.ducking);
        Self {
            paths,
            settings: Mutex::new(settings),
            pads_store: Mutex::new(pads_store),
            runtime: Arc::new(AppRuntime {
                session: Arc::new(Mutex::new(session)),
                backend,
                audio: Mutex::new(None),
                hotkeys: Mutex::new(None),
                watcher: Mutex::new(None),
                retry: Mutex::new(None),
                running_key: Mutex::new(None),
                label: Mutex::new(String::new()),
                waiting_for: Mutex::new(None),
                mic_open,
            }),
            key_capture: AtomicBool::new(false),
            quit: AtomicBool::new(false),
            window_awake: AtomicBool::new(true),
            clip_counter: AtomicU64::new(0),
            last_clip: Mutex::new(None),
            status: Mutex::new(EngineStatus::Starting),
            talk: Mutex::new(talk),
        }
    }
}

impl AppRuntime {
    /// Stores the hotkey listener so it lives for the process.
    pub fn set_hotkeys(&self, listener: HotkeyListener) {
        if let Ok(mut hotkeys) = self.hotkeys.lock() {
            *hotkeys = Some(listener);
        }
    }

    /// Starts the device watcher.
    pub fn start_watcher(
        &self,
        callback: impl Fn(Vec<ringpad_windows::DeviceInfo>) + Send + 'static,
    ) -> Result<(), BackendError> {
        let watcher = DeviceWatcher::start(Duration::from_secs(2), callback)?;
        if let Ok(mut current) = self.watcher.lock() {
            *current = Some(watcher);
        }
        Ok(())
    }

    /// Stops audio, input, and watcher threads.
    pub fn stop_all(&self) {
        if let Ok(mut audio) = self.audio.lock() {
            drop(audio.take());
        }
        if let Ok(mut hotkeys) = self.hotkeys.lock() {
            if let Some(listener) = hotkeys.take() {
                listener.stop();
            }
        }
        if let Ok(mut watcher) = self.watcher.lock() {
            if let Some(watcher) = watcher.take() {
                watcher.stop();
            }
        }
    }

    /// Sets the mic switch, for the engine that runs and for every one after it.
    pub fn set_mic_open(&self, open: bool) {
        self.mic_open.store(open, Ordering::Release);
    }

    /// Starts or restarts the audio service from settings.
    pub fn start_audio(&self, settings: &Settings, paths: &AppPaths) -> EngineStatus {
        match self.backend.devices() {
            Ok(devices) => self.start_planned(settings, paths, &devices),
            Err(error) => {
                self.stop_audio();
                stopped(error.to_string())
            }
        }
    }

    /// Restarts audio after a device change when the devices it would use are different,
    /// or when it is not running. Returns the new status, or `None` when nothing changed.
    pub fn refresh_audio(
        &self,
        settings: &Settings,
        paths: &AppPaths,
        devices: &[DeviceInfo],
    ) -> Option<EngineStatus> {
        let key = plan_audio(settings, devices, &self.mic_open)
            .ok()
            .map(|plan| plan.key);
        let unchanged = key.is_some()
            && self.is_running()
            && self.running_key.lock().is_ok_and(|running| *running == key);
        if unchanged {
            return None;
        }
        Some(self.start_planned(settings, paths, devices))
    }

    /// Restarts retryable audio sources if one is pending. While Ringpad waits for an app
    /// that is still closed, the running service is left alone, so the mic never drops out.
    pub fn retry_audio(&self, paths: &AppPaths) -> Option<EngineStatus> {
        let settings = self.retry.lock().ok().and_then(|retry| retry.clone())?;
        if let SourceSetting::App { exe, .. } = &settings.source {
            if self.is_waiting() && !self.backend.app_running(exe) {
                return None;
            }
        }
        Some(self.start_audio(&settings, paths))
    }

    /// Restarts audio once the app being recorded has closed. A recording bound to a closed
    /// process stays silent even after the app opens again; the restart waits for it instead
    /// (the mic keeps working) and records the new process once it runs.
    pub fn rebind_closed_app(&self, settings: &Settings, paths: &AppPaths) -> Option<EngineStatus> {
        let SourceSetting::App { exe, .. } = &settings.source else {
            return None;
        };
        if self.is_waiting() {
            return None;
        }
        let pid = self.audio.lock().ok()?.as_ref()?.source_pid()?;
        if !self.backend.app_process_closed(exe, pid) {
            return None;
        }
        log::info!("{exe} closed, so audio restarts to find it again");
        Some(self.start_audio(settings, paths))
    }

    /// Returns the running service's status, or `None` when no service was started.
    pub fn audio_status(&self) -> Option<EngineStatus> {
        let audio = self.audio.lock().ok()?;
        let status = audio.as_ref()?.status();
        let waiting_for = self.waiting_for.lock().ok().and_then(|app| app.clone());
        Some(match (status, waiting_for) {
            (ringpad_windows::ServiceStatus::Running, Some(source_label)) => {
                EngineStatus::Waiting { source_label }
            }
            (ringpad_windows::ServiceStatus::Running, None) => EngineStatus::Running {
                source_label: self
                    .label
                    .lock()
                    .map(|label| label.clone())
                    .unwrap_or_default(),
            },
            (ringpad_windows::ServiceStatus::Stopped { reason }, _) => stopped(reason),
        })
    }

    fn start_planned(
        &self,
        settings: &Settings,
        paths: &AppPaths,
        devices: &[DeviceInfo],
    ) -> EngineStatus {
        self.stop_audio();
        let plan = match plan_audio(settings, devices, &self.mic_open) {
            Ok(plan) => plan,
            Err(status) => return status,
        };
        match self.backend.start(plan.config.clone()) {
            Ok((service, handle)) => {
                self.adopt(service, handle, &plan, None, paths);
                self.clear_retry();
                EngineStatus::Running {
                    source_label: plan.label,
                }
            }
            Err(BackendError::AppNotRunning(_exe)) => {
                // Run without recording until the app opens, so the mic and clips still play.
                self.set_retry(settings.clone());
                let idle = ServiceConfig {
                    source: SourceSpec::Nothing,
                    ..plan.config.clone()
                };
                match self.backend.start(idle) {
                    Ok((service, handle)) => {
                        let label = plan.label.clone();
                        self.adopt(service, handle, &plan, Some(label.clone()), paths);
                        EngineStatus::Waiting {
                            source_label: label,
                        }
                    }
                    Err(error) => stopped(error.to_string()),
                }
            }
            Err(error) => stopped(error.to_string()),
        }
    }

    /// Takes over a freshly started service and its engine handle.
    fn adopt(
        &self,
        service: Box<dyn RunningAudio>,
        handle: EngineHandle,
        plan: &AudioPlan,
        waiting_for: Option<String>,
        paths: &AppPaths,
    ) {
        self.replace_session(handle, paths);
        if let Ok(mut audio) = self.audio.lock() {
            *audio = Some(service);
        }
        if let Ok(mut running) = self.running_key.lock() {
            *running = Some(plan.key.clone());
        }
        if let Ok(mut label) = self.label.lock() {
            label.clone_from(&plan.label);
        }
        if let Ok(mut waiting) = self.waiting_for.lock() {
            *waiting = waiting_for;
        }
    }

    fn is_waiting(&self) -> bool {
        self.waiting_for.lock().is_ok_and(|app| app.is_some())
    }

    fn is_running(&self) -> bool {
        matches!(
            self.audio_status(),
            Some(EngineStatus::Running { .. } | EngineStatus::Waiting { .. })
        )
    }

    fn stop_audio(&self) {
        if let Ok(mut audio) = self.audio.lock() {
            drop(audio.take());
        }
        if let Ok(mut running) = self.running_key.lock() {
            *running = None;
        }
        if let Ok(mut waiting) = self.waiting_for.lock() {
            *waiting = None;
        }
    }

    /// Moves the session to a new engine. Everything the person can change while audio runs comes
    /// from the session as it is now, not from the settings this start was planned with: those may
    /// be from before a long wait for an app, and opening devices takes a while too.
    pub(crate) fn replace_session(&self, handle: EngineHandle, paths: &AppPaths) {
        let Ok(mut session) = self.session.lock() else {
            return;
        };
        let before = std::mem::replace(&mut *session, Session::new(handle));
        session.pads = before.pads;
        session.seconds = before.seconds;
        session.even_loudness = before.even_loudness;
        session.handle.keep_levels_of(&before.handle);
        session.asked = before.asked;
        session.asked.cancel_all();
        // Keep the current clip across a restart, so Send still works after a device change.
        let clip = before.handle.current_send_clip();
        if !clip.is_empty() {
            let _ = session.handle.load_send_clip(clip);
        }
        session.clips_dir = Some(paths.clips_dir.clone());
        session.slots_dir = Some(paths.slots_dir.clone());
    }

    fn set_retry(&self, settings: Settings) {
        if let Ok(mut retry) = self.retry.lock() {
            *retry = Some(settings);
        }
    }

    fn clear_retry(&self) {
        if let Ok(mut retry) = self.retry.lock() {
            *retry = None;
        }
    }
}

fn source_spec(source: &SourceSetting) -> SourceSpec {
    match source {
        SourceSetting::Default => SourceSpec::DefaultOutputLoopback,
        SourceSetting::Device { id } => SourceSpec::DeviceLoopback(id.clone()),
        SourceSetting::App { exe, .. } => SourceSpec::App(exe.clone()),
    }
}

/// The service config resolved from settings and the current devices.
struct AudioPlan {
    config: ServiceConfig,
    label: String,
    /// Changes whenever a device the service would use changes.
    key: String,
}

fn plan_audio(
    settings: &Settings,
    devices: &[DeviceInfo],
    mic_open: &Arc<AtomicBool>,
) -> Result<AudioPlan, EngineStatus> {
    let virtual_output = pick_virtual_output(devices, settings.virtual_output.as_deref())
        .map_err(|_error| needs_setup("No virtual cable found"))?;
    let mic = if settings.mic_enabled {
        pick_mic(devices, settings.mic.as_deref()).map_err(|error| stopped(error.to_string()))?
    } else {
        None
    };
    let headphones = match pick_headphones(devices, settings.headphones.as_deref()) {
        Ok(device) => Some(device),
        Err(error) => {
            log::warn!("headphone monitor disabled: {error}");
            None
        }
    };
    // Recording "what I hear" follows the Windows default output, so a new default is a change.
    let recorded_default = matches!(settings.source, SourceSetting::Default)
        .then(|| default_output(devices).map(|device| device.id.clone()))
        .flatten();
    let config = ServiceConfig {
        source: source_spec(&settings.source),
        virtual_output_id: virtual_output.id,
        mic_id: mic.map(|device| device.id),
        headphones_id: headphones.map(|device| device.id),
        send_volume: settings.send_volume,
        monitor_volume: settings.monitor_volume,
        ducking: settings.ducking,
        history_seconds: settings.history_seconds,
        forward_source: settings.relay_source
            && matches!(settings.source, SourceSetting::Device { .. }),
        mic_open: Arc::clone(mic_open),
    };
    let key = format!(
        "{:?}|{}|{:?}|{:?}|{:?}|{}|{}",
        config.source,
        config.virtual_output_id,
        config.mic_id,
        config.headphones_id,
        recorded_default,
        config.forward_source,
        config.history_seconds,
    );
    Ok(AudioPlan {
        label: source_label(&settings.source, devices),
        config,
        key,
    })
}

fn default_output(devices: &[DeviceInfo]) -> Option<&DeviceInfo> {
    devices
        .iter()
        .find(|device| device.direction == DeviceDirection::Output && device.is_default)
}

/// Returns what Ringpad records, in words for the status line.
fn source_label(source: &SourceSetting, devices: &[DeviceInfo]) -> String {
    match source {
        SourceSetting::Default => "what you hear".to_string(),
        SourceSetting::Device { id } => devices.iter().find(|device| &device.id == id).map_or_else(
            || "a disconnected device".to_string(),
            |device| device.name.clone(),
        ),
        SourceSetting::App { name, exe } => {
            if let Some(known) = ringpad_windows::sessions::known_app_name(exe) {
                known.to_string()
            } else if name.trim().is_empty() {
                exe.clone()
            } else {
                name.clone()
            }
        }
    }
}

fn stopped(reason: impl Into<String>) -> EngineStatus {
    EngineStatus::Stopped {
        reason: reason.into(),
    }
}

fn needs_setup(reason: impl Into<String>) -> EngineStatus {
    EngineStatus::NeedsSetup {
        reason: reason.into(),
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use crate::audio_backend::fake::FakeAudio;

    /// App state in a folder of its own: no audio, no device and no key is touched.
    pub(crate) fn state_in(dir: &std::path::Path) -> AppState {
        state_with(dir, Settings::default())
    }

    pub(crate) fn state_with(dir: &std::path::Path, settings: Settings) -> AppState {
        state_on(dir, settings, &FakeAudio::new())
    }

    /// The same, with its audio in the test's hands.
    pub(crate) fn state_on(
        dir: &std::path::Path,
        settings: Settings,
        audio: &FakeAudio,
    ) -> AppState {
        let paths = AppPaths {
            data_dir: dir.to_path_buf(),
            clips_dir: dir.join("clips"),
            slots_dir: dir.join("slots"),
            settings_json: dir.join("settings.json"),
            pads_json: dir.join("pads.json"),
        };
        AppState::with_backend(
            paths,
            settings,
            PadsStore::default(),
            Box::new(audio.clone()),
        )
    }

    /// An engine as the audio service makes one, at levels of its own.
    pub(crate) fn new_engine() -> (Engine, EngineHandle) {
        Engine::new(EngineConfig::new(48_000, 48_000, Some(48_000), 48_000))
    }
}

#[cfg(test)]
#[path = "runtime_restart_tests.rs"]
mod restart_tests;

#[cfg(test)]
mod tests {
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
    fn a_clip_saved_over_a_pad_takes_the_name_and_leaves_the_rest() {
        use ringpad_core::pads::PlayMode;

        let dir = tempfile::tempdir().expect("tempdir");
        let state = state_in(dir.path());
        let mut session = state.runtime.session.lock().expect("session");
        let clip = |level| ringpad_core::clip::clip_from_vec(vec![level; 8]);
        let pads = &mut session.pads;
        pads.store(2, clip(0.1), "Airhorn").expect("store");
        pads.set_volume(2, 0.3).expect("volume");
        pads.set_hotkey(2, Some("f5".to_string())).expect("hotkey");
        pads.set_mode(2, PlayMode::Loop).expect("mode");
        pads.set_mute_mic(2, true).expect("mute");
        crate::command_support::save_pad_metadata(&state, &session.pads).expect("save");

        session.handle.load_send_clip(clip(0.7)).expect("load");
        ringpad_core::actions::save_current_to_pad(&mut session, 2).expect("save");
        // What both the command and the hotkey do next.
        crate::command_support::finish_saved_pad(&state, &mut session, 2).expect("finish");

        // "Airhorn" was the old sound. A clip is called what it would be on an empty pad.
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
}
