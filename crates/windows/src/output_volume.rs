//! Undoes the Windows volume on a recorded output.
//!
//! Many outputs (HDMI and S/PDIF among them) have no volume control of their own, so Windows
//! scales the sound itself, and WASAPI loopback hears it after that. At a low volume a voice would
//! be recorded too quietly to clip. Outputs that do have a hardware volume are recorded before it.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::BackendError;

/// Most volume that is undone, in dB. Past this, the rounding noise of a 16-bit device would be
/// raised above the level Ringpad treats as silence.
pub const MAX_UNDO_DB: f32 = 40.0;

/// How often the volume is read: well inside one key press on a volume wheel.
const POLL: Duration = Duration::from_millis(20);

/// An output's volume, as Windows reports it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutputVolume {
    /// Master volume in dB; 0 is full volume.
    pub level_db: f32,
    /// Whether the device applies the volume, after the point that is recorded.
    pub in_hardware: bool,
}

impl OutputVolume {
    /// The gain that brings recorded samples back to their level before the volume.
    #[must_use]
    pub fn undo_gain(self) -> f32 {
        if self.in_hardware || self.level_db.is_nan() {
            return 1.0;
        }
        10_f32.powf((-self.level_db).clamp(0.0, MAX_UNDO_DB) / 20.0)
    }
}

/// Follows an output's volume on a thread of its own, so the audio thread never waits on Windows.
pub struct VolumeFollower {
    gain: Arc<AtomicU32>,
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl VolumeFollower {
    /// Starts following and returns once the first volume is read. `open` runs on the new thread
    /// and returns the function that reads the volume.
    pub fn start<R>(
        open: impl FnOnce() -> Result<R, BackendError> + Send + 'static,
    ) -> Result<Self, BackendError>
    where
        R: FnMut() -> Result<OutputVolume, BackendError>,
    {
        let gain = Arc::new(AtomicU32::new(1.0_f32.to_bits()));
        let thread_gain = Arc::clone(&gain);
        let (stop_tx, stop_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("ringpad-volume".to_string())
            .spawn(move || follow(open, &thread_gain, &stop_rx, &ready_tx))
            .map_err(|error| BackendError::ThreadStart(error.to_string()))?;
        ready_rx
            .recv()
            .map_err(|error| BackendError::ThreadStart(error.to_string()))??;
        Ok(Self {
            gain,
            stop: Some(stop_tx),
            thread: Some(thread),
        })
    }

    /// The gain that undoes the output's volume right now. Safe to call on the audio thread.
    #[must_use]
    pub fn gain(&self) -> f32 {
        f32::from_bits(self.gain.load(Ordering::Acquire))
    }
}

impl Drop for VolumeFollower {
    fn drop(&mut self) {
        // Dropping the sender ends the thread's wait at once.
        self.stop = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn follow<R>(
    open: impl FnOnce() -> Result<R, BackendError>,
    gain: &AtomicU32,
    stop: &Receiver<()>,
    ready: &Sender<Result<(), BackendError>>,
) where
    R: FnMut() -> Result<OutputVolume, BackendError>,
{
    let opened = open().and_then(|mut read| read().map(|first| (read, first)));
    let (mut read, first) = match opened {
        Ok(opened) => opened,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    store(gain, first);
    let _ = ready.send(Ok(()));
    if first.in_hardware {
        return;
    }
    while stop.recv_timeout(POLL) == Err(RecvTimeoutError::Timeout) {
        // A failed read keeps the last volume; a removed device restarts the whole service.
        if let Ok(volume) = read() {
            store(gain, volume);
        }
    }
}

fn store(gain: &AtomicU32, volume: OutputVolume) {
    gain.store(volume.undo_gain().to_bits(), Ordering::Release);
}

/// Follows the volume of the output with this endpoint id.
#[cfg(windows)]
pub fn follow_output(id: String) -> Result<VolumeFollower, BackendError> {
    use windows::Win32::Media::Audio::ENDPOINT_HARDWARE_SUPPORT_VOLUME;

    VolumeFollower::start(move || {
        let _ = wasapi::initialize_mta();
        let endpoint = open_endpoint_volume(&id).map_err(windows_error)?;
        let support = unsafe { endpoint.QueryHardwareSupport() }.map_err(windows_error)?;
        let in_hardware = support & ENDPOINT_HARDWARE_SUPPORT_VOLUME != 0;
        Ok(move || {
            let level_db = unsafe { endpoint.GetMasterVolumeLevel() }.map_err(windows_error)?;
            Ok(OutputVolume {
                level_db,
                in_hardware,
            })
        })
    })
}

#[cfg(windows)]
type EndpointVolume = windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;

#[cfg(windows)]
fn open_endpoint_volume(id: &str) -> windows::core::Result<EndpointVolume> {
    use windows::core::HSTRING;
    use windows::Win32::Media::Audio::{IMMDeviceEnumerator, MMDeviceEnumerator};
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};

    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        enumerator
            .GetDevice(&HSTRING::from(id))?
            .Activate(CLSCTX_ALL, None)
    }
}

#[cfg(windows)]
fn windows_error(error: windows::core::Error) -> BackendError {
    BackendError::Wasapi(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Mutex;
    use std::time::Instant;

    fn software(level_db: f32) -> OutputVolume {
        OutputVolume {
            level_db,
            in_hardware: false,
        }
    }

    fn assert_gain(volume: OutputVolume, expected: f32) {
        let gain = volume.undo_gain();
        assert!((gain - expected).abs() < 0.01, "{volume:?}: {gain}");
    }

    #[test]
    fn undoes_a_volume_windows_applies_itself() {
        assert_gain(software(0.0), 1.0);
        assert_gain(software(-12.4), 4.17);
        assert_gain(software(-20.0), 10.0);
    }

    #[test]
    fn leaves_a_hardware_volume_alone() {
        let hardware = OutputVolume {
            level_db: -20.0,
            in_hardware: true,
        };
        assert_gain(hardware, 1.0);
    }

    #[test]
    fn stops_at_the_cap_and_never_turns_a_recording_down() {
        assert_gain(software(-96.0), 100.0);
        assert_gain(software(f32::NEG_INFINITY), 100.0);
        assert_gain(software(6.0), 1.0);
        assert_gain(software(f32::NAN), 1.0);
    }

    #[test]
    fn follows_the_volume_while_it_changes() {
        let level = Arc::new(Mutex::new(-20.0_f32));
        let read_level = Arc::clone(&level);
        let follower = VolumeFollower::start(move || {
            Ok(move || Ok(software(*read_level.lock().expect("level"))))
        })
        .expect("start");
        assert!((follower.gain() - 10.0).abs() < 0.01);

        *level.lock().expect("level") = -6.0206;
        let deadline = Instant::now() + Duration::from_secs(5);
        while (follower.gain() - 2.0).abs() > 0.01 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!((follower.gain() - 2.0).abs() < 0.01);
    }

    #[test]
    fn a_failed_read_keeps_the_last_gain() {
        let reads = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&reads);
        let follower = VolumeFollower::start(move || {
            Ok(move || match counted.fetch_add(1, Ordering::AcqRel) {
                0 => Ok(software(-20.0)),
                _ => Err(BackendError::Wasapi("gone".to_string())),
            })
        })
        .expect("start");
        let deadline = Instant::now() + Duration::from_secs(5);
        while reads.load(Ordering::Acquire) < 3 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(reads.load(Ordering::Acquire) >= 3);
        assert!((follower.gain() - 10.0).abs() < 0.01);
    }

    #[test]
    fn reports_an_output_whose_volume_cannot_be_read() {
        type Read = fn() -> Result<OutputVolume, BackendError>;
        let refused = || Err::<Read, _>(BackendError::Wasapi("refused".to_string()));
        assert!(VolumeFollower::start(refused).is_err());
    }
}
