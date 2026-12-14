//! Pads that play on top of each other.
//!
//! The send player ([`crate::player::ClipPlayer`]) holds one sound and each new one replaces the
//! last. Voices are the other lane: every voice plays one pad to its end (or round and round), and
//! all of them are added to the send player's output.

use crate::clip::Clip;

/// Most sounds that can play on top of each other. A new one past this replaces the oldest.
pub const MAX_VOICES: usize = 16;

struct Voice {
    clip: Clip,
    pos: usize,
    gain: f32,
    looped: bool,
    /// One-based pad slot the voice belongs to.
    slot: usize,
    /// Order of starting, to find the oldest.
    order: u64,
}

/// A fixed set of voices owned by the audio thread. Nothing here allocates or frees: clips that
/// are done go to `retire`, which hands them back to the control thread.
pub(crate) struct VoiceBank {
    voices: [Option<Voice>; MAX_VOICES],
    started: u64,
}

impl VoiceBank {
    pub(crate) fn new() -> Self {
        Self {
            voices: std::array::from_fn(|_| None),
            started: 0,
        }
    }

    /// Starts `clip` on a free voice, or on the oldest one when all are busy.
    pub(crate) fn start(
        &mut self,
        clip: Clip,
        gain: f32,
        slot: usize,
        looped: bool,
        mut retire: impl FnMut(Clip),
    ) {
        if clip.is_empty() {
            retire(clip);
            return;
        }
        self.started += 1;
        let index = self
            .voices
            .iter()
            .position(Option::is_none)
            .or_else(|| {
                self.voices
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, voice)| voice.as_ref().map_or(0, |voice| voice.order))
                    .map(|(index, _)| index)
            })
            .unwrap_or(0);
        let voice = Voice {
            clip,
            pos: 0,
            gain,
            looped,
            slot,
            order: self.started,
        };
        if let Some(old) = self.voices[index].replace(voice) {
            retire(old.clip);
        }
    }

    /// Stops every voice of one pad.
    pub(crate) fn stop_slot(&mut self, slot: usize, mut retire: impl FnMut(Clip)) {
        for entry in &mut self.voices {
            if entry.as_ref().is_some_and(|voice| voice.slot == slot) {
                if let Some(voice) = entry.take() {
                    retire(voice.clip);
                }
            }
        }
    }

    /// Stops every voice.
    pub(crate) fn stop_all(&mut self, mut retire: impl FnMut(Clip)) {
        for entry in &mut self.voices {
            if let Some(voice) = entry.take() {
                retire(voice.clip);
            }
        }
    }

    /// Adds every voice to `out` and moves each one on. Returns true if any voice played.
    pub(crate) fn mix_into(&mut self, out: &mut [f32], mut retire: impl FnMut(Clip)) -> bool {
        let mut played = false;
        for entry in &mut self.voices {
            let Some(voice) = entry.as_mut() else {
                continue;
            };
            played = true;
            let mut written = 0;
            while written < out.len() {
                let left = voice.clip.len() - voice.pos;
                if left == 0 {
                    if !voice.looped {
                        break;
                    }
                    voice.pos = 0;
                    continue;
                }
                let count = left.min(out.len() - written);
                let source = &voice.clip[voice.pos..voice.pos + count];
                for (mixed, sample) in out[written..written + count].iter_mut().zip(source) {
                    *mixed += sample * voice.gain;
                }
                voice.pos += count;
                written += count;
            }
            if !voice.looped && voice.pos >= voice.clip.len() {
                if let Some(voice) = entry.take() {
                    retire(voice.clip);
                }
            }
        }
        played
    }

    /// One bit for each pad with a voice playing: bit 0 is pad 1.
    pub(crate) fn playing_mask(&self) -> u32 {
        self.voices
            .iter()
            .flatten()
            .filter(|voice| (1..=32).contains(&voice.slot))
            .fold(0, |mask, voice| mask | 1 << (voice.slot - 1))
    }
}
