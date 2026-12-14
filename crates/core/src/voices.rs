//! Pads that play on top of each other.
//!
//! The send player ([`crate::player::ClipPlayer`]) holds one sound and each new one replaces the
//! last. Voices are the other lane: every voice plays one pad to its end (or round and round), and
//! all of them are added to the send player's output.

use crate::clip::Clip;
use crate::gain_ramp::GainRamp;
use crate::pads::PadSound;

/// Most sounds that can play on top of each other. A new one past this replaces the oldest.
pub const MAX_VOICES: usize = 16;
/// Samples a stopped voice takes to fade out (8 ms at 48 kHz), so a stop is not a click.
pub const STOP_FADE_SAMPLES: u32 = 384;

struct Voice {
    clip: Clip,
    pos: usize,
    gain: GainRamp,
    looped: bool,
    /// One-based pad slot the voice belongs to.
    slot: usize,
    /// Whether the mic stays quiet while this voice sounds.
    mute_mic: bool,
    /// Order of starting, to find the oldest.
    order: u64,
    /// Samples left of the fade-out once the voice was told to stop.
    fade_left: Option<u32>,
}

impl Voice {
    /// Starts the fade-out. Returns false for a voice that has not sounded yet: it can go at once.
    fn stop(&mut self) -> bool {
        if self.pos == 0 {
            return false;
        }
        if self.fade_left.is_none() {
            self.fade_left = Some(STOP_FADE_SAMPLES);
        }
        true
    }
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

    /// Starts `pad` on a free voice, or on the oldest one when all are busy.
    pub(crate) fn start(&mut self, pad: PadSound, looped: bool, mut retire: impl FnMut(Clip)) {
        if pad.clip.is_empty() {
            retire(pad.clip);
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
            clip: pad.clip,
            pos: 0,
            gain: GainRamp::new(pad.volume),
            looped,
            slot: pad.slot,
            mute_mic: pad.mute_mic,
            order: self.started,
            fade_left: None,
        };
        if let Some(old) = self.voices[index].replace(voice) {
            retire(old.clip);
        }
    }

    /// Moves every voice of one pad to a new level. A voice that has not sounded yet starts there,
    /// and one that is fading out after a stop is left to end.
    pub(crate) fn set_slot_gain(&mut self, slot: usize, gain: f32) {
        for voice in self.voices.iter_mut().flatten() {
            if voice.slot != slot || voice.fade_left.is_some() {
                continue;
            }
            if voice.pos == 0 {
                voice.gain = GainRamp::new(gain);
            } else {
                voice.gain.move_to(gain);
            }
        }
    }

    /// Changes whether one pad's voices keep the mic quiet.
    pub(crate) fn set_slot_mute_mic(&mut self, slot: usize, mute_mic: bool) {
        for voice in self.voices.iter_mut().flatten() {
            if voice.slot == slot {
                voice.mute_mic = mute_mic;
            }
        }
    }

    /// True while a voice that keeps the mic quiet sounds. One that was told to stop no longer
    /// counts, so the mic comes back as the sound fades out.
    pub(crate) fn mutes_mic(&self) -> bool {
        self.voices
            .iter()
            .flatten()
            .any(|voice| voice.mute_mic && voice.fade_left.is_none())
    }

    /// Stops every voice of one pad.
    pub(crate) fn stop_slot(&mut self, slot: usize, mut retire: impl FnMut(Clip)) {
        for entry in &mut self.voices {
            if entry
                .as_mut()
                .is_some_and(|voice| voice.slot == slot && !voice.stop())
            {
                if let Some(voice) = entry.take() {
                    retire(voice.clip);
                }
            }
        }
    }

    /// Stops every voice.
    pub(crate) fn stop_all(&mut self, mut retire: impl FnMut(Clip)) {
        for entry in &mut self.voices {
            if entry.as_mut().is_some_and(|voice| !voice.stop()) {
                if let Some(voice) = entry.take() {
                    retire(voice.clip);
                }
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
            if let Some(mut left) = voice.fade_left {
                // A stopped voice: a short straight ramp down to nothing, then it is done. A
                // volume change that was on its way stays where it got to.
                let gain = voice.gain.current();
                for mixed in out.iter_mut() {
                    if voice.pos >= voice.clip.len() {
                        if !voice.looped {
                            left = 0;
                        }
                        voice.pos = 0;
                    }
                    if left == 0 {
                        break;
                    }
                    let ramp = left as f32 / STOP_FADE_SAMPLES as f32;
                    *mixed += voice.clip[voice.pos] * gain * ramp;
                    voice.pos += 1;
                    left -= 1;
                }
                if left == 0 {
                    if let Some(voice) = entry.take() {
                        retire(voice.clip);
                    }
                } else {
                    voice.fade_left = Some(left);
                }
                continue;
            }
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
                    *mixed += sample * voice.gain.advance();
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
            .filter(|voice| voice.fade_left.is_none() && (1..=32).contains(&voice.slot))
            .fold(0, |mask, voice| mask | 1 << (voice.slot - 1))
    }
}
