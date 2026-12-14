//! What the audio runtime needs from Windows, behind a trait so that stopping, starting and
//! restarting can be tested without a device.

use ringpad_core::engine::EngineHandle;
use ringpad_windows::{AudioService, BackendError, DeviceInfo, ServiceConfig, ServiceStatus};

/// Devices, apps and the audio thread.
pub trait AudioBackend: Send + Sync {
    /// Lists the audio devices as they are now.
    fn devices(&self) -> Result<Vec<DeviceInfo>, BackendError>;

    /// Starts the audio. The engine already runs when this returns.
    fn start(
        &self,
        config: ServiceConfig,
    ) -> Result<(Box<dyn RunningAudio>, EngineHandle), BackendError>;

    /// Returns whether an app is open.
    fn app_running(&self, exe: &str) -> bool;

    /// Returns whether the process an app was recorded from has closed.
    fn app_process_closed(&self, exe: &str, pid: u32) -> bool;
}

/// Audio that was started. Dropping it stops the audio and waits until it has.
pub trait RunningAudio: Send {
    /// Whether it still runs, or why it stopped.
    fn status(&self) -> ServiceStatus;

    /// The process an app source records.
    fn source_pid(&self) -> Option<u32>;
}

/// The real thing.
pub struct WindowsAudio;

impl AudioBackend for WindowsAudio {
    fn devices(&self) -> Result<Vec<DeviceInfo>, BackendError> {
        ringpad_windows::devices::list_devices()
    }

    fn start(
        &self,
        config: ServiceConfig,
    ) -> Result<(Box<dyn RunningAudio>, EngineHandle), BackendError> {
        let (service, handle) = AudioService::start(config)?;
        Ok((Box::new(service), handle))
    }

    fn app_running(&self, exe: &str) -> bool {
        ringpad_windows::sessions::app_running(exe)
    }

    fn app_process_closed(&self, exe: &str, pid: u32) -> bool {
        ringpad_windows::sessions::app_process_closed(exe, pid)
    }
}

impl RunningAudio for AudioService {
    fn status(&self) -> ServiceStatus {
        Self::status(self)
    }

    fn source_pid(&self) -> Option<u32> {
        Self::source_pid(self)
    }
}

#[cfg(test)]
pub(crate) mod fake {
    //! Audio that plays into memory.

    use super::*;
    use ringpad_core::engine::Engine;
    use ringpad_windows::{DeviceDirection, VirtualCable};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, PoisonError};

    type OnStart = Arc<dyn Fn(&ServiceConfig, &mut Engine) + Send + Sync>;
    type OnStop = Arc<dyn Fn() + Send + Sync>;

    /// One start that worked. It runs until the runtime lets go of it.
    pub(crate) struct Started {
        pub(crate) config: ServiceConfig,
        /// Gone once it was stopped, as when the audio thread ends.
        pub(crate) engine: Mutex<Option<Engine>>,
        pub(crate) status: Mutex<ServiceStatus>,
    }

    #[derive(Default)]
    struct Inner {
        devices: Mutex<Vec<DeviceInfo>>,
        apps_open: AtomicBool,
        on_start: Mutex<Option<OnStart>>,
        on_stop: Mutex<Option<OnStop>>,
        started: Mutex<Vec<Arc<Started>>>,
    }

    /// A PC with headphones, a second output, a virtual cable and a mic. No app is open.
    #[derive(Clone, Default)]
    pub(crate) struct FakeAudio(Arc<Inner>);

    impl FakeAudio {
        pub(crate) fn new() -> Self {
            let fake = Self::default();
            fake.set_devices(vec![
                device("phones", DeviceDirection::Output, true),
                device("speakers", DeviceDirection::Output, false),
                device("cable", DeviceDirection::Output, false),
                device("mic", DeviceDirection::Input, true),
            ]);
            fake
        }

        pub(crate) fn set_devices(&self, devices: Vec<DeviceInfo>) {
            *self.0.devices.lock().expect("devices") = devices;
        }

        pub(crate) fn set_apps_open(&self, open: bool) {
            self.0.apps_open.store(open, Ordering::Release);
        }

        /// Runs while the audio starts, with the engine as the audio thread has it by then.
        pub(crate) fn on_start(
            &self,
            hook: impl Fn(&ServiceConfig, &mut Engine) + Send + Sync + 'static,
        ) {
            *self.0.on_start.lock().expect("hook") = Some(Arc::new(hook));
        }

        /// Runs while audio stops, where the real one waits for its thread to end.
        pub(crate) fn on_stop(&self, hook: impl Fn() + Send + Sync + 'static) {
            *self.0.on_stop.lock().expect("hook") = Some(Arc::new(hook));
        }

        /// Every start that worked, oldest first.
        pub(crate) fn started(&self) -> Vec<Arc<Started>> {
            self.0.started.lock().expect("started").clone()
        }
    }

    pub(crate) fn device(id: &str, direction: DeviceDirection, is_default: bool) -> DeviceInfo {
        DeviceInfo {
            id: id.to_string(),
            name: format!("{id} name"),
            direction,
            is_default,
            virtual_cable: (id == "cable").then_some(VirtualCable::VbCable),
        }
    }

    impl AudioBackend for FakeAudio {
        fn devices(&self) -> Result<Vec<DeviceInfo>, BackendError> {
            Ok(self.0.devices.lock().expect("devices").clone())
        }

        fn start(
            &self,
            config: ServiceConfig,
        ) -> Result<(Box<dyn RunningAudio>, EngineHandle), BackendError> {
            if let ringpad_windows::SourceSpec::App(exe) = &config.source {
                if !self.app_running(exe) {
                    return Err(BackendError::AppNotRunning(exe.clone()));
                }
            }
            let (mut engine, handle) = Engine::new(config.engine_config(Some("phones")));
            let hook = self.0.on_start.lock().expect("hook").clone();
            if let Some(hook) = hook {
                hook(&config, &mut engine);
            }
            let started = Arc::new(Started {
                config,
                engine: Mutex::new(Some(engine)),
                status: Mutex::new(ServiceStatus::Running),
            });
            let mut all = self.0.started.lock().expect("started");
            all.push(Arc::clone(&started));
            let on_stop = self.0.on_stop.lock().expect("hook").clone();
            Ok((Box::new(Running { started, on_stop }), handle))
        }

        fn app_running(&self, _exe: &str) -> bool {
            self.0.apps_open.load(Ordering::Acquire)
        }

        fn app_process_closed(&self, exe: &str, _pid: u32) -> bool {
            !self.app_running(exe)
        }
    }

    struct Running {
        started: Arc<Started>,
        on_stop: Option<OnStop>,
    }

    impl RunningAudio for Running {
        fn status(&self) -> ServiceStatus {
            self.started.status.lock().expect("status").clone()
        }

        fn source_pid(&self) -> Option<u32> {
            let source = &self.started.config.source;
            matches!(source, ringpad_windows::SourceSpec::App(_)).then_some(42)
        }
    }

    impl Drop for Running {
        fn drop(&mut self) {
            // A test that failed while it held the engine must still end as one failure.
            let engine = self.started.engine.lock();
            engine.unwrap_or_else(PoisonError::into_inner).take();
            if let Some(on_stop) = &self.on_stop {
                on_stop();
            }
        }
    }
}
