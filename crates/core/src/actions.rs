//! Control-thread actions for clipping, sending, stopping, and pads.

use std::path::PathBuf;
use std::sync::Arc;

use thiserror::Error;

use crate::clip::{clip_from_vec, Clip};
use crate::clip_files::{load_wav, save_wav, timestamped_path, ClipFileError};
use crate::controls::SaveArm;
use crate::delayed::{AskedPlay, AskedPlays, Sound};
use crate::dsp::{normalize, trim_silence};
use crate::engine::{EngineCommandError, EngineHandle};
use crate::loudness::even_out;
use crate::pads::{PadBank, PadError, PadSound, PlayMode};

/// Default grab duration in seconds.
pub const DEFAULT_GRAB_SECONDS: f32 = 5.0;
/// Save-arm timeout in seconds.
pub const SAVE_ARM_SECONDS: f64 = 5.0;
/// Grab hotkey.
pub const KEY_GRAB: &str = "f8";
/// Send/replay hotkey.
pub const KEY_REPEAT: &str = "f7";
/// Stop hotkey.
pub const KEY_STOP: &str = "f9";
/// Save-arm hotkey.
pub const KEY_SAVE: &str = "f6";
/// Slot hotkeys for the eight pads.
pub const SLOT_KEYS: [Option<&str>; 8] = [
    Some("f1"),
    Some("f2"),
    Some("f3"),
    Some("f4"),
    None,
    None,
    None,
    None,
];

/// Events emitted by actions instead of printed text.
#[derive(Debug, Clone, PartialEq)]
pub enum ActionEvent {
    /// No non-silent audio was found.
    NothingHeard {
        /// Seconds searched.
        seconds: f32,
    },
    /// A clip was captured.
    Clipped {
        /// Clip duration in seconds.
        seconds: f32,
        /// Whether it was previewed.
        previewed: bool,
        /// Optional saved copy path.
        path: Option<PathBuf>,
    },
    /// Replay/send started.
    SendingClip,
    /// No clip exists yet.
    NoClipYet,
    /// Players were stopped.
    Stopped,
    /// Save mode was armed.
    SaveArmed,
    /// Save mode was cancelled.
    SaveCancelled,
    /// Clip was saved to a pad.
    SavedToPad {
        /// One-based slot number.
        slot: usize,
        /// Optional saved WAV path.
        path: Option<PathBuf>,
    },
    /// There was no current clip to save.
    NothingToSave,
    /// Pad playback started.
    PlayingPad {
        /// One-based slot number.
        slot: usize,
    },
    /// A pad that was playing was stopped by pressing it again.
    StoppedPad {
        /// One-based slot number.
        slot: usize,
    },
    /// The play was cancelled before it started.
    Cancelled,
    /// The requested pad was empty.
    EmptyPad {
        /// One-based slot number.
        slot: usize,
    },
    /// A slot file failed to load.
    SkippedSlot {
        /// One-based slot number.
        slot: usize,
        /// Error string.
        error: String,
    },
}

/// Errors from action operations.
#[derive(Debug, Error)]
pub enum ActionError {
    /// Pad operation failed.
    #[error("{0}")]
    Pad(#[from] PadError),
    /// Clip file operation failed.
    #[error("{0}")]
    ClipFile(#[from] ClipFileError),
    /// Engine command could not be queued.
    #[error("{0}")]
    Command(#[from] EngineCommandError),
}

/// Control-thread state used by the action API.
pub struct Session {
    /// Engine control handle.
    pub handle: EngineHandle,
    /// Pad slots.
    pub pads: PadBank,
    /// Save-arm state.
    pub arm: SaveArm,
    /// Seconds captured by [`grab`].
    pub seconds: f32,
    /// Optional directory for every captured clip.
    pub clips_dir: Option<PathBuf>,
    /// Optional directory for saved pads.
    pub slots_dir: Option<PathBuf>,
    /// The pad (1-based) the send player last started, or `None` when it last started the clip or
    /// the test tone.
    pub playing_pad: Option<usize>,
    /// Bring each new clip to an even loudness ([crate::loudness]) instead of to a peak level.
    pub even_loudness: bool,
    /// Plays asked for that start a moment later, see [`ask`].
    pub asked: AskedPlays,
}

impl Session {
    /// Creates a session with default action state.
    #[must_use]
    pub fn new(handle: EngineHandle) -> Self {
        Self {
            handle,
            pads: PadBank::new(),
            arm: SaveArm::new(SAVE_ARM_SECONDS),
            seconds: DEFAULT_GRAB_SECONDS,
            clips_dir: None,
            slots_dir: None,
            playing_pad: None,
            even_loudness: false,
            asked: AskedPlays::default(),
        }
    }
}

/// Clips recent history, trims/normalizes it, loads it for sending, and previews it.
pub fn grab(session: &mut Session) -> Result<ActionEvent, ActionError> {
    let wanted = (session.seconds * session.handle.rate() as f32).round() as usize;
    let raw = session.handle.history().last(wanted);
    let trimmed = trim_silence(&raw, session.handle.rate());
    let clip = if trimmed.is_empty() {
        Vec::new()
    } else if session.even_loudness {
        // The same order as for an added file: see [`even_out`].
        even_out(&raw, session.handle.rate())
    } else {
        normalize(&trimmed)
    };
    if clip.is_empty() {
        return Ok(ActionEvent::NothingHeard {
            seconds: session.seconds,
        });
    }

    let clip = clip_from_vec(clip);
    session.handle.load_send_clip(clip.clone())?;
    let previewed = session.handle.preview_enabled();
    if previewed {
        session.handle.play_preview_clip(clip.clone())?;
    }
    let path = save_grab_copy(session, &clip)?;
    Ok(ActionEvent::Clipped {
        seconds: clip.len() as f32 / session.handle.rate() as f32,
        previewed,
        path,
    })
}

/// Stops both the send and preview players.
pub fn stop_all(session: &mut Session) -> Result<ActionEvent, ActionError> {
    session.asked.cancel_all();
    session.handle.stop_all();
    session.playing_pad = None;
    Ok(ActionEvent::Stopped)
}

/// Sends the current clip, stopping any preview first.
pub fn send_last(session: &mut Session) -> Result<ActionEvent, ActionError> {
    if session.handle.current_send_clip().is_empty() {
        return Ok(ActionEvent::NoClipYet);
    }
    session.handle.stop_preview();
    session.handle.replay_send_clip()?;
    session.playing_pad = None;
    Ok(ActionEvent::SendingClip)
}

/// Sends `clip`, which was loaded when the person asked. When another one is loaded by now, that one
/// stays loaded, and its preview plays on.
fn send_asked(session: &mut Session, clip: Clip) -> Result<ActionEvent, ActionError> {
    if Arc::ptr_eq(&clip, &session.handle.current_send_clip()) {
        return send_last(session);
    }
    session.handle.play_send_clip(clip)?;
    session.playing_pad = None;
    Ok(ActionEvent::SendingClip)
}

/// Plays a sound that is neither the clip nor a pad (the test tone), alone. The clip stays loaded.
pub fn play_tone(session: &mut Session, tone: Clip) -> Result<(), ActionError> {
    session.handle.play_send_clip(tone)?;
    session.playing_pad = None;
    Ok(())
}

/// Notes that `sound` was asked for now, to start it with [`play_asked`] a moment later. A stop, a
/// restart of the audio, or clearing the pad or changing its mode before then cancels it.
///
/// `None` when there is nothing to start: audio is stopped, there is no such sound, or this is the
/// second press of a pad that a second press stops. That one is done here, whether the pad sounds or
/// still waits.
pub fn ask(session: &mut Session, sound: Sound) -> Option<AskedPlay> {
    if session.handle.audio_stopped() {
        return None;
    }
    let (mode, clip) = match sound {
        // The clip plays alone, as a pad in this mode does.
        Sound::Clip => (PlayMode::Restart, session.handle.current_send_clip()),
        Sound::Pad(slot) => {
            let pad = session.pads.get(slot).ok()??;
            (pad.mode, Arc::clone(&pad.clip))
        }
    };
    if sound == Sound::Clip && clip.is_empty() {
        return None;
    }
    match (sound, mode) {
        (_, PlayMode::Restart) => session.asked.cancel_all(),
        (Sound::Pad(slot), PlayMode::Stop | PlayMode::Loop) => {
            if session.asked.cancel_pad(slot) {
                return None;
            }
            // One that plays alone cuts this pad before its turn comes, so then this is a start.
            if !session.asked.one_plays_alone() && session.handle.pad_voice_playing(slot) {
                session.handle.stop_pad(slot);
                return None;
            }
        }
        _ => {}
    }
    let alone = mode == PlayMode::Restart;
    Some(session.asked.ask(sound, clip, alone))
}

/// Starts a play from [`ask`] with the sound it was asked for, and before it whatever was asked for
/// earlier and still waits. Does nothing when it was cancelled since, or started along with a later
/// one.
pub fn play_asked(session: &mut Session, asked: AskedPlay) -> Result<ActionEvent, ActionError> {
    let mut result = Ok(ActionEvent::Cancelled);
    for play in session.asked.take_up_to(asked) {
        let event = match play.sound() {
            Sound::Clip => send_asked(session, play.clip),
            Sound::Pad(slot) => start_pad(session, slot, Some(play.clip)),
        };
        // One that fails does not keep the next from starting, and is not hidden by it either.
        if result.is_ok() {
            result = event;
        }
    }
    result
}

/// Toggles save-arm state.
#[must_use]
pub fn toggle_save(session: &mut Session, now: f64) -> ActionEvent {
    if session.arm.toggle(now) {
        ActionEvent::SaveArmed
    } else {
        ActionEvent::SaveCancelled
    }
}

/// Handles a pad key, storing when save is armed and playing otherwise.
pub fn slot_pressed(
    session: &mut Session,
    slot: usize,
    now: f64,
) -> Result<ActionEvent, ActionError> {
    if session.arm.consume(now) {
        save_current_to_pad(session, slot)
    } else {
        play_pad(session, slot)
    }
}

/// Saves the current clip to a pad.
pub fn save_current_to_pad(session: &mut Session, slot: usize) -> Result<ActionEvent, ActionError> {
    let clip = session.handle.current_send_clip();
    if clip.is_empty() {
        return Ok(ActionEvent::NothingToSave);
    }
    session
        .pads
        .store(slot, clip.clone(), format!("Slot {slot}"))?;
    let path = if let Some(dir) = session.slots_dir.as_ref() {
        let path = dir.join(format!("slot{slot}.wav"));
        Some(save_wav(&clip, session.handle.rate(), path)?)
    } else {
        None
    };
    Ok(ActionEvent::SavedToPad { slot, path })
}

/// Plays a pad at its stored volume, the way its [`PlayMode`] says. A pad that stops on a second
/// press, or loops, is stopped when it is already playing.
pub fn play_pad(session: &mut Session, slot: usize) -> Result<ActionEvent, ActionError> {
    start_pad(session, slot, None)
}

/// [`play_pad`], with the sound the pad had when it was pressed if that was a moment ago.
fn start_pad(
    session: &mut Session,
    slot: usize,
    asked: Option<Clip>,
) -> Result<ActionEvent, ActionError> {
    let Some((mode, mut sound)) = session
        .pads
        .get(slot)?
        .map(|pad| (pad.mode, PadSound::from(pad)))
    else {
        return Ok(ActionEvent::EmptyPad { slot });
    };
    if let Some(clip) = asked {
        sound.clip = clip;
    }
    if mode != PlayMode::Restart {
        let toggles = matches!(mode, PlayMode::Stop | PlayMode::Loop);
        if toggles && session.handle.pad_voice_playing(slot) {
            session.handle.stop_pad(slot);
            return Ok(ActionEvent::StoppedPad { slot });
        }
        session
            .handle
            .play_pad_voice(sound, mode == PlayMode::Loop)?;
        return Ok(ActionEvent::PlayingPad { slot });
    }
    session.handle.play_pad_alone(sound)?;
    session.playing_pad = Some(slot);
    Ok(ActionEvent::PlayingPad { slot })
}

/// Changes what a press does to a pad, and stops the pad if it sounds: a running loop would
/// otherwise have no press left to stop it.
pub fn set_pad_mode(session: &mut Session, slot: usize, mode: PlayMode) -> Result<(), ActionError> {
    session.pads.set_mode(slot, mode)?;
    session.asked.cancel_pad(slot);
    session.handle.stop_pad(slot);
    Ok(())
}

/// Empties a pad, and stops it if it sounds.
pub fn clear_pad(session: &mut Session, slot: usize) -> Result<(), ActionError> {
    session.pads.clear(slot)?;
    session.asked.cancel_pad(slot);
    session.handle.stop_pad(slot);
    Ok(())
}

/// Sets a pad's volume, for its next press and for wherever it sounds now. The pad keeps the new
/// volume even when the engine cannot be told.
pub fn set_pad_volume(session: &mut Session, slot: usize, volume: f32) -> Result<(), ActionError> {
    session.pads.set_volume(slot, volume)?;
    if let Some(volume) = session.pads.get(slot)?.map(|pad| pad.volume) {
        session.handle.set_pad_volume(slot, volume)?;
    }
    Ok(())
}

/// Sets whether the mic goes quiet while a pad sounds, also for the pad while it sounds now.
pub fn set_pad_mute_mic(
    session: &mut Session,
    slot: usize,
    mute_mic: bool,
) -> Result<(), ActionError> {
    session.pads.set_mute_mic(slot, mute_mic)?;
    session.handle.set_pad_mute_mic(slot, mute_mic)?;
    Ok(())
}

/// Loads saved slot WAV files from `slots_dir`.
pub fn load_slots(session: &mut Session) -> Vec<ActionEvent> {
    let mut events = Vec::new();
    let Some(dir) = session.slots_dir.clone() else {
        return events;
    };
    for slot in 1..=PadBank::SLOT_COUNT {
        let path = dir.join(format!("slot{slot}.wav"));
        if !path.exists() {
            continue;
        }
        match load_wav(&path, session.handle.rate()) {
            Ok(samples) => {
                let _ = session
                    .pads
                    .store(slot, clip_from_vec(samples), format!("Slot {slot}"));
            }
            Err(error) => events.push(ActionEvent::SkippedSlot {
                slot,
                error: error.to_string(),
            }),
        }
    }
    events
}

fn save_grab_copy(session: &Session, clip: &Clip) -> Result<Option<PathBuf>, ActionError> {
    let Some(dir) = session.clips_dir.as_ref() else {
        return Ok(None);
    };
    let path = timestamped_path(dir)?;
    Ok(Some(save_wav(clip, session.handle.rate(), path)?))
}
