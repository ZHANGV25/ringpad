//! Settings, pads, playback, the talk state and the clip on their way to the window.
//!
//! They get there in events, and in the snapshot a page asks for when it opens. The two can arrive
//! the wrong way round: a snapshot read before a change can come after the change's event. So each
//! reading takes a number while the lock it was read under is still held, a later reading always
//! has the higher number, and the window keeps what has the higher one, as it does for the status.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use crate::dto::{
    ClipInfo, PadInfo, Playback, ShownClip, ShownPads, ShownPlayback, ShownSettings, ShownTalk,
    TalkState,
};
use crate::settings::Settings;

/// Numbers what the window is told.
#[derive(Debug, Default)]
pub struct Readings {
    count: AtomicU64,
    /// The playback the window was told of last, in an event or in a snapshot.
    told_playback: Mutex<Option<Playback>>,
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

    fn next(&self) -> u64 {
        self.count.fetch_add(1, Ordering::Relaxed) + 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pads_store::PAD_COUNT;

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
            readings.settings(Settings::default()).number,
        ];
        assert!(
            numbers.windows(2).all(|pair| pair[0] < pair[1]),
            "{numbers:?}"
        );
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
