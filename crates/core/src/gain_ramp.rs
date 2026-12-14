//! A level that moves to a new value over a few milliseconds instead of jumping there.

use crate::voices::STOP_FADE_SAMPLES;

/// Samples a level takes to reach its new value (8 ms at 48 kHz): inside one 10 ms audio block, so
/// a slider is heard at once. Over this many samples even a move from silence to full volume
/// changes by 1/384 a sample, which is no steeper than a full-scale wave at 20 Hz, the lowest note
/// people hear. A jump would be a click.
pub(crate) const RAMP_SAMPLES: u32 = STOP_FADE_SAMPLES;

/// The gain of one sounding pad. It holds four numbers and does no allocation, so it is safe on the
/// audio thread.
#[derive(Debug, Clone, Copy)]
pub(crate) struct GainRamp {
    gain: f32,
    target: f32,
    step: f32,
    left: u32,
}

impl GainRamp {
    /// Starts at `gain` and stays there.
    pub(crate) fn new(gain: f32) -> Self {
        Self {
            gain,
            target: gain,
            step: 0.0,
            left: 0,
        }
    }

    /// The gain of the last sample.
    pub(crate) fn current(&self) -> f32 {
        self.gain
    }

    /// Heads for `target` from wherever the gain is now, also in the middle of another move.
    pub(crate) fn move_to(&mut self, target: f32) {
        if target == self.target {
            return;
        }
        self.target = target;
        self.step = (target - self.gain) / RAMP_SAMPLES as f32;
        self.left = RAMP_SAMPLES;
    }

    /// The gain for the next sample.
    pub(crate) fn advance(&mut self) -> f32 {
        if self.left > 0 {
            self.left -= 1;
            // The last step lands on the target itself, so rounding never leaves it a hair off.
            self.gain = if self.left == 0 {
                self.target
            } else {
                self.gain + self.step
            };
        }
        self.gain
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_steady_gain_never_changes() {
        let mut ramp = GainRamp::new(0.3);
        assert!((0..1_000).all(|_| ramp.advance() == 0.3));
    }

    #[test]
    fn a_move_takes_the_whole_ramp_and_lands_exactly() {
        let mut ramp = GainRamp::new(0.1);
        ramp.move_to(0.7);
        let gains: Vec<f32> = (0..RAMP_SAMPLES).map(|_| ramp.advance()).collect();
        assert!(gains.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(gains[gains.len() - 2] < 0.7);
        assert_eq!(ramp.current(), 0.7);
        assert_eq!(ramp.advance(), 0.7);
    }

    #[test]
    fn a_new_target_on_the_way_starts_from_where_the_gain_is() {
        let mut ramp = GainRamp::new(1.0);
        ramp.move_to(0.0);
        for _ in 0..100 {
            ramp.advance();
        }
        let at = ramp.current();
        ramp.move_to(1.0);
        assert!((ramp.advance() - at).abs() <= 1.0 / RAMP_SAMPLES as f32);
        for _ in 1..RAMP_SAMPLES {
            ramp.advance();
        }
        assert_eq!(ramp.current(), 1.0);
    }

    #[test]
    fn the_same_target_again_does_not_slow_the_move_down() {
        let mut ramp = GainRamp::new(1.0);
        ramp.move_to(0.0);
        for _ in 0..RAMP_SAMPLES {
            ramp.move_to(0.0);
            ramp.advance();
        }
        assert_eq!(ramp.current(), 0.0);
    }
}
