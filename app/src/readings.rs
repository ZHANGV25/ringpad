//! Settings, pads, playback, the talk state, the clip and the devices on their way to the window.
//!
//! They get there in events, and in the snapshot a page asks for when it opens. The two can arrive
//! the wrong way round: a snapshot read before a change can come after the change's event. So each
//! reading takes a number while the lock it was read under is still held, a later reading always
//! has the higher number, and the window keeps what has the higher one, as it does for the status.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use ringpad_windows::DeviceInfo as WindowsDevice;

use crate::dto::{
    ClipInfo, DeviceInfo, PadInfo, Playback, ShownClip, ShownDevices, ShownPads, ShownPlayback,
    ShownSettings, ShownTalk, TalkState,
};
use crate::settings::Settings;

/// Numbers what the window is told.
#[derive(Debug, Default)]
pub struct Readings {
    count: AtomicU64,
    /// The playback the window was told of last, in an event or in a snapshot.
    told_playback: Mutex<Option<Playback>>,
    /// Held while Windows' devices are read and numbered: the list is not ours to lock.
    devices_turn: Mutex<()>,
}

impl Readings {
    /// Settings read while the settings lock is held, as it still is.
    pub fn settings(&self, settings: Settings) -> ShownSettings {
        ShownSettings {
            number: self.next(),
            settings,
        }
    }

    /// Pads read while the session is locked, as it still is.
    pub fn pads(&self, pads: Vec<Option<PadInfo>>) -> ShownPads {
        ShownPads {
            number: self.next(),
            pads,
        }
    }

    /// Playback read while the session is locked, as it still is, for the window to be told.
    pub fn playback(&self, playback: Playback) -> ShownPlayback {
        let mut told = self
            .told_playback
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *told = Some(playback);
        ShownPlayback {
            number: self.next(),
            playback,
        }
    }

    /// The same, when it is not what the window was told last. For the pump, which looks many
    /// times a second: what it read is told again when someone told the window something else in
    /// between, so the window never keeps an older playback than the one that is.
    pub fn changed_playback(&self, playback: Playback) -> Option<ShownPlayback> {
        let told = *self
            .told_playback
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        (told != Some(playback)).then(|| self.playback(playback))
    }

    /// The talk state read while the talk controller is locked, as it still is. The controller
    /// itself keeps what the window was told last (see [`crate::talk::TalkController::told`]).
    pub fn talk(&self, talk: TalkState) -> ShownTalk {
        ShownTalk {
            number: self.next(),
            talk,
        }
    }

    /// The last clip, read or kept while its lock is held, as it still is.
    pub fn clip(&self, clip: Option<ClipInfo>) -> ShownClip {
        ShownClip {
            number: self.next(),
            clip,
        }
    }

    /// Windows' devices, read with `read` and numbered in turn with every other reader of them, so
    /// what is read later has the higher number. Also gives back the list as read.
    pub fn devices<E>(
        &self,
        read: impl FnOnce() -> Result<Vec<WindowsDevice>, E>,
    ) -> Result<(ShownDevices, Vec<WindowsDevice>), E> {
        let _turn = self
            .devices_turn
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let read = read()?;
        let shown = ShownDevices {
            number: self.next(),
            devices: read.iter().cloned().map(DeviceInfo::from).collect(),
        };
        Ok((shown, read))
    }

    fn next(&self) -> u64 {
        self.count.fetch_add(1, Ordering::Relaxed) + 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pads_store::PAD_COUNT;
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    fn playback(sending: bool) -> Playback {
        Playback {
            sending,
            previewing: false,
            save_armed: false,
            pad: None,
            pads_playing: [false; PAD_COUNT],
        }
    }

    fn talk() -> TalkState {
        TalkState {
            mic_open: true,
            holding: Vec::new(),
            blocked: None,
        }
    }

    #[test]
    fn a_later_reading_has_the_higher_number() {
        let readings = Readings::default();
        let numbers = [
            readings.settings(Settings::default()).number,
            readings.pads(vec![None; PAD_COUNT]).number,
            readings.playback(playback(false)).number,
            readings.talk(talk()).number,
            readings.clip(None).number,
            readings.devices(no_devices).expect("devices").0.number,
            readings.settings(Settings::default()).number,
        ];
        assert!(
            numbers.windows(2).all(|pair| pair[0] < pair[1]),
            "{numbers:?}"
        );
    }

    fn no_devices() -> Result<Vec<WindowsDevice>, String> {
        Ok(Vec::new())
    }

    fn speakers() -> WindowsDevice {
        WindowsDevice {
            id: "speakers".to_string(),
            name: "Speakers".to_string(),
            direction: ringpad_windows::DeviceDirection::Output,
            is_default: true,
            virtual_cable: None,
        }
    }

    /// Windows' list is no lock of ours, so readers take turns: one that reads while another has
    /// read but not yet taken its number waits, and what is read later has the higher number.
    #[test]
    fn readers_of_the_devices_take_turns() {
        let readings = &Readings::default();
        let second_read = &AtomicBool::new(false);
        let (reading, first_reads) = mpsc::channel();
        let (go_on, first_waits) = mpsc::channel::<()>();
        let (first, second) = thread::scope(|scope| {
            let first = scope.spawn(move || {
                readings.devices(|| {
                    reading.send(()).expect("reading");
                    first_waits.recv().expect("go on");
                    Ok::<_, String>(Vec::new())
                })
            });
            first_reads.recv().expect("first reads");
            let second = scope.spawn(move || {
                readings.devices(|| {
                    second_read.store(true, Ordering::SeqCst);
                    Ok::<_, String>(vec![speakers()])
                })
            });
            thread::sleep(Duration::from_millis(50));
            let too_soon = second_read.load(Ordering::SeqCst);
            go_on.send(()).expect("go on");
            let first = first.join().expect("first").expect("devices");
            let second = second.join().expect("second").expect("devices");
            assert!(!too_soon, "read while the first one had no number yet");
            (first.0, second.0)
        });
        assert!(second.number > first.number);
        assert_eq!(second.devices.len(), 1);
    }

    #[test]
    fn a_failed_reading_of_the_devices_says_why() {
        let readings = Readings::default();
        let failed = readings.devices(|| Err::<Vec<WindowsDevice>, _>("no COM".to_string()));
        assert_eq!(failed.err().as_deref(), Some("no COM"));
        let read = readings.devices(|| Ok::<_, String>(vec![speakers()]));
        let (shown, raw) = read.expect("devices");
        assert_eq!(raw, vec![speakers()]);
        assert_eq!(shown.devices[0].name, "Speakers");
    }

    #[test]
    fn the_pump_tells_only_a_change() {
        let readings = Readings::default();
        let first = readings.changed_playback(playback(false)).expect("new");
        assert_eq!(readings.changed_playback(playback(false)), None);
        let sending = readings.changed_playback(playback(true)).expect("changed");
        assert!(sending.number > first.number);
        assert_eq!(readings.changed_playback(playback(true)), None);
    }

    /// The pump read playback, a command told the window of a newer one first, and the pump's
    /// older one then got there too late to count. Back where the pump was, the window still
    /// shows the command's.
    #[test]
    fn the_pump_tells_again_what_someone_else_told_otherwise_in_between() {
        let readings = Readings::default();
        let pump = readings.changed_playback(playback(false)).expect("new");
        let command = readings.playback(playback(true));
        assert!(
            command.number > pump.number,
            "the window keeps the command's"
        );
        let again = readings
            .changed_playback(playback(false))
            .expect("told again");
        assert!(again.number > command.number);
    }
}
