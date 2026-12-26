//! Jitter FIFO between device clocks.

/// Samples are only skipped where all of them are below this (-40 dB). The noise a mic picks up in a
/// room stays below it up to -49 dB RMS. In a louder room the delay of the voice still grows.
const QUIET: f32 = 0.01;
/// How long the queue is watched before what never left it counts as spare, in maximum latencies:
/// a second for 120 ms.
const WATCH: usize = 8;
/// The same once the queue has run out: five minutes for 120 ms, and twice as long after each time it runs
/// out again. Such a device hands over its sound late now and then, and what waits covers the next time.
const LATE_WATCH: usize = 2500;
/// The sound before a skip fades into the sound after it over this part of the prime amount.
const JOIN: usize = 4;

/// Jitter buffer that primes before playback and reprimes after underrun.
///
/// `SampleFifo` is a single-threaded audio-thread ring. It is preallocated and
/// drops the oldest samples when queued audio exceeds the maximum latency.
///
/// When the pushing device runs faster than the pulling one, samples pile up, a few a second.
/// Those that are never needed are skipped the next time it is quiet, so they do not become delay.
pub struct SampleFifo {
    ring: Vec<f32>,
    read: usize,
    write: usize,
    len: usize,
    prime_samples: usize,
    starved: bool,
    /// How many samples are pulled before what never left counts as spare.
    watch: usize,
    /// The fewest samples left after a pull since the watch began, and the samples pulled since.
    lowest: usize,
    watched: usize,
    /// Samples to skip the next time it is quiet.
    spare: usize,
}

impl SampleFifo {
    /// Creates a FIFO with a bounded latency and prime threshold.
    #[must_use]
    pub fn new(max_samples: usize, prime_samples: usize) -> Self {
        let capacity = max_samples.max(1);
        Self {
            ring: vec![0.0; capacity],
            read: 0,
            write: 0,
            len: 0,
            prime_samples,
            starved: true,
            watch: capacity * WATCH,
            lowest: usize::MAX,
            watched: 0,
            spare: 0,
        }
    }

    /// Creates a FIFO from seconds at a sample rate.
    #[must_use]
    pub fn from_seconds(rate: u32, max_seconds: f32, prime_seconds: f32) -> Self {
        Self::new(
            (max_seconds * rate as f32).round() as usize,
            (prime_seconds * rate as f32).round() as usize,
        )
    }

    /// Returns queued sample count.
    #[must_use]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Returns true when no samples are queued.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Pushes samples from an audio callback.
    ///
    /// This method does not lock, allocate, or free memory. Oldest excess
    /// samples are discarded so latency stays bounded.
    pub fn push(&mut self, samples: &[f32]) {
        for &sample in samples {
            self.push_one(sample);
        }
    }

    /// Pushes scaled samples from an audio callback.
    ///
    /// This method does not lock, allocate, or free memory.
    pub fn push_scaled(&mut self, samples: &[f32], scale: f32) {
        for &sample in samples {
            self.push_one(sample * scale);
        }
    }

    /// Pulls samples into `out`, padding with silence when empty.
    ///
    /// This method does not lock, allocate, or free memory. After underrun it
    /// outputs silence until at least the prime amount has queued again.
    pub fn pull_into(&mut self, out: &mut [f32]) {
        if self.starved && self.len < self.prime_samples {
            out.fill(0.0);
            return;
        }
        self.skip_spare();
        let got = self.pop_into(out);
        self.note_spare(got);
        if got < out.len() {
            out[got..].fill(0.0);
            self.starved = true;
            self.watch = (self.ring.len() * LATE_WATCH).max(self.watch.saturating_mul(2));
        } else {
            self.starved = false;
        }
    }

    /// Pulls `n` samples into a newly allocated vector for control-thread tests.
    #[must_use]
    pub fn pull(&mut self, n: usize) -> Vec<f32> {
        let mut out = vec![0.0; n];
        self.pull_into(&mut out);
        out
    }

    /// Notes how many samples stayed behind. More than the prime amount, all the time, is spare.
    fn note_spare(&mut self, pulled: usize) {
        self.lowest = self.lowest.min(self.len);
        self.watched += pulled;
        if self.watched >= self.watch {
            self.spare = self.lowest.saturating_sub(self.prime_samples);
            self.lowest = usize::MAX;
            self.watched = 0;
        }
    }

    /// Skips spare samples if the next prime amount is quiet, and blends the two sides of the gap.
    fn skip_spare(&mut self) {
        let lowest = self.lowest.min(self.len);
        let join = self.prime_samples / JOIN;
        let skip = self
            .spare
            .min(lowest.saturating_sub(self.prime_samples))
            .min(self.prime_samples - join);
        let quiet = |ahead: usize| self.ring[self.at(ahead)].abs() < QUIET;
        if skip == 0 || !(0..self.prime_samples).all(quiet) {
            return;
        }
        // From the last to the first, so no sample is read after it was blended.
        for ahead in (0..join).rev() {
            let before = self.ring[self.at(ahead)];
            let after = self.at(ahead + skip);
            let share = (ahead + 1) as f32 / (join + 1) as f32;
            self.ring[after] = before + (self.ring[after] - before) * share;
        }
        self.read = self.at(skip);
        self.len -= skip;
        self.lowest = lowest - skip;
        self.spare -= skip;
    }

    /// Where in the ring the sample `ahead` of the next one is.
    fn at(&self, ahead: usize) -> usize {
        (self.read + ahead) % self.ring.len()
    }

    fn push_one(&mut self, sample: f32) {
        self.ring[self.write] = sample;
        self.write = (self.write + 1) % self.ring.len();
        if self.len == self.ring.len() {
            self.read = self.write;
        } else {
            self.len += 1;
        }
    }

    fn pop_into(&mut self, out: &mut [f32]) -> usize {
        let mut written = 0;
        for sample in out {
            if self.len == 0 {
                break;
            }
            *sample = self.ring[self.read];
            self.read = (self.read + 1) % self.ring.len();
            self.len -= 1;
            written += 1;
        }
        written
    }
}
