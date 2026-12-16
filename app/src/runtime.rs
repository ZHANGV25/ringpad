//! Runtime ownership for audio, input, watcher, and shared app state.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::Duration;

use ringpad_core::actions::{load_slots, Session};
use ringpad_core::engine::{Engine, EngineConfig, EngineHandle};
use ringpad_windows::devices::{pick_headphones, pick_mic, pick_virtual_output};
use ringpad_windows::{
    BackendError, DeviceDirection, DeviceInfo, DeviceWatcher, HotkeyListener, ServiceConfig,
    SourceSpec,
};

use crate::audio_backend::{AudioBackend, RunningAudio, WindowsAudio};
use crate::changes::Newest;
use crate::dto::{ClipInfo, EngineStatus, ShownStatus};
use crate::pads_store::PadsStore;
use crate::paths::AppPaths;
use crate::readings::Readings;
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
    /// The status people see. Only [`crate::shown_status`] changes it.
    pub status: Mutex<ShownStatus>,
    /// Talk controller.
    pub talk: Mutex<crate::talk::TalkController>,
    /// The newest change of each value the web view sends in a row.
    pub newest: Newest,
    /// Numbers the settings, pads and playback the window is told.
    pub readings: Readings,
}

/// Runtime pieces that must be stopped explicitly.
pub struct AppRuntime {
    /// Core session and engine handle.
    pub session: Arc<Mutex<Session>>,
    backend: Box<dyn AudioBackend>,
    audio: Mutex<Option<Box<dyn RunningAudio>>>,
    hotkeys: Mutex<Option<HotkeyListener>>,
    watcher: Mutex<Option<DeviceWatcher>>,
    /// Held from the stop of the old audio until the session is on the new one. Settings, the device
    /// watcher and the timer each restart from a thread of their own: two at once could leave the
    /// session on an engine that no longer runs.
    restarting: Mutex<()>,
    /// How many restarts have begun.
    begun: AtomicU64,
    /// The last start found the app to record closed, so the timer tries again.
    retry: AtomicBool,
    /// Why the last start left no audio running.
    failure: Mutex<Option<EngineStatus>>,
    /// Identifies the devices the running service uses; see `plan_audio`.
    running_key: Mutex<Option<String>>,
    /// What the running service records, for the status line.
    label: Mutex<String>,
    /// The app the running service waits for, while it records nothing.
    waiting_for: Mutex<Option<String>>,
    /// The person's mic switch, for every engine to start with. Only the talk controller moves it.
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
        let mic_open = Arc::new(AtomicBool::new(true));
        let talk = crate::talk::TalkController::new(
            settings.clone(),
            Box::new(ringpad_windows::KeyPresser::new()),
            paths.data_dir.clone(),
            Arc::clone(&mic_open),
        );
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
                restarting: Mutex::new(()),
                begun: AtomicU64::new(0),
                retry: AtomicBool::new(false),
                failure: Mutex::new(None),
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
            status: Mutex::new(ShownStatus {
                number: 0,
                status: EngineStatus::Starting,
            }),
            talk: Mutex::new(talk),
            newest: Newest::default(),
            readings: Readings::default(),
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
        self.drop_audio();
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

    /// Starts or restarts the audio with the settings as they are when its turn comes. `None` when
    /// another restart began after this was asked for: that one has these settings too.
    pub fn start_audio(
        &self,
        settings: &Mutex<Settings>,
        paths: &AppPaths,
    ) -> Option<EngineStatus> {
        self.restart(self.asked_now(), settings, paths, Restart::Always)
    }

    /// Restarts audio after a device change when the devices it would use are different,
    /// or when it is not running. Returns the new status, or `None` when nothing changed.
    pub fn refresh_audio(
        &self,
        settings: &Mutex<Settings>,
        paths: &AppPaths,
    ) -> Option<EngineStatus> {
        self.restart(self.asked_now(), settings, paths, Restart::IfChanged)
    }

    /// Starts again when the last start found the app to record closed. While Ringpad waits for an
    /// app that is still closed, the running service is left alone, so the mic never drops out.
    /// Like [`AppRuntime::rebind_closed_app`] it runs on a timer, so it never waits for a turn.
    pub fn retry_audio(
        &self,
        settings: &Mutex<Settings>,
        paths: &AppPaths,
    ) -> Option<EngineStatus> {
        if !self.retry.load(Ordering::Acquire) {
            return None;
        }
        let turn = self.turn_if_free()?;
        if let SourceSetting::App { exe, .. } = &current(settings).source {
            if self.is_waiting() && !self.backend.app_running(exe) {
                return None;
            }
        }
        self.restart_now(&turn, settings, paths, Restart::Always)
    }

    /// Restarts audio once the app being recorded has closed. A recording bound to a closed
    /// process stays silent even after the app opens again; the restart waits for it instead
    /// (the mic keeps working) and records the new process once it runs.
    pub fn rebind_closed_app(
        &self,
        settings: &Mutex<Settings>,
        paths: &AppPaths,
    ) -> Option<EngineStatus> {
        let turn = self.turn_if_free()?;
        let SourceSetting::App { exe, .. } = current(settings).source else {
            return None;
        };
        if self.is_waiting() {
            return None;
        }
        let pid = self.audio.lock().ok()?.as_ref()?.source_pid()?;
        if !self.backend.app_process_closed(&exe, pid) {
            return None;
        }
        log::info!("{exe} closed, so audio restarts to find it again");
        self.restart_now(&turn, settings, paths, Restart::Always)
    }

    /// Where a restart asked for now stands among the others, see [`AppRuntime::restart`]. Take it
    /// after the change it is for.
    fn asked_now(&self) -> u64 {
        self.begun.load(Ordering::Acquire)
    }

    /// Waits for its turn and restarts. One that began after this was asked for has read newer
    /// settings and devices than this is about, so then this is dropped. That holds too when the
    /// other one found nothing to restart: every setting that needs a restart is in the plan's key.
    fn restart(
        &self,
        asked: u64,
        settings: &Mutex<Settings>,
        paths: &AppPaths,
        when: Restart,
    ) -> Option<EngineStatus> {
        let turn = self
            .restarting
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.begun.load(Ordering::Acquire) > asked {
            return None;
        }
        self.restart_now(&turn, settings, paths, when)
    }

    /// A turn to restart, unless someone else has it.
    fn turn_if_free(&self) -> Option<MutexGuard<'_, ()>> {
        match self.restarting.try_lock() {
            Ok(turn) => Some(turn),
            Err(TryLockError::Poisoned(turn)) => Some(turn.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        }
    }

    fn restart_now(
        &self,
        _turn: &MutexGuard<'_, ()>,
        settings: &Mutex<Settings>,
        paths: &AppPaths,
        when: Restart,
    ) -> Option<EngineStatus> {
        // Counted before the settings and the devices are read, so a change made before this count
        // is in what this start reads.
        self.begun.fetch_add(1, Ordering::AcqRel);
        let settings = current(settings);
        let devices = match self.backend.devices() {
            Ok(devices) => devices,
            Err(error) => {
                self.stop_audio();
                return Some(self.note_failure(stopped(error.to_string())));
            }
        };
        if when == Restart::IfChanged && self.runs_as_planned(&settings, &devices) {
            return None;
        }
        Some(self.start_planned(&settings, paths, &devices))
    }

    /// True while the audio runs on the devices these settings would use.
    fn runs_as_planned(&self, settings: &Settings, devices: &[DeviceInfo]) -> bool {
        let key = plan_audio(settings, devices, &self.mic_open)
            .ok()
            .map(|plan| plan.key);
        key.is_some()
            && self.is_running()
            && self.running_key.lock().is_ok_and(|running| *running == key)
    }

    /// Returns the running service's status, or why the last start left none. `None` before the
    /// first start and during a restart.
    pub fn audio_status(&self) -> Option<EngineStatus> {
        let audio = self.audio.lock().ok()?;
        let Some(service) = audio.as_ref() else {
            return self.failure.lock().ok()?.clone();
        };
        let status = service.status();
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
            Err(status) => return self.note_failure(status),
        };
        match self.backend.start(plan.config.clone()) {
            Ok((service, handle)) => {
                self.adopt(service, handle, &plan, None, paths);
                EngineStatus::Running {
                    source_label: plan.label,
                }
            }
            Err(BackendError::AppNotRunning(_exe)) => {
                // Run without recording until the app opens, so the mic and clips still play.
                self.retry.store(true, Ordering::Release);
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
                    Err(error) => self.note_failure(stopped(error.to_string())),
                }
            }
            Err(error) => self.note_failure(stopped(error.to_string())),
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
        if let Ok(mut running) = self.running_key.lock() {
            *running = Some(plan.key.clone());
        }
        if let Ok(mut label) = self.label.lock() {
            label.clone_from(&plan.label);
        }
        if let Ok(mut waiting) = self.waiting_for.lock() {
            *waiting = waiting_for;
        }
        // Last: from here on the status is this one's, with the label and the app from above.
        if let Ok(mut audio) = self.audio.lock() {
            *audio = Some(service);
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

    fn note_failure(&self, status: EngineStatus) -> EngineStatus {
        if let Ok(mut failure) = self.failure.lock() {
            *failure = Some(status.clone());
        }
        status
    }

    /// Stops the audio thread and waits for it, with the lock let go of first: whoever asks for the
    /// status meanwhile finds no audio and does not wait too.
    fn drop_audio(&self) {
        let audio = self.audio.lock().ok().and_then(|mut audio| audio.take());
        drop(audio);
    }

    fn stop_audio(&self) {
        self.retry.store(false, Ordering::Release);
        if let Ok(mut failure) = self.failure.lock() {
            *failure = None;
        }
        self.drop_audio();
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
}

fn source_spec(source: &SourceSetting) -> SourceSpec {
    match source {
        SourceSetting::Default => SourceSpec::DefaultOutputLoopback,
        SourceSetting::Device { id } => SourceSpec::DeviceLoopback(id.clone()),
        SourceSetting::App { exe, .. } => SourceSpec::App(exe.clone()),
    }
}

/// When a restart is worth the moment of silence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Restart {
    Always,
    /// Only when the audio does not run, or would use other devices.
    IfChanged,
}

fn current(settings: &Mutex<Settings>) -> Settings {
    settings
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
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
#[path = "runtime_tests.rs"]
mod tests;
