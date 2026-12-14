//! Plays that start a moment after they were asked for.
//!
//! Before a sound, Ringpad can hold the game's talk key for a moment (see [`crate::talk`]). A stop
//! in that moment must count: the sound it is about has not started, so there is nothing yet for
//! the engine to stop, and a loop that started afterwards would play on and keep the mic muted.
//! So each play gets a number, and a stop notes up to which number it cancels.

use crate::pads::PadBank;

/// What a press starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sound {
    /// The loaded clip.
    Clip,
    /// A one-based pad.
    Pad(usize),
}

impl Sound {
    /// Its place in [`AskedPlays::cancelled`]: the clip first, then the pads.
    fn index(self) -> usize {
        match self {
            Self::Clip => 0,
            Self::Pad(slot) => slot,
        }
    }
}

/// One play that was asked for, see [`crate::actions::ask`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AskedPlay {
    pub(crate) sound: Sound,
    number: u64,
}

/// Numbers the plays asked for, and remembers which were cancelled since.
#[derive(Debug, Clone, Default)]
pub struct AskedPlays {
    count: u64,
    /// For the clip and each pad, the last play that was cancelled.
    cancelled: [u64; PadBank::SLOT_COUNT + 1],
}

impl AskedPlays {
    pub(crate) fn ask(&mut self, sound: Sound) -> AskedPlay {
        self.count += 1;
        AskedPlay {
            sound,
            number: self.count,
        }
    }

    /// Cancels every play asked for so far. One asked for later stands.
    pub fn cancel_all(&mut self) {
        self.cancelled = [self.count; PadBank::SLOT_COUNT + 1];
    }

    /// Cancels the plays of one pad (one-based) asked for so far.
    pub(crate) fn cancel_pad(&mut self, slot: usize) {
        if let Some(cancelled) = self.cancelled.get_mut(Sound::Pad(slot).index()) {
            *cancelled = self.count;
        }
    }

    pub(crate) fn stands(&self, asked: AskedPlay) -> bool {
        self.cancelled
            .get(asked.sound.index())
            .is_some_and(|cancelled| asked.number > *cancelled)
    }
}
