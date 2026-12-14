//! WASAPI-backed audio service.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use ringpad_core::engine::{Engine, EngineConfig, EngineHandle};

#[cfg(windows)]
#[path = "service_win.rs"]
mod service_win;
#[cfg(windows)]
use service_win::start_platform;

const RATE: u32 = 48_000;
#[cfg(windows)]
const CHANNELS: usize = 2;
#[cfg(windows)]
const BYTES_PER_FRAME: usize = CHANNELS * std::mem::size_of::<f32>();
#[cfg(windows)]
const SCRATCH_FRAMES: usize = RATE as usize;

/// Source captured into Ringpad history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceSpec {
    /// Capture the default output device with WASAPI loopback.
    DefaultOutputLoopback,
    /// Capture a specific output device with WASAPI loopback.
    DeviceLoopback(String),
    /// Capture a process tree by executable name.
    App(String),
    /// Record nothing. Used while the chosen app is closed, so the mic and clips still play.
    Nothing,
}

/// Audio-service configuration.
#[derive(Debug, Clone)]
pub struct ServiceConfig {
    /// Source captured into the rolling history.
    pub source: SourceSpec,
    /// Output endpoint id of the virtual microphone cable.
    pub virtual_output_id: String,
    /// Optional real microphone endpoint id.
    pub mic_id: Option<String>,
    /// Optional headphone monitor endpoint id.
    pub headphones_id: Option<String>,
    /// Initial send volume.
    pub send_volume: f32,
    /// Initial monitor volume.
    pub monitor_volume: f32,
    /// Whether mic ducking is enabled.
    pub ducking: bool,
    /// Rolling history length in seconds.
    pub history_seconds: f32,
    /// Plays the recorded source in the headphones too. For voice chat sent to an output
    /// with nothing plugged in (such as S/PDIF), which the user would otherwise not hear.
    pub forward_source: bool,
    /// The person's mic switch, see [`EngineConfig::mic_open`].
    pub mic_open: Arc<AtomicBool>,
}

impl ServiceConfig {
    /// Builds the core engine config implied by this service config.
    ///
    /// `default_output_id` is the current default output's endpoint id, used to tell
    /// whether a default-output loopback records the headphones (then the echo gate
    /// keeps previews out of the history).
    #[must_use]
    pub fn engine_config(&self, default_output_id: Option<&str>) -> EngineConfig {
        let mut config = EngineConfig::new(RATE, RATE, self.mic_id.as_ref().map(|_| RATE), RATE);
        config.monitoring = self.headphones_id.is_some();
        let recorded_output = match &self.source {
            SourceSpec::DefaultOutputLoopback => default_output_id,
            SourceSpec::DeviceLoopback(id) => Some(id.as_str()),
            SourceSpec::App(_) | SourceSpec::Nothing => None,
        };
        config.recording_headphones =
            recorded_output.is_some() && recorded_output == self.headphones_id.as_deref();
        // Relaying the headphones into themselves would play everything twice.
        config.forward_source =
            self.forward_source && config.monitoring && !config.recording_headphones;
        config.send_volume = self.send_volume;
        config.monitor_volume = self.monitor_volume;
        config.ducking = self.ducking;
        config.history_seconds = self.history_seconds;
        config.mic_open = Arc::clone(&self.mic_open);
        config
    }
}

/// Current audio-service status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceStatus {
    /// The audio thread is running.
    Running,
    /// The audio thread has stopped.
    Stopped {
        /// Human-readable stop reason.
        reason: String,
    },
}

/// What the person reads when the audio thread ended without giving a reason.
const ENDED_UNEXPECTEDLY: &str = "Audio stopped unexpectedly";

/// Held by the audio thread while it plays. Says that it runs, and why it ended. It says so when it
/// is dropped, so a panic on that thread counts too.
struct OnAir {
    running: Arc<AtomicBool>,
    reason: Arc<Mutex<Option<String>>>,
    /// `None` until it ends in an orderly way. The words for that case are up to whoever asks:
    /// writing them down here would allocate on the audio thread.
    why: Option<String>,
}

impl OnAir {
    fn begin(running: Arc<AtomicBool>, reason: Arc<Mutex<Option<String>>>) -> Self {
        running.store(true, Ordering::Release);
        Self {
            running,
            reason,
            why: None,
        }
    }

    fn end(mut self, why: String) {
        self.why = Some(why);
    }
}

impl Drop for OnAir {
    fn drop(&mut self) {
        // The reason first: whoever sees the flag down reads it next.
        if let Ok(mut reason) = self.reason.lock() {
            *reason = self.why.take();
        }
        self.running.store(false, Ordering::Release);
    }
}

/// Running audio service.
pub struct AudioService {
    stop: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    reason: Arc<Mutex<Option<String>>>,
    thread: Option<JoinHandle<()>>,
    /// The process an app source records, so a closed app can be noticed.
    source_pid: Option<u32>,
}

impl AudioService {
    /// Starts the audio thread and returns the service plus engine handle.
    pub fn start(config: ServiceConfig) -> Result<(Self, EngineHandle), crate::BackendError> {
        let default_output = match config.source {
            SourceSpec::DefaultOutputLoopback => crate::devices::list_devices()?
                .into_iter()
                .find(|device| {
                    device.is_default && device.direction == crate::DeviceDirection::Output
                })
                .map(|device| device.id),
            _ => None,
        };
        let (engine, handle) = Engine::new(config.engine_config(default_output.as_deref()));
        start_platform(config, engine).map(|service| (service, handle))
    }

    /// The process an app source records (`SourceSpec::App`), or `None` for other sources.
    #[must_use]
    pub fn source_pid(&self) -> Option<u32> {
        self.source_pid
    }

    /// Returns whether the service is still running, or why it stopped.
    #[must_use]
    pub fn status(&self) -> ServiceStatus {
        // The flag alone is not enough: a thread that is gone plays nothing.
        let alive = self
            .thread
            .as_ref()
            .is_some_and(|thread| !thread.is_finished());
        if alive && self.running.load(Ordering::Acquire) {
            return ServiceStatus::Running;
        }
        let reason = self
            .reason
            .lock()
            .ok()
            .and_then(|reason| reason.clone())
            .unwrap_or_else(|| ENDED_UNEXPECTEDLY.to_string());
        ServiceStatus::Stopped { reason }
    }

    /// Stops the audio thread and joins it.
    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for AudioService {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

#[cfg(not(windows))]
fn start_platform(
    _config: ServiceConfig,
    _engine: Engine,
) -> Result<AudioService, crate::BackendError> {
    Err(crate::BackendError::ThreadStart(
        "WASAPI audio service is only available on Windows".to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;
    use std::thread;

    thread_local! {
        static MEMORY_CALLS: Cell<usize> = const { Cell::new(0) };
    }

    /// Counts what each thread allocates and frees.
    struct Counting;

    fn count() {
        let _ = MEMORY_CALLS.try_with(|calls| calls.set(calls.get() + 1));
    }

    // SAFETY: every call goes straight to the system allocator with the arguments it came with.
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            count();
            System.alloc(layout)
        }

        unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
            count();
            System.dealloc(pointer, layout);
        }
    }

    #[global_allocator]
    static ALLOCATOR: Counting = Counting;

    fn memory_calls(work: impl FnOnce()) -> usize {
        let before = MEMORY_CALLS.with(Cell::get);
        work();
        MEMORY_CALLS.with(Cell::get) - before
    }

    /// Either can wait on a lock, and the streams already run when the audio thread begins.
    #[test]
    fn the_guard_never_allocates_or_frees_on_the_audio_thread() {
        assert!(memory_calls(|| drop(vec![1_u8; 64])) >= 2, "it counts");
        let running = Arc::new(AtomicBool::new(false));
        let reason = Arc::new(Mutex::new(None));
        let (flag, why) = (Arc::clone(&running), Arc::clone(&reason));
        assert_eq!(memory_calls(|| drop(OnAir::begin(flag, why))), 0);
        assert!(!running.load(Ordering::Acquire), "it ended");
    }

    /// A service around a stand-in for the audio thread, once that thread has ended.
    fn ended(body: impl FnOnce(OnAir) + Send + 'static) -> AudioService {
        let running = Arc::new(AtomicBool::new(false));
        let reason = Arc::new(Mutex::new(None));
        let on_air = OnAir::begin(Arc::clone(&running), Arc::clone(&reason));
        let thread = thread::spawn(move || body(on_air));
        while !thread.is_finished() {
            thread::yield_now();
        }
        AudioService {
            stop: Arc::new(AtomicBool::new(false)),
            running,
            reason,
            thread: Some(thread),
            source_pid: None,
        }
    }

    fn stopped(reason: &str) -> ServiceStatus {
        ServiceStatus::Stopped {
            reason: reason.to_string(),
        }
    }

    #[test]
    fn an_audio_thread_that_ends_says_why() {
        let service = ended(|on_air| on_air.end("the mic was unplugged".to_string()));
        assert_eq!(service.status(), stopped("the mic was unplugged"));
    }

    #[test]
    fn a_panic_on_the_audio_thread_counts_as_stopped() {
        let service = ended(|_on_air| panic!("on purpose, for this test"));
        assert!(!service.running.load(Ordering::Acquire), "the flag");
        assert_eq!(service.status(), stopped(ENDED_UNEXPECTEDLY));
    }

    #[test]
    fn a_thread_that_is_gone_counts_as_stopped_whatever_the_flag_says() {
        let service = ended(std::mem::forget);
        assert!(service.running.load(Ordering::Acquire), "the flag");
        assert_eq!(service.status(), stopped(ENDED_UNEXPECTEDLY));
    }

    #[test]
    fn a_live_audio_thread_runs_until_it_is_stopped() {
        let stop = Arc::new(AtomicBool::new(false));
        let running = Arc::new(AtomicBool::new(false));
        let reason = Arc::new(Mutex::new(None));
        let on_air = OnAir::begin(Arc::clone(&running), Arc::clone(&reason));
        let thread_stop = Arc::clone(&stop);
        let thread = thread::spawn(move || {
            while !thread_stop.load(Ordering::Acquire) {
                thread::yield_now();
            }
            on_air.end("stopped".to_string());
        });
        let mut service = AudioService {
            stop,
            running,
            reason,
            thread: Some(thread),
            source_pid: None,
        };
        assert_eq!(service.status(), ServiceStatus::Running);
        service.stop_inner();
        assert_eq!(service.status(), stopped("stopped"));
    }
}
