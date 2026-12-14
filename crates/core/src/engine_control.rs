//! Engine control half and shared lock-free state.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use rtrb::{Consumer, Producer};
use thiserror::Error;

use crate::clip::Clip;
use crate::engine::{
    DUCK_GAIN, FIFO_MAX_SECONDS, FIFO_PRIME_SECONDS, HISTORY_SECONDS, MAX_HISTORY_SECONDS,
    MIN_HISTORY_SECONDS, MONITOR_VOLUME, SEND_VOLUME,
};
use crate::fifo::SampleFifo;
use crate::history::History;
use crate::pads::PadSound;

/// Engine configuration supplied by the platform crate.
#[derive(Debug, Clone)]
pub struct EngineConfig {
    /// Virtual microphone and internal engine sample rate.
    pub engine_rate: u32,
    /// Source capture device sample rate.
    pub source_rate: u32,
    /// Optional real microphone sample rate.
    pub mic_rate: Option<u32>,
    /// Headphone playback sample rate.
    pub headphone_rate: u32,
    /// Whether monitoring to headphones is enabled.
    pub monitoring: bool,
    /// Initial monitor volume.
    pub monitor_volume: f32,
    /// Initial send volume.
    pub send_volume: f32,
    /// Whether source audio is forwarded to headphones.
    pub forward_source: bool,
    /// Whether source capture records the same device as headphones.
    pub recording_headphones: bool,
    /// Initial mic duck gain.
    pub duck_gain: f32,
    /// Whether mic ducking starts enabled.
    pub ducking: bool,
    /// Rolling history length in seconds (clamped to 10..=120 by the engine).
    pub history_seconds: f32,
    /// The person's mic switch, on when true. Shared and not copied: the engine starts with the
    /// switch as it is at its first block, so a muted mic is never heard while audio restarts.
    pub mic_open: Arc<AtomicBool>,
}

impl EngineConfig {
    /// Creates a config with prototype defaults.
    #[must_use]
    pub fn new(
        engine_rate: u32,
        source_rate: u32,
        mic_rate: Option<u32>,
        headphone_rate: u32,
    ) -> Self {
        Self {
            engine_rate,
            source_rate,
            mic_rate,
            headphone_rate,
            monitoring: true,
            monitor_volume: MONITOR_VOLUME,
            send_volume: SEND_VOLUME,
            forward_source: false,
            recording_headphones: false,
            duck_gain: DUCK_GAIN,
            ducking: true,
            history_seconds: HISTORY_SECONDS,
            mic_open: Arc::new(AtomicBool::new(true)),
        }
    }
}

/// Peak meter values for UI display.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PeakMeters {
    /// Source-capture peak for the latest block.
    pub source: f32,
    /// Real-microphone peak for the latest block.
    pub mic: f32,
    /// Outgoing virtual-microphone peak for the latest block.
    pub outgoing: f32,
}

/// Error returned when a nonblocking engine command cannot be queued.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum EngineCommandError {
    /// The audio command queue is full.
    #[error("engine command queue is full")]
    QueueFull,
}

/// Control-thread handle for queueing commands and reading shared state.
pub struct EngineHandle {
    pub(crate) rate: u32,
    pub(crate) shared: Arc<SharedState>,
    pub(crate) commands: Producer<EngineCommand>,
    pub(crate) retired: Consumer<Clip>,
    pub(crate) current_send: Clip,
    pub(crate) waiting_stops: WaitingStops,
    pub(crate) asked_voices: AskedVoices,
}

/// What was last asked of each pad's voices, for as long as the audio thread has not got to it. Its
/// own report is older than that, so a second press judged by it would do the wrong thing.
#[derive(Default)]
pub(crate) struct AskedVoices {
    /// Commands put in the queue so far. The audio thread counts the ones it has taken, and both
    /// go round together.
    sent: u32,
    pads: [Option<AskedVoice>; 32],
}

#[derive(Clone, Copy)]
struct AskedVoice {
    playing: bool,
    /// The command that does it, or `None` for a stop that still waits for room in the queue.
    command: Option<u32>,
}

impl AskedVoices {
    /// Notes that the last command sent, or a waiting stop, leaves the pads in `pads` playing or not.
    fn ask(&mut self, pads: u32, playing: bool, waiting: bool) {
        let command = (!waiting).then_some(self.sent);
        for (bit, asked) in self.pads.iter_mut().enumerate() {
            if pads & (1 << bit) != 0 {
                *asked = Some(AskedVoice { playing, command });
            }
        }
    }

    /// Whether the pads in `pad` (one bit) were asked to play, unless the audio thread, which took
    /// `taken` commands, has already done what was asked.
    fn still_asked(&self, pad: u32, taken: u32) -> Option<bool> {
        let asked = (*self.pads.get(pad.trailing_zeros() as usize)?)?;
        let done = asked
            .command
            .is_some_and(|command| taken.wrapping_sub(command) < u32::MAX / 2);
        (!done).then_some(asked.playing)
    }
}

/// Stops that found the command queue full. Each kind waits once, however often it was asked for.
#[derive(Default)]
pub(crate) struct WaitingStops {
    /// One bit per pad: bit 0 is pad 1.
    pads: u32,
    send: bool,
    preview: bool,
}

impl WaitingStops {
    fn is_empty(&self) -> bool {
        self.pads == 0 && !self.send && !self.preview
    }
}

impl EngineHandle {
    /// Returns the engine sample rate.
    #[must_use]
    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// Returns the shared rolling history.
    #[must_use]
    pub fn history(&self) -> &History {
        &self.shared.history
    }

    /// Returns whether the preview player exists.
    #[must_use]
    pub fn preview_enabled(&self) -> bool {
        self.shared.preview_enabled
    }

    /// Returns the loaded clip: the one Send replays and Save stores.
    #[must_use]
    pub fn current_send_clip(&self) -> Clip {
        Arc::clone(&self.current_send)
    }

    /// Queues a send-clip load command without blocking. The loaded clip is what Send replays.
    pub fn load_send_clip(&mut self, clip: Clip) -> Result<(), EngineCommandError> {
        self.push(EngineCommand::LoadSend(Arc::clone(&clip)))?;
        self.current_send = clip;
        Ok(())
    }

    /// Queues immediate send playback of `clip` (the test tone) without blocking.
    /// The loaded clip stays as it was, so Send and Save still use it afterwards.
    pub fn play_send_clip(&mut self, clip: Clip) -> Result<(), EngineCommandError> {
        self.push(EngineCommand::PlaySend(clip))?;
        self.voices_cut();
        Ok(())
    }

    /// Queues a pad that plays alone: it takes the send player and cuts every other sound. The
    /// loaded clip stays as it was.
    pub fn play_pad_alone(&mut self, pad: PadSound) -> Result<(), EngineCommandError> {
        self.push(EngineCommand::PlayPadAlone(pad))?;
        self.voices_cut();
        Ok(())
    }

    /// Counts every pad voice as stopped at once, not when the audio thread gets to the command
    /// that cuts them, so a press right after a stop starts the pad instead of "stopping" it.
    fn voices_cut(&mut self) {
        self.asked_voices.ask(u32::MAX, false, false);
    }

    /// Queues replay of the mirrored send clip without blocking.
    pub fn replay_send_clip(&mut self) -> Result<(), EngineCommandError> {
        self.push(EngineCommand::ReplaySend)?;
        self.voices_cut();
        Ok(())
    }

    /// Queues headphones-only preview playback without blocking.
    pub fn play_preview_clip(&mut self, clip: Clip) -> Result<(), EngineCommandError> {
        self.push(EngineCommand::PlayPreview(clip))
    }

    /// Queues a pad on its own voice, on top of whatever plays, without blocking. `looped` repeats
    /// it until [`EngineHandle::stop_pad`] or a stop.
    pub fn play_pad_voice(
        &mut self,
        pad: PadSound,
        looped: bool,
    ) -> Result<(), EngineCommandError> {
        let slot = pad.slot;
        self.push(EngineCommand::PlayVoice { pad, looped })?;
        // Counts as playing at once, not when the audio thread gets to the command, so a quick
        // second press finds the pad playing and stops it.
        self.asked_voices
            .ask(pad_bit(slot).unwrap_or(0), true, false);
        Ok(())
    }

    /// Stops one pad (one-based) wherever it sounds, its voices and the send player, without
    /// blocking. Anything else on the send player keeps playing. Like every stop it always arrives:
    /// with the queue full it waits, and goes before anything asked for after it.
    pub fn stop_pad(&mut self, slot: usize) {
        if let Some(bit) = pad_bit(slot) {
            self.stop(WaitingStops {
                pads: bit,
                ..WaitingStops::default()
            });
        }
    }

    /// Queues a new volume for one pad (one-based) wherever it sounds now, without blocking. The
    /// level gets there over a few milliseconds, so it does not click. A pad that is not sounding
    /// is left alone: its next press brings its own volume.
    pub fn set_pad_volume(&mut self, slot: usize, volume: f32) -> Result<(), EngineCommandError> {
        self.push(EngineCommand::SetPadVolume {
            slot,
            volume: volume.clamp(0.0, 1.0),
        })
    }

    /// Queues whether one pad (one-based) keeps the mic quiet, for wherever it sounds now, without
    /// blocking. The person's own mic switch ([`EngineHandle::set_mic_open`]) is a separate one:
    /// the mic is heard only when neither holds it.
    pub fn set_pad_mute_mic(
        &mut self,
        slot: usize,
        mute_mic: bool,
    ) -> Result<(), EngineCommandError> {
        self.push(EngineCommand::SetPadMuteMic { slot, mute_mic })
    }

    /// Stops the send player and every pad, without blocking.
    pub fn stop_send(&mut self) {
        self.stop(WaitingStops {
            send: true,
            ..WaitingStops::default()
        });
    }

    /// Stops the preview player, without blocking.
    pub fn stop_preview(&mut self) {
        self.stop(WaitingStops {
            preview: true,
            ..WaitingStops::default()
        });
    }

    /// Stops every player, without blocking.
    pub fn stop_all(&mut self) {
        self.stop(WaitingStops {
            send: true,
            preview: true,
            ..WaitingStops::default()
        });
    }

    /// Adds to the stops on their way and sends all that fit. With audio stopped nothing sounds.
    fn stop(&mut self, stops: WaitingStops) {
        if self.audio_stopped() {
            return;
        }
        self.waiting_stops = WaitingStops {
            pads: self.waiting_stops.pads | stops.pads,
            send: self.waiting_stops.send || stops.send,
            preview: self.waiting_stops.preview || stops.preview,
        };
        // Stopping the send player stops every pad with it.
        let pads = if stops.send { u32::MAX } else { stops.pads };
        self.asked_voices.ask(pads, false, true);
        self.send_waiting_stops();
    }

    /// Passes on the stops that found the queue full. The app calls this all the time (it costs
    /// nothing with none waiting), and every other command does it first.
    pub fn send_waiting_stops(&mut self) {
        let waiting = std::mem::take(&mut self.waiting_stops);
        if waiting.send {
            if self.send(EngineCommand::StopSend) {
                self.voices_cut();
            } else {
                self.waiting_stops.send = true;
            }
        } else {
            for slot in 1..=32 {
                let Some(bit) = pad_bit(slot).filter(|bit| waiting.pads & bit != 0) else {
                    continue;
                };
                if self.send(EngineCommand::StopPad(slot)) {
                    self.asked_voices.ask(bit, false, false);
                } else {
                    self.waiting_stops.pads |= bit;
                }
            }
        }
        if waiting.preview {
            self.waiting_stops.preview = !self.send(EngineCommand::StopPreview);
        }
    }

    /// Puts a command in the queue and counts it. False when the queue is full.
    fn send(&mut self, command: EngineCommand) -> bool {
        let sent = self.commands.push(command).is_ok();
        if sent {
            self.asked_voices.sent = self.asked_voices.sent.wrapping_add(1);
        }
        sent
    }

    /// Drops clips retired by the audio thread.
    pub fn collect_garbage(&mut self) {
        while self.retired.pop().is_ok() {}
    }

    /// Sets monitor volume from the control thread.
    pub fn set_monitor_volume(&self, volume: f32) {
        self.shared.monitor_volume.store(volume.clamp(0.0, 1.0));
    }

    /// Sets send volume from the control thread.
    pub fn set_send_volume(&self, volume: f32) {
        self.shared.send_volume.store(volume.clamp(0.0, 1.0));
    }

    /// Takes over the levels of the handle this one replaces, so a new engine plays at what the
    /// person set last. The mic switch is not one of them: engines share it, see
    /// [`EngineConfig::mic_open`].
    pub fn keep_levels_of(&self, before: &Self) {
        self.set_send_volume(before.shared.send_volume.load());
        self.set_monitor_volume(before.shared.monitor_volume.load());
        self.set_duck_gain(before.shared.duck_gain.load());
        self.set_ducking(before.shared.ducking.load(Ordering::Acquire));
    }

    /// Sets mic duck gain from the control thread.
    pub fn set_duck_gain(&self, gain: f32) {
        self.shared.duck_gain.store(gain.clamp(0.0, 1.0));
    }

    /// Enables or disables mic ducking from the control thread.
    pub fn set_ducking(&self, enabled: bool) {
        self.shared.ducking.store(enabled, Ordering::Release);
    }

    /// Opens or closes the real-mic gate from the control thread.
    pub fn set_mic_open(&self, open: bool) {
        self.shared.mic_open.store(open, Ordering::Release);
    }

    /// Returns whether the real-mic gate is requested open.
    #[must_use]
    pub fn mic_open(&self) -> bool {
        self.shared.mic_open.load(Ordering::Acquire)
    }

    /// Returns true when the audio thread reports send playback.
    #[must_use]
    pub fn sending(&self) -> bool {
        !self.audio_stopped() && self.shared.sending.load(Ordering::Acquire)
    }

    /// Returns true while the send player itself (the clip, the test tone or a pad that plays
    /// alone) has sound left, whatever the overlapping pads are doing.
    #[must_use]
    pub fn send_player_playing(&self) -> bool {
        !self.audio_stopped() && self.shared.player_playing.load(Ordering::Acquire)
    }

    /// Returns true while the one-based pad plays on a voice of its own. What was asked for counts
    /// until the audio thread has got to it, and from then on what it reports.
    #[must_use]
    pub fn pad_voice_playing(&self, slot: usize) -> bool {
        let Some(bit) = pad_bit(slot).filter(|_| !self.audio_stopped()) else {
            return false;
        };
        let (taken, playing) = self.shared.voices.load();
        self.asked_voices
            .still_asked(bit, taken)
            .unwrap_or(playing & bit != 0)
    }

    /// Returns true when the audio thread reports preview playback.
    #[must_use]
    pub fn previewing(&self) -> bool {
        !self.audio_stopped() && self.shared.previewing.load(Ordering::Acquire)
    }

    /// Returns the latest peak meters.
    #[must_use]
    pub fn meters(&self) -> PeakMeters {
        PeakMeters {
            source: self.shared.source_peak.load(),
            mic: self.shared.mic_peak.load(),
            outgoing: self.shared.outgoing_peak.load(),
        }
    }

    /// True once the audio thread has let go of the engine: audio stopped, or never started. What
    /// it last reported as playing no longer is.
    #[must_use]
    pub fn audio_stopped(&self) -> bool {
        self.commands.is_abandoned()
    }

    /// Queues a command. With audio stopped nothing sounds and nothing empties the queue, so the
    /// command is dropped: the next start gets a new engine and a new handle.
    fn push(&mut self, command: EngineCommand) -> Result<(), EngineCommandError> {
        if self.audio_stopped() {
            return Ok(());
        }
        self.send_waiting_stops();
        if !self.waiting_stops.is_empty() {
            return Err(EngineCommandError::QueueFull);
        }
        if self.send(command) {
            Ok(())
        } else {
            Err(EngineCommandError::QueueFull)
        }
    }
}

/// The bit for a one-based pad in [`VoiceReport`] and [`WaitingStops`].
fn pad_bit(slot: usize) -> Option<u32> {
    (1..=32).contains(&slot).then(|| 1 << (slot - 1))
}

pub(crate) struct SharedState {
    pub(crate) history: History,
    pub(crate) monitor_volume: AtomicF32,
    pub(crate) send_volume: AtomicF32,
    pub(crate) duck_gain: AtomicF32,
    pub(crate) ducking: AtomicBool,
    pub(crate) mic_open: Arc<AtomicBool>,
    pub(crate) sending: AtomicBool,
    pub(crate) player_playing: AtomicBool,
    pub(crate) voices: VoiceReport,
    pub(crate) previewing: AtomicBool,
    pub(crate) source_peak: AtomicF32,
    pub(crate) mic_peak: AtomicF32,
    pub(crate) outgoing_peak: AtomicF32,
    pub(crate) preview_enabled: bool,
}

impl SharedState {
    pub(crate) fn new(config: &EngineConfig, rate: u32) -> Self {
        let history_seconds = config
            .history_seconds
            .clamp(MIN_HISTORY_SECONDS, MAX_HISTORY_SECONDS);
        Self {
            history: History::for_seconds(history_seconds, rate),
            monitor_volume: AtomicF32::new(config.monitor_volume),
            send_volume: AtomicF32::new(config.send_volume),
            duck_gain: AtomicF32::new(config.duck_gain),
            ducking: AtomicBool::new(config.ducking),
            mic_open: Arc::clone(&config.mic_open),
            sending: AtomicBool::new(false),
            player_playing: AtomicBool::new(false),
            voices: VoiceReport(AtomicU64::new(0)),
            previewing: AtomicBool::new(false),
            source_peak: AtomicF32::new(0.0),
            mic_peak: AtomicF32::new(0.0),
            outgoing_peak: AtomicF32::new(0.0),
            preview_enabled: config.monitoring,
        }
    }
}

/// The pads with a voice playing, one bit each (bit 0 is pad 1), and how many commands the audio
/// thread had taken when it said so. In one number, so neither is ever read without the other.
pub(crate) struct VoiceReport(AtomicU64);

impl VoiceReport {
    pub(crate) fn store(&self, taken: u32, playing: u32) {
        let both = u64::from(taken) << 32 | u64::from(playing);
        self.0.store(both, Ordering::Release);
    }

    fn load(&self) -> (u32, u32) {
        let both = self.0.load(Ordering::Acquire);
        ((both >> 32) as u32, both as u32)
    }
}

pub(crate) struct AtomicF32(AtomicU32);

impl AtomicF32 {
    fn new(value: f32) -> Self {
        Self(AtomicU32::new(value.to_bits()))
    }

    pub(crate) fn load(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Acquire))
    }

    pub(crate) fn store(&self, value: f32) {
        self.0.store(value.to_bits(), Ordering::Release);
    }
}

pub(crate) enum EngineCommand {
    LoadSend(Clip),
    PlaySend(Clip),
    PlayPadAlone(PadSound),
    ReplaySend,
    PlayPreview(Clip),
    PlayVoice { pad: PadSound, looped: bool },
    StopPad(usize),
    SetPadVolume { slot: usize, volume: f32 },
    SetPadMuteMic { slot: usize, mute_mic: bool },
    StopSend,
    StopPreview,
}

pub(crate) struct VecRetire {
    clips: [Option<Clip>; 2],
}

impl VecRetire {
    pub(crate) fn new() -> Self {
        Self {
            clips: [None, None],
        }
    }

    pub(crate) fn push(&mut self, clip: Clip) {
        for slot in &mut self.clips {
            if slot.is_none() {
                *slot = Some(clip);
                return;
            }
        }
        std::mem::forget(clip);
    }

    pub(crate) fn into_clips(self) -> [Option<Clip>; 2] {
        self.clips
    }
}

pub(crate) fn add_fifo(out: &mut [f32], scratch: &mut [f32], fifo: Option<&mut SampleFifo>) {
    let Some(fifo) = fifo else {
        return;
    };
    let len = out.len();
    fifo.pull_into(&mut scratch[..len]);
    for (mixed, sample) in out.iter_mut().zip(&scratch[..len]) {
        *mixed += *sample;
    }
}

pub(crate) fn default_fifo(rate: u32) -> SampleFifo {
    SampleFifo::from_seconds(rate, FIFO_MAX_SECONDS, FIFO_PRIME_SECONDS)
}

pub(crate) fn peak(samples: &[f32]) -> f32 {
    samples
        .iter()
        .map(|sample| sample.abs())
        .fold(0.0, f32::max)
}
