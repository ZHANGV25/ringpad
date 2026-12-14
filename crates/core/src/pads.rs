//! Eight-slot pad bank.

use thiserror::Error;

use crate::clip::Clip;

/// Errors returned by pad operations.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum PadError {
    /// The slot is outside the valid range.
    #[error("slot {slot} is out of range 1..={max}")]
    OutOfRange {
        /// Requested slot.
        slot: usize,
        /// Maximum valid slot.
        max: usize,
    },
}

/// What a press does to a pad's sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlayMode {
    /// Plays alone: it cuts whatever is playing, and pressing again starts it over.
    #[default]
    Restart,
    /// Plays on top of other sounds; pressing again adds another copy.
    Overlap,
    /// Plays on top of other sounds; pressing again stops it.
    Stop,
    /// Plays on top of other sounds, round and round, until pressed again.
    Loop,
}

/// One filled pad slot.
#[derive(Clone)]
pub struct PadSlot {
    /// One-based slot number.
    pub number: usize,
    /// Clip name shown in the UI.
    pub name: String,
    /// Slot playback volume from 0 to 1.
    pub volume: f32,
    /// Optional hotkey label.
    pub hotkey: Option<String>,
    /// What a press does.
    pub mode: PlayMode,
    /// Whether the person's mic goes quiet while this pad sounds.
    pub mute_mic: bool,
    /// Immutable clip buffer.
    pub clip: Clip,
}

/// A pad on its way to the engine: what to play and how, without the name and the key, which the
/// audio thread has no use for and could not free.
pub struct PadSound {
    /// One-based slot number.
    pub slot: usize,
    /// What to play.
    pub clip: Clip,
    /// Playback volume from 0 to 1.
    pub volume: f32,
    /// Whether the mic goes quiet while it sounds.
    pub mute_mic: bool,
}

impl From<&PadSlot> for PadSound {
    fn from(pad: &PadSlot) -> Self {
        Self {
            slot: pad.number,
            clip: pad.clip.clone(),
            volume: pad.volume,
            mute_mic: pad.mute_mic,
        }
    }
}

/// Pad bank containing eight one-based slots.
pub struct PadBank {
    slots: Vec<Option<PadSlot>>,
}

impl Default for PadBank {
    fn default() -> Self {
        Self::new()
    }
}

impl PadBank {
    /// Number of slots in a bank.
    pub const SLOT_COUNT: usize = 8;

    /// Creates an empty eight-slot pad bank.
    #[must_use]
    pub fn new() -> Self {
        Self {
            slots: vec![None; Self::SLOT_COUNT],
        }
    }

    /// Stores a clip in `slot`.
    pub fn store(
        &mut self,
        slot: usize,
        clip: Clip,
        name: impl Into<String>,
    ) -> Result<(), PadError> {
        self.check(slot)?;
        self.slots[slot - 1] = Some(PadSlot {
            number: slot,
            name: name.into(),
            volume: 1.0,
            hotkey: None,
            mode: PlayMode::default(),
            mute_mic: false,
            clip,
        });
        Ok(())
    }

    /// Returns a filled slot.
    pub fn get(&self, slot: usize) -> Result<Option<&PadSlot>, PadError> {
        self.check(slot)?;
        Ok(self.slots[slot - 1].as_ref())
    }

    /// Clears a slot.
    pub fn clear(&mut self, slot: usize) -> Result<(), PadError> {
        self.check(slot)?;
        self.slots[slot - 1] = None;
        Ok(())
    }

    /// Renames a filled slot; empty slots are ignored after bounds checking.
    pub fn rename(&mut self, slot: usize, name: impl Into<String>) -> Result<(), PadError> {
        self.check(slot)?;
        if let Some(pad) = self.slots[slot - 1].as_mut() {
            pad.name = name.into();
        }
        Ok(())
    }

    /// Sets a filled slot volume, clamped to 0..=1.
    pub fn set_volume(&mut self, slot: usize, volume: f32) -> Result<(), PadError> {
        self.check(slot)?;
        if let Some(pad) = self.slots[slot - 1].as_mut() {
            pad.volume = volume.clamp(0.0, 1.0);
        }
        Ok(())
    }

    /// Sets a filled slot hotkey; empty slots are ignored after bounds checking.
    pub fn set_hotkey(&mut self, slot: usize, hotkey: Option<String>) -> Result<(), PadError> {
        self.check(slot)?;
        if let Some(pad) = self.slots[slot - 1].as_mut() {
            pad.hotkey = hotkey;
        }
        Ok(())
    }

    /// Sets what a press does to a filled slot; empty slots are ignored after bounds checking.
    pub fn set_mode(&mut self, slot: usize, mode: PlayMode) -> Result<(), PadError> {
        self.check(slot)?;
        if let Some(pad) = self.slots[slot - 1].as_mut() {
            pad.mode = mode;
        }
        Ok(())
    }

    /// Sets whether the mic goes quiet while a filled slot sounds; empty slots are ignored after
    /// bounds checking.
    pub fn set_mute_mic(&mut self, slot: usize, mute_mic: bool) -> Result<(), PadError> {
        self.check(slot)?;
        if let Some(pad) = self.slots[slot - 1].as_mut() {
            pad.mute_mic = mute_mic;
        }
        Ok(())
    }

    /// Lists the filled slots.
    #[must_use]
    pub fn filled(&self) -> Vec<PadSlot> {
        self.slots.iter().filter_map(Clone::clone).collect()
    }

    fn check(&self, slot: usize) -> Result<(), PadError> {
        if (1..=self.slots.len()).contains(&slot) {
            Ok(())
        } else {
            Err(PadError::OutOfRange {
                slot,
                max: self.slots.len(),
            })
        }
    }
}
