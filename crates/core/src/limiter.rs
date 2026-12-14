//! A limiter for the mixed output, so several sounds at once never pass full scale.

/// The highest absolute sample the limiter lets through: full scale. Anything quieter passes
/// unchanged, so one sound at a normal level comes out exactly as it went in.
pub const CEILING: f32 = 1.0;
/// How long the limiter takes to let go after a loud moment.
pub const RELEASE_SECONDS: f32 = 0.08;
/// How long it waits after the last loud sample before it starts to let go. Longer than half a
/// wave of the lowest notes that matter, so the gain holds still through a sustained loud sound
/// and does not ride each wave.
pub const HOLD_SECONDS: f32 = 0.015;

/// Turns the whole mix down the instant a sample would pass the ceiling, then lets it back up
/// slowly.
///
/// A plain clamp flattens the top of every loud wave, which sounds harsh. This keeps the wave's
/// shape and lowers its level instead. Below the ceiling it changes nothing. It holds one gain and
/// does no allocation, so it is safe on the audio thread.
#[derive(Debug, Clone)]
pub struct Limiter {
    ceiling: f32,
    gain: f32,
    release: f32,
    hold: u32,
    hold_left: u32,
}

impl Limiter {
    /// Creates a limiter for a stream at `rate`, with the ceiling at full scale.
    #[must_use]
    pub fn new(rate: u32) -> Self {
        let samples = (RELEASE_SECONDS * rate.max(1) as f32).max(1.0);
        Self {
            ceiling: CEILING,
            gain: 1.0,
            release: 1.0 - (-1.0 / samples).exp(),
            hold: (HOLD_SECONDS * rate.max(1) as f32) as u32,
            hold_left: 0,
        }
    }

    /// The highest absolute sample this limiter lets through.
    #[must_use]
    pub fn ceiling(&self) -> f32 {
        self.ceiling
    }

    /// Limits one sample.
    pub fn process(&mut self, sample: f32) -> f32 {
        self.process_under(sample, self.ceiling)
    }

    /// Limits one sample to `ceiling`, which may move from sample to sample: the room that is
    /// left under full scale once something else (a voice) has taken its share.
    pub fn process_under(&mut self, sample: f32, ceiling: f32) -> f32 {
        let ceiling = ceiling.clamp(0.0, self.ceiling);
        let level = sample.abs();
        let needed = if level > ceiling {
            ceiling / level
        } else {
            1.0
        };
        if needed < 1.0 {
            self.gain = self.gain.min(needed);
            self.hold_left = self.hold;
        } else if self.hold_left > 0 {
            self.hold_left -= 1;
        } else {
            self.gain += (1.0 - self.gain) * self.release;
            // The last hundredth of a dB is taken in one step: so close to 1 the steps get smaller
            // than an f32 can add, and the gain would stay a hair under 1 for good.
            if self.gain > 0.999 {
                self.gain = 1.0;
            }
        }
        (sample * self.gain).clamp(-ceiling, ceiling)
    }

    /// Limits a block in place.
    pub fn process_block(&mut self, samples: &mut [f32]) {
        for sample in samples {
            *sample = self.process(*sample);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaves_audio_below_the_ceiling_alone() {
        let mut limiter = Limiter::new(48_000);
        let input: Vec<f32> = (0..4_800).map(|i| (i as f32 * 0.05).sin() * 0.8).collect();
        let mut output = input.clone();
        limiter.process_block(&mut output);
        assert_eq!(input, output);
    }

    #[test]
    fn holds_a_loud_wave_at_the_ceiling_and_keeps_its_shape() {
        let mut limiter = Limiter::new(48_000);
        let mut wave: Vec<f32> = (0..48_000).map(|i| (i as f32 * 0.05).sin() * 4.0).collect();
        limiter.process_block(&mut wave);
        let peak = wave.iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
        assert!(peak <= limiter.ceiling());
        // A clamp would hold most samples flat at the limit; a limiter turns the wave down instead.
        let settled = &wave[24_000..];
        let flat = settled
            .iter()
            .filter(|s| s.abs() > limiter.ceiling() * 0.999)
            .count();
        assert!(
            flat < settled.len() / 20,
            "{flat} of {} samples sit at the limit",
            settled.len()
        );
    }

    #[test]
    fn lets_go_after_the_loud_part() {
        let mut limiter = Limiter::new(48_000);
        limiter.process(4.0);
        let mut last = 0.0;
        for _ in 0..48_000 {
            last = limiter.process(0.5);
        }
        assert!((last - 0.5).abs() < 1e-4);
    }
}
