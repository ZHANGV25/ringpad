//! Clip playback.

use std::sync::Arc;

use crate::clip::{empty_clip, Clip};
use crate::gain_ramp::GainRamp;
use crate::pads::PadSound;
use crate::voices::STOP_FADE_SAMPLES;

const TAIL: usize = STOP_FADE_SAMPLES as usize;

/// Playback state for one current clip.
///
/// The type itself is single-threaded. Platform code should update it from the
/// control side between callback invocations, or wrap commands externally; the
/// audio callback calls only [`ClipPlayer::pull_into`].
pub struct ClipPlayer {
    loaded: Clip,
    playing: Clip,
    pos: usize,
    /// The level of what plays now: a pad's volume, or 1 for anything else.
    gain: GainRamp,
    /// The one-based pad playing now, or `None` for the clip, the test tone and a preview.
    pad: Option<usize>,
    /// Whether the mic stays quiet while that pad sounds.
    mute_mic: bool,
    /// The fading end of what was stopped or replaced while it sounded, so neither is a click.
    tail: [f32; TAIL],
    tail_pos: usize,
}

impl Default for ClipPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl ClipPlayer {
    /// Creates an empty player.
    #[must_use]
    pub fn new() -> Self {
        let empty = empty_clip();
        Self {
            loaded: empty.clone(),
            playing: empty,
            pos: 0,
            gain: GainRamp::new(1.0),
            pad: None,
            mute_mic: false,
            tail: [0.0; TAIL],
            tail_pos: TAIL,
        }
    }

    /// Loads a clip without starting playback.
    pub fn load(&mut self, clip: Clip) {
        self.loaded = clip;
    }

    /// Loads and starts a clip.
    pub fn play(&mut self, clip: Clip) {
        self.loaded = clip.clone();
        self.start(clip, 1.0, None);
    }

    /// Puts `clip` on at `gain`, fading out what it cuts. Returns the clip that was on before.
    fn start(&mut self, clip: Clip, gain: f32, pad: Option<usize>) -> Clip {
        self.fade_out_current();
        self.pos = 0;
        self.gain = GainRamp::new(gain);
        self.pad = pad;
        self.mute_mic = false;
        std::mem::replace(&mut self.playing, clip)
    }

    /// Replays the current clip, returning false when no clip is loaded.
    pub fn replay(&mut self) -> bool {
        if self.loaded.is_empty() {
            return false;
        }
        self.start(self.loaded.clone(), 1.0, None);
        true
    }

    /// Stops playback while preserving the current clip. What was sounding fades out over
    /// [`STOP_FADE_SAMPLES`].
    pub fn stop(&mut self) {
        self.fade_out_current();
        self.pos = self.playing.len();
    }

    /// Moves what is sounding into the fading tail, on top of a tail that has not ended yet.
    /// A clip that has not sounded yet, or has ended, leaves nothing.
    fn fade_out_current(&mut self) {
        if self.pos == 0 || !self.playing() {
            return;
        }
        self.tail.copy_within(self.tail_pos.., 0);
        self.tail[TAIL - self.tail_pos..].fill(0.0);
        self.tail_pos = 0;
        let gain = self.gain.current();
        let rest = &self.playing[self.pos..];
        for (index, (faded, sample)) in self.tail.iter_mut().zip(rest).enumerate() {
            *faded += sample * gain * (TAIL - index) as f32 / TAIL as f32;
        }
    }

    /// Returns true while playback has samples left.
    #[must_use]
    pub fn playing(&self) -> bool {
        self.pos < self.playing.len()
    }

    /// Returns the current clip that replay would play.
    #[must_use]
    pub fn current(&self) -> Clip {
        self.loaded.clone()
    }

    /// Pulls player audio into `out`.
    ///
    /// This method does not lock, allocate, or free memory. It only reads from
    /// already-held clip references and advances the play cursor.
    pub fn pull_into(&mut self, out: &mut [f32]) {
        let available = self.playing.len().saturating_sub(self.pos);
        let copied = available.min(out.len());
        if copied > 0 {
            let source = &self.playing[self.pos..self.pos + copied];
            for (sample, played) in out[..copied].iter_mut().zip(source) {
                *sample = played * self.gain.advance();
            }
            self.pos += copied;
        }
        if copied < out.len() {
            out[copied..].fill(0.0);
        }
        let tail = &self.tail[self.tail_pos..];
        for (sample, faded) in out.iter_mut().zip(tail) {
            *sample += faded;
        }
        self.tail_pos += tail.len().min(out.len());
    }

    /// Pulls `n` samples into a newly allocated vector for control-thread tests.
    #[must_use]
    pub fn pull(&mut self, n: usize) -> Vec<f32> {
        let mut out = vec![0.0; n];
        self.pull_into(&mut out);
        out
    }

    pub(crate) fn load_for_audio(&mut self, clip: Clip, mut retire: impl FnMut(Clip)) {
        let old = std::mem::replace(&mut self.loaded, clip);
        retire(old);
    }

    /// Starts `clip` once and leaves the loaded clip alone, so the test tone played over the clip
    /// does not change what replay plays.
    pub(crate) fn play_once_for_audio(&mut self, clip: Clip, mut retire: impl FnMut(Clip)) {
        retire(self.start(clip, 1.0, None));
    }

    /// Starts a pad at its volume. It leaves the loaded clip alone too.
    pub(crate) fn play_pad_for_audio(&mut self, pad: PadSound, mut retire: impl FnMut(Clip)) {
        retire(self.start(pad.clip, pad.volume, Some(pad.slot)));
        self.mute_mic = pad.mute_mic;
    }

    /// Stops the pad playing now, if it is `pad`, with the same fade as [`ClipPlayer::stop`].
    pub(crate) fn stop_pad(&mut self, pad: usize) {
        if self.pad == Some(pad) {
            self.stop();
        }
    }

    /// Changes whether the pad playing now, if it is `pad`, keeps the mic quiet.
    pub(crate) fn set_pad_mute_mic(&mut self, pad: usize, mute_mic: bool) {
        if self.pad == Some(pad) {
            self.mute_mic = mute_mic;
        }
    }

    /// True while a pad that keeps the mic quiet has sound left.
    pub(crate) fn mutes_mic(&self) -> bool {
        self.mute_mic && self.playing()
    }

    /// Moves the pad playing now to a new level, if it is `pad`. A sound that has not been heard
    /// yet starts there.
    pub(crate) fn set_pad_gain(&mut self, pad: usize, gain: f32) {
        if self.pad != Some(pad) || !self.playing() {
            return;
        }
        if self.pos == 0 {
            self.gain = GainRamp::new(gain);
        } else {
            self.gain.move_to(gain);
        }
    }

    pub(crate) fn play_for_audio(&mut self, clip: Clip, mut retire: impl FnMut(Clip)) {
        let old_loaded = std::mem::replace(&mut self.loaded, Arc::clone(&clip));
        retire(old_loaded);
        retire(self.start(clip, 1.0, None));
    }

    pub(crate) fn replay_for_audio(&mut self, mut retire: impl FnMut(Clip)) -> bool {
        if self.loaded.is_empty() {
            return false;
        }
        retire(self.start(Arc::clone(&self.loaded), 1.0, None));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::clip_from_vec;

    fn steady(value: f32) -> Clip {
        clip_from_vec(vec![value; 4_000])
    }

    /// The largest jump from one sample to the next.
    fn largest_step(samples: &[f32]) -> f32 {
        samples
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f32::max)
    }

    #[test]
    fn a_stopped_sound_fades_out() {
        let mut player = ClipPlayer::new();
        player.play(steady(0.8));
        let mut heard = player.pull(1_000);
        player.stop();
        assert!(!player.playing(), "it counts as stopped at once");
        heard.extend(player.pull(100));
        heard.extend(player.pull(900));
        assert!(largest_step(&heard) < 0.01, "{}", largest_step(&heard));
        assert!(heard[1_000 + STOP_FADE_SAMPLES as usize..]
            .iter()
            .all(|sample| *sample == 0.0));
    }

    #[test]
    fn a_replaced_sound_fades_under_the_new_one() {
        let mut player = ClipPlayer::new();
        player.play(steady(0.8));
        let mut heard = player.pull(1_000);
        player.play_once_for_audio(steady(0.0), drop);
        heard.extend(player.pull(1_000));
        assert!(largest_step(&heard) < 0.01, "{}", largest_step(&heard));

        player.load(steady(0.0));
        player.play_once_for_audio(steady(0.8), drop);
        heard = player.pull(1_000);
        assert!(player.replay());
        heard.extend(player.pull(1_000));
        assert!(largest_step(&heard) < 0.01, "{}", largest_step(&heard));
    }

    #[test]
    fn quick_presses_add_up_to_one_smooth_end() {
        let mut player = ClipPlayer::new();
        let mut heard = Vec::new();
        for _ in 0..6 {
            player.play_once_for_audio(steady(0.1), drop);
            heard.extend(player.pull(50));
        }
        player.stop();
        player.stop();
        heard.extend(player.pull(1_000));
        assert!(heard.iter().all(|sample| *sample <= 0.6));
        assert!(heard[350 + STOP_FADE_SAMPLES as usize..]
            .iter()
            .all(|sample| *sample == 0.0));
        assert!(largest_step(&heard[251..]) < 0.01);
    }

    #[test]
    fn a_sound_stopped_before_it_was_heard_leaves_nothing() {
        let mut player = ClipPlayer::new();
        player.play(steady(0.8));
        player.stop();
        assert!(player.pull(500).iter().all(|sample| *sample == 0.0));
    }

    #[test]
    fn a_sound_that_ends_by_itself_is_not_changed() {
        let mut player = ClipPlayer::new();
        player.play(clip_from_vec(vec![0.5; 300]));
        let heard = player.pull(600);
        assert!(heard[..300].iter().all(|sample| *sample == 0.5));
        player.stop();
        assert!(heard[300..]
            .iter()
            .chain(&player.pull(100))
            .all(|sample| *sample == 0.0));
    }
}
