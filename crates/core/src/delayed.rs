//! Plays that start a moment after they were asked for.
//!
//! Before a sound, Ringpad can hold the game's talk key for a moment (see [`crate::talk`]), and
//! each play sleeps through it on a thread of its own. What the person does in that moment must
//! come out as if there were none:
//!
//! - A stop cancels what waits. The sound has not started, so there is nothing yet for the engine
//!   to stop, and a loop that started afterwards would play on and keep the mic muted.
//! - Threads wake in any order, but plays start in the order they were asked for: the first to wake
//!   also starts what was asked for before it.
//! - A play that cuts every other sound cancels what waits instead of starting it only to cut it.

/// What a press starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sound {
    /// The loaded clip.
    Clip,
    /// A one-based pad.
    Pad(usize),
}

/// One play that was asked for, see [`crate::actions::ask`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AskedPlay {
    pub(crate) sound: Sound,
    number: u64,
}

/// The plays asked for that have not started, oldest first.
#[derive(Debug, Clone, Default)]
pub struct AskedPlays {
    count: u64,
    waiting: Vec<AskedPlay>,
}

impl AskedPlays {
    pub(crate) fn ask(&mut self, sound: Sound) -> AskedPlay {
        self.count += 1;
        let asked = AskedPlay {
            sound,
            number: self.count,
        };
        self.waiting.push(asked);
        asked
    }

    /// Cancels every play asked for so far. One asked for later stands.
    pub fn cancel_all(&mut self) {
        self.waiting.clear();
    }

    /// Cancels the plays of one pad (one-based) asked for so far. Returns whether one waited.
    pub(crate) fn cancel_pad(&mut self, slot: usize) -> bool {
        let before = self.waiting.len();
        self.waiting
            .retain(|waiting| waiting.sound != Sound::Pad(slot));
        self.waiting.len() < before
    }

    /// Takes out `asked` and all that was asked for before it, in order. Empty when it was
    /// cancelled, or started along with a later one.
    pub(crate) fn take_up_to(&mut self, asked: AskedPlay) -> Vec<AskedPlay> {
        match self.waiting.iter().position(|waiting| *waiting == asked) {
            Some(last) => self.waiting.drain(..=last).collect(),
            None => Vec::new(),
        }
    }
}
