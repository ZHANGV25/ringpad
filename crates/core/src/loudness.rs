//! Loudness as listeners hear it, measured the EBU R 128 way (ITU-R BS.1770), and levelling to it.
//!
//! Peak level says little about how loud a sound seems: a clap and a held note with the same peak
//! are far apart. BS.1770 filters the signal the way the ear weighs it (K-weighting), averages the
//! power over 400 ms blocks and leaves out the blocks that are silence or far below the rest. The
//! result is in LUFS; 1 LU is 1 dB.
//!
//! Everything here runs on the control thread, on whole clips.

use crate::dsp::trim_silence;

/// Loudness new clips and imported sounds are brought to.
pub const TARGET_LUFS: f32 = -18.0;
/// Highest sample a levelled clip may hold: -1 dBFS.
pub const PEAK_CEILING: f32 = 0.891_250_9;
/// Most a quiet sound is turned up (18 dB), so a nearly silent file does not become noise.
pub const MAX_LEVEL_GAIN: f32 = 8.0;

const BLOCK_SECONDS: f64 = 0.4;
const STEP_SECONDS: f64 = 0.1;
const ABSOLUTE_GATE_LUFS: f64 = -70.0;
const RELATIVE_GATE_LU: f64 = -10.0;
/// BS.1770's constant: with it a full-scale 997 Hz sine on one channel reads -3.01 LUFS.
const OFFSET_LUFS: f64 = -0.691;

/// One second-order filter section (direct form II transposed).
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}

impl Biquad {
    fn run(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// The K-weighting pre-filter: a high shelf (the head's effect), then a high pass.
///
/// BS.1770 lists coefficients for 48 kHz only. These are the same two analogue filters fitted to
/// any sample rate, and at 48 kHz they give the listed numbers.
fn k_weighting(rate: u32) -> [Biquad; 2] {
    let rate = f64::from(rate.max(1));

    let k = (std::f64::consts::PI * 1_681.974_450_955_533 / rate).tan();
    let q = 0.707_175_236_955_419_6;
    let vh = 10.0_f64.powf(3.999_843_853_973_347 / 20.0);
    let vb = vh.powf(0.499_666_774_154_541_6);
    let a0 = 1.0 + k / q + k * k;
    let shelf = Biquad {
        b: [
            (vh + vb * k / q + k * k) / a0,
            2.0 * (k * k - vh) / a0,
            (vh - vb * k / q + k * k) / a0,
        ],
        a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
        z: [0.0; 2],
    };

    let k = (std::f64::consts::PI * 38.135_470_876_024_44 / rate).tan();
    let q = 0.500_327_037_323_877_3;
    let a0 = 1.0 + k / q + k * k;
    let high_pass = Biquad {
        b: [1.0, -2.0, 1.0],
        a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
        z: [0.0; 2],
    };

    [shelf, high_pass]
}

fn lufs(mean_square: f64) -> f64 {
    OFFSET_LUFS + 10.0 * mean_square.log10()
}

/// Integrated loudness of a mono clip in LUFS, or `None` for silence (nothing above -70 LUFS).
///
/// A clip shorter than one 400 ms block is measured as a single block, so short hits still get a
/// number.
#[must_use]
pub fn integrated_lufs(samples: &[f32], rate: u32) -> Option<f32> {
    if samples.is_empty() {
        return None;
    }
    let [mut shelf, mut high_pass] = k_weighting(rate);
    // Running sum of the weighted signal's power, so any block's mean is one subtraction.
    let mut power = Vec::with_capacity(samples.len() + 1);
    let mut sum = 0.0_f64;
    power.push(sum);
    for &sample in samples {
        let weighted = high_pass.run(shelf.run(f64::from(sample)));
        sum += weighted * weighted;
        power.push(sum);
    }

    let block = ((BLOCK_SECONDS * f64::from(rate)).round() as usize).clamp(1, samples.len());
    let step = ((STEP_SECONDS * f64::from(rate)).round() as usize).max(1);
    let blocks: Vec<f64> = (0..=samples.len() - block)
        .step_by(step)
        .map(|start| (power[start + block] - power[start]) / block as f64)
        .filter(|mean_square| *mean_square > 0.0 && lufs(*mean_square) > ABSOLUTE_GATE_LUFS)
        .collect();
    let above_absolute = mean(&blocks)?;
    let relative_gate = lufs(above_absolute) + RELATIVE_GATE_LU;
    let kept: Vec<f64> = blocks
        .into_iter()
        .filter(|mean_square| lufs(*mean_square) > relative_gate)
        .collect();
    mean(&kept).map(|mean_square| lufs(mean_square) as f32)
}

fn mean(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        None
    } else {
        Some(values.iter().sum::<f64>() / values.len() as f64)
    }
}

/// The gain that brings a clip to [`TARGET_LUFS`] without any sample passing [`PEAK_CEILING`].
///
/// A sound with strong peaks (a clap, a shout) ends below the target, because its peaks reach the
/// ceiling first. Silence gets a gain of 1.
#[must_use]
pub fn level_gain(samples: &[f32], rate: u32) -> f32 {
    let Some(measured) = integrated_lufs(samples, rate) else {
        return 1.0;
    };
    let wanted = 10.0_f32
        .powf((TARGET_LUFS - measured) / 20.0)
        .min(MAX_LEVEL_GAIN);
    let peak = samples.iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
    if peak * wanted > PEAK_CEILING {
        PEAK_CEILING / peak
    } else {
        wanted
    }
}

/// Returns the clip at an even loudness: about [`TARGET_LUFS`], peaks at or below [`PEAK_CEILING`].
#[must_use]
pub fn level(samples: &[f32], rate: u32) -> Vec<f32> {
    let gain = level_gain(samples, rate);
    samples
        .iter()
        .map(|sample| (sample * gain).clamp(-PEAK_CEILING, PEAK_CEILING))
        .collect()
}

/// Returns the sound at an even loudness with the silence at both ends cut.
///
/// The loudness is measured on the part that is sound, not on the silence around it. The ends are
/// cut after levelling, so "silence" is judged on the sound as it will play: a quiet sound that
/// is turned up keeps its soft ending instead of being cut where it was still easy to hear. A
/// sound with nothing loud enough to count keeps its length.
#[must_use]
pub fn even_out(samples: &[f32], rate: u32) -> Vec<f32> {
    let sound = trim_silence(samples, rate);
    let gain = level_gain(if sound.is_empty() { samples } else { &sound }, rate);
    let levelled: Vec<f32> = samples
        .iter()
        .map(|sample| (sample * gain).clamp(-PEAK_CEILING, PEAK_CEILING))
        .collect();
    let trimmed = trim_silence(&levelled, rate);
    if trimmed.is_empty() {
        levelled
    } else {
        trimmed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn k_weighting_at_48k_is_the_table_in_bs1770() {
        let [shelf, high_pass] = k_weighting(48_000);
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        assert!(close(shelf.b[0], 1.535_124_859_586_97));
        assert!(close(shelf.b[1], -2.691_696_189_406_38));
        assert!(close(shelf.b[2], 1.198_392_810_852_85));
        assert!(close(shelf.a[0], -1.690_659_293_182_41));
        assert!(close(shelf.a[1], 0.732_480_774_215_85));
        assert!(close(high_pass.a[0], -1.990_047_454_833_98));
        assert!(close(high_pass.a[1], 0.990_072_250_366_21));
    }
}
