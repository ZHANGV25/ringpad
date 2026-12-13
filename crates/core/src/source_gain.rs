//! The gain that undoes the recorded output's Windows volume, eased over volume changes.
//!
//! The volume is read a little before or after the sound it applies to, so around a change the
//! two disagree for some milliseconds. Undoing a low volume on sound that is already loud makes a
//! burst far above the voice, and levelling would then turn the whole clip down to fit it. Near a
//! change the lower gain is used instead: a short dip is harmless, a burst is not.

/// How far the volume and the sound can be apart: one volume poll plus the capture delay, with
/// room to spare.
pub(crate) const SETTLE_SECONDS: f64 = 0.08;

/// A higher gain that waits until the sound recorded before the change has passed.
#[derive(Debug, Clone, Copy)]
struct Rise {
    gain: f32,
    due: f64,
}

/// Decides the gain for new samples, and how to correct the newest recorded ones.
#[derive(Debug, Default)]
pub(crate) struct SourceGain {
    current: Option<f32>,
    rise: Option<Rise>,
}

impl SourceGain {
    /// The gain for samples recorded now.
    pub(crate) fn current(&self) -> f32 {
        self.current.unwrap_or(1.0)
    }

    /// Takes the gain for the volume read at `now`, in seconds. The first one applies at once.
    ///
    /// Returns the factor for the samples of the last [`SETTLE_SECONDS`] when the gain drops,
    /// because some of them may already have been louder.
    pub(crate) fn set(&mut self, gain: f32, now: f64) -> Option<f32> {
        let Some(current) = self.current else {
            self.current = Some(gain);
            return None;
        };
        if gain <= current {
            self.rise = None;
            self.current = Some(gain);
            return (gain < current).then(|| gain / current);
        }
        match self.rise {
            Some(rise) if now >= rise.due => {
                // Never past the newest reading, which may have come back down meanwhile.
                self.current = Some(rise.gain.min(gain));
                self.rise = (gain > rise.gain).then(|| Rise::new(gain, now));
            }
            Some(rise) => {
                self.rise = Some(Rise {
                    gain: rise.gain.min(gain),
                    ..rise
                });
            }
            None => self.rise = Some(Rise::new(gain, now)),
        }
        None
    }
}

impl Rise {
    fn new(gain: f32, now: f64) -> Self {
        Self {
            gain,
            due: now + SETTLE_SECONDS,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_gain_applies_at_once() {
        let mut gain = SourceGain::default();
        assert_eq!(gain.current(), 1.0);
        assert_eq!(gain.set(4.0, 0.0), None);
        assert_eq!(gain.current(), 4.0);
    }

    #[test]
    fn a_lower_gain_applies_at_once_and_corrects_the_newest_sound() {
        let mut gain = SourceGain::default();
        gain.set(8.0, 0.0);
        assert_eq!(gain.set(2.0, 1.0), Some(0.25));
        assert_eq!(gain.current(), 2.0);
        assert_eq!(gain.set(2.0, 1.01), None);
    }

    #[test]
    fn a_higher_gain_waits_for_the_sound_from_before_the_change() {
        let mut gain = SourceGain::default();
        gain.set(1.0, 0.0);
        gain.set(8.0, 1.0);
        gain.set(8.0, 1.0 + SETTLE_SECONDS / 2.0);
        assert_eq!(gain.current(), 1.0);
        gain.set(8.0, 1.0 + SETTLE_SECONDS);
        assert_eq!(gain.current(), 8.0);
    }

    #[test]
    fn a_volume_still_going_down_is_followed_in_steps() {
        let mut gain = SourceGain::default();
        gain.set(1.0, 0.0);
        gain.set(2.0, 1.0);
        gain.set(4.0, 1.04);
        gain.set(8.0, 1.0 + SETTLE_SECONDS);
        // Only what was read a full delay ago is safe to use.
        assert_eq!(gain.current(), 2.0);
        gain.set(8.0, 1.01 + 2.0 * SETTLE_SECONDS);
        assert_eq!(gain.current(), 8.0);
    }

    #[test]
    fn a_rise_that_is_taken_back_never_applies() {
        let mut gain = SourceGain::default();
        gain.set(1.0, 0.0);
        gain.set(8.0, 1.0);
        assert_eq!(gain.set(1.0, 1.02), None);
        gain.set(8.0, 1.0 + SETTLE_SECONDS);
        assert_eq!(gain.current(), 1.0);

        // Part of the way back counts too: the lower reading is the one that waits.
        let mut partly = SourceGain::default();
        partly.set(1.0, 0.0);
        partly.set(8.0, 1.0);
        partly.set(2.0, 1.02);
        partly.set(8.0, 1.0 + SETTLE_SECONDS);
        assert_eq!(partly.current(), 2.0);
    }
}
