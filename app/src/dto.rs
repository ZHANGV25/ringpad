//! Serializable DTOs for the UI IPC contract.

use std::path::Path;

use ringpad_core::clip::Clip;
use ringpad_core::engine::PeakMeters;
use ringpad_core::pads::{PadBank, PadSlot};
use ringpad_windows::{DeviceDirection, VirtualCable};
use serde::Serialize;

use crate::pads_store::{PadsStore, PlayModeSetting, PAD_COUNT};
use crate::settings::Settings;

/// Device metadata for the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceInfo {
    /// Endpoint id.
    pub id: String,
    /// Friendly name.
    pub name: String,
    /// Direction: output or input.
    pub direction: &'static str,
    /// Whether this is the default endpoint.
    pub is_default: bool,
    /// Virtual cable family.
    pub virtual_cable: Option<&'static str>,
}

/// Audio app metadata for the UI.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioApp {
    /// Process id.
    pub pid: u32,
    /// Executable file name.
    pub exe: String,
    /// Display name.
    pub name: String,
    /// Whether the app session is active.
    pub active: bool,
    /// Current app peak.
    pub peak: f32,
}

/// An app recording from a microphone right now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MicUser {
    /// Process id.
    pub pid: u32,
    /// Executable file name.
    pub exe: String,
    /// Display name.
    pub name: String,
    /// The microphone's name, as Windows lists it.
    pub mic: String,
    /// Whether that microphone is Ringpad's (the virtual cable's recording side).
    pub ringpad: bool,
}

/// Clip metadata for the UI.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipInfo {
    /// Stable clip id.
    pub id: String,
    /// Clip duration in seconds.
    pub seconds: f32,
    /// Waveform peaks.
    pub peaks: Vec<f32>,
    /// Saved path, when present.
    pub saved_path: Option<String>,
}

/// Pad metadata for the UI.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PadInfo {
    /// Zero-based UI slot.
    pub slot: usize,
    /// Pad name.
    pub name: String,
    /// Pad duration.
    pub seconds: f32,
    /// Pad playback volume.
    pub volume: f32,
    /// Pad hotkey.
    pub hotkey: Option<String>,
    /// What a press does: restart, overlap, stop or loop.
    pub mode: PlayModeSetting,
    /// Whether the mic goes quiet while the pad sounds.
    pub mute_mic: bool,
    /// Waveform peaks.
    pub peaks: Vec<f32>,
}

/// Peak meters for the UI.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Meters {
    /// Source peak.
    pub source: f32,
    /// Mic peak.
    pub mic: f32,
    /// Outgoing peak.
    pub outgoing: f32,
}

/// Playback state for the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Playback {
    /// Sending to virtual mic.
    pub sending: bool,
    /// Previewing to headphones.
    pub previewing: bool,
    /// Save-arm is active.
    pub save_armed: bool,
    /// A pad (0-based) being sent, or `None` when the clip is (or nothing is).
    pub pad: Option<usize>,
    /// Every pad sounding now, by zero-based slot. Several can be true when pads overlap.
    pub pads_playing: [bool; PAD_COUNT],
}

/// Talk state for the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TalkState {
    /// Whether the real mic currently reaches the cable.
    pub mic_open: bool,
    /// Game talk keys Ringpad is holding.
    pub holding: Vec<String>,
    /// Windows blocking sentence, when present.
    pub blocked: Option<String>,
}

/// Engine status for the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum EngineStatus {
    /// Audio is starting.
    Starting,
    /// Audio is running.
    Running {
        /// User-visible source label.
        source_label: String,
    },
    /// Audio runs (mic and clips play) but records nothing until the chosen app opens.
    Waiting {
        /// User-visible name of the app it waits for.
        source_label: String,
    },
    /// Audio is stopped.
    Stopped {
        /// Reason shown to the user.
        reason: String,
    },
    /// User setup is required.
    NeedsSetup {
        /// Reason shown to the user.
        reason: String,
    },
}

/// The audio status on its way to the window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ShownStatus {
    /// Goes up with each change. A snapshot can get to the window after the event of a newer
    /// status, and the window keeps the one with the higher number.
    pub number: u64,
    /// What is shown.
    #[serde(flatten)]
    pub status: EngineStatus,
}

/// Settings on their way to the window, numbered as [`crate::readings`] says.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ShownSettings {
    /// Higher on a later reading.
    pub number: u64,
    /// What is shown.
    #[serde(flatten)]
    pub settings: Settings,
}

/// The pads on their way to the window, numbered as [`crate::readings`] says.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ShownPads {
    /// Higher on a later reading.
    pub number: u64,
    /// Pads by zero-based slot.
    pub pads: Vec<Option<PadInfo>>,
}

/// Playback on its way to the window, numbered as [`crate::readings`] says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ShownPlayback {
    /// Higher on a later reading.
    pub number: u64,
    /// What is shown.
    #[serde(flatten)]
    pub playback: Playback,
}

/// The talk state on its way to the window, numbered as [`crate::readings`] says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ShownTalk {
    /// Higher on a later reading.
    pub number: u64,
    /// What is shown.
    #[serde(flatten)]
    pub talk: TalkState,
}

/// Windows' audio devices on their way to the window, numbered as [`crate::readings`] says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ShownDevices {
    /// Higher on a later reading.
    pub number: u64,
    /// Every active device.
    pub devices: Vec<DeviceInfo>,
}

/// The last clip grabbed on its way to the window, numbered as [`crate::readings`] says. `None`
/// before the first.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ShownClip {
    /// Higher on a later reading.
    pub number: u64,
    /// What is shown.
    pub clip: Option<ClipInfo>,
}

/// Snapshot returned at UI startup.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    /// The number of the page that asked, for the changes it sends (`changes::Order`).
    pub page: u64,
    /// App version.
    pub version: &'static str,
    /// Backend name.
    pub backend: &'static str,
    /// Current audio status.
    pub status: ShownStatus,
    /// Current settings.
    pub settings: ShownSettings,
    /// Audio devices.
    pub devices: ShownDevices,
    /// Current clip.
    pub clip: ShownClip,
    /// Pads by zero-based slot.
    pub pads: ShownPads,
    /// Playback state.
    pub playback: ShownPlayback,
    /// Virtual capture-side device hint.
    pub virtual_capture_hint: Option<String>,
    /// Current talk state.
    pub talk: ShownTalk,
}

impl From<ringpad_windows::DeviceInfo> for DeviceInfo {
    fn from(device: ringpad_windows::DeviceInfo) -> Self {
        Self {
            id: device.id,
            name: device.name,
            direction: match device.direction {
                DeviceDirection::Output => "output",
                DeviceDirection::Input => "input",
            },
            is_default: device.is_default,
            virtual_cable: device.virtual_cable.map(virtual_cable_name),
        }
    }
}

impl From<ringpad_windows::AudioApp> for AudioApp {
    fn from(app: ringpad_windows::AudioApp) -> Self {
        Self {
            pid: app.pid,
            exe: app.exe_name,
            name: app.display_name,
            active: app.active,
            peak: app.peak.clamp(0.0, 1.0),
        }
    }
}

impl From<PeakMeters> for Meters {
    fn from(meters: PeakMeters) -> Self {
        Self {
            source: meters.source.clamp(0.0, 1.0),
            mic: meters.mic.clamp(0.0, 1.0),
            outgoing: meters.outgoing.clamp(0.0, 1.0),
        }
    }
}

/// Builds clip info from a clip and optional saved path.
#[must_use]
pub fn clip_info(clip: &Clip, rate: u32, saved_path: Option<&Path>, id_hint: &str) -> ClipInfo {
    let id = match saved_path
        .and_then(|path| path.file_stem())
        .and_then(|stem| stem.to_str())
    {
        Some(id) => id.to_string(),
        None => id_hint.to_string(),
    };
    ClipInfo {
        id,
        seconds: clip.len() as f32 / rate as f32,
        peaks: peaks(clip, 120),
        saved_path: saved_path.map(path_string),
    }
}

/// Builds one pad DTO.
#[must_use]
pub fn pad_info(slot: &PadSlot, rate: u32) -> PadInfo {
    PadInfo {
        slot: slot.number - 1,
        name: slot.name.clone(),
        seconds: slot.clip.len() as f32 / rate as f32,
        volume: slot.volume,
        hotkey: slot.hotkey.clone(),
        mode: slot.mode.into(),
        mute_mic: slot.mute_mic,
        peaks: peaks(&slot.clip, 48),
    }
}

/// Builds the complete zero-based pads array.
#[must_use]
pub fn pads_info(bank: &PadBank, _metadata: &PadsStore, rate: u32) -> Vec<Option<PadInfo>> {
    (1..=PAD_COUNT)
        .map(|slot| match bank.get(slot) {
            Ok(Some(pad)) => Some(pad_info(pad, rate)),
            _ => None,
        })
        .collect()
}

/// Computes bucket peak values in 0..=1.
#[must_use]
pub fn peaks(samples: &[f32], n: usize) -> Vec<f32> {
    if n == 0 {
        return Vec::new();
    }
    if samples.is_empty() {
        return vec![0.0; n];
    }
    (0..n)
        .map(|bucket| {
            let start = bucket * samples.len() / n;
            let end = ((bucket + 1) * samples.len() / n)
                .max(start + 1)
                .min(samples.len());
            samples[start..end]
                .iter()
                .map(|sample| sample.abs().clamp(0.0, 1.0))
                .fold(0.0, f32::max)
        })
        .collect()
}

fn virtual_cable_name(cable: VirtualCable) -> &'static str {
    match cable {
        VirtualCable::VbCable => "vbcable",
        VirtualCable::Voicemod => "voicemod",
        VirtualCable::VoiceMeeter => "voicemeeter",
        VirtualCable::Other => "other",
    }
}

fn path_string(path: &Path) -> String {
    path.to_string_lossy().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ringpad_core::clip::clip_from_vec;

    #[test]
    fn peaks_are_bucket_maxima() {
        assert_eq!(peaks(&[0.1, -0.7, 0.2, 0.9], 2), vec![0.7, 0.9]);
        assert_eq!(peaks(&[], 3), vec![0.0, 0.0, 0.0]);
    }

    #[test]
    fn clip_info_uses_file_stem_id() {
        let clip = clip_from_vec(vec![0.0; 48_000]);
        let info = clip_info(&clip, 48_000, Some(Path::new("clip-1.wav")), "fallback");
        assert_eq!(info.id, "clip-1");
        assert_eq!(info.seconds, 1.0);
        assert_eq!(info.peaks.len(), 120);
    }

    #[test]
    fn a_pad_tells_the_ui_whether_it_mutes_the_mic() {
        let mut bank = PadBank::new();
        bank.store(2, clip_from_vec(vec![0.1; 8]), "x")
            .expect("store");
        let sent = |bank: &PadBank| {
            let pads = pads_info(bank, &PadsStore::default(), 48_000);
            serde_json::to_value(&pads).expect("json")[1]["muteMic"].clone()
        };
        assert_eq!(sent(&bank), false);
        bank.set_mute_mic(2, true).expect("mute");
        assert_eq!(sent(&bank), true);
    }

    #[test]
    fn device_conversion_uses_contract_names() {
        let dto = DeviceInfo::from(ringpad_windows::DeviceInfo {
            id: "id".to_string(),
            name: "Cable Input".to_string(),
            direction: DeviceDirection::Output,
            is_default: true,
            virtual_cable: Some(VirtualCable::VbCable),
        });
        assert_eq!(dto.direction, "output");
        assert_eq!(dto.virtual_cable, Some("vbcable"));
    }

    #[test]
    fn a_shown_status_has_its_number_next_to_what_it_says() {
        let shown = ShownStatus {
            number: 3,
            status: EngineStatus::Running {
                source_label: "Discord".to_string(),
            },
        };
        assert_eq!(
            serde_json::to_value(&shown).expect("json"),
            serde_json::json!({ "number": 3, "kind": "running", "sourceLabel": "Discord" })
        );
    }

    #[test]
    fn shown_settings_pads_and_playback_have_their_number_next_to_them() {
        let json = |value: serde_json::Value, key: &str| value[key].clone();
        let settings = ShownSettings {
            number: 4,
            settings: Settings::default(),
        };
        let settings = serde_json::to_value(&settings).expect("json");
        assert_eq!(json(settings.clone(), "number"), 4);
        assert_eq!(json(settings, "grabSeconds"), 5.0);
        let pads = ShownPads {
            number: 5,
            pads: vec![None; PAD_COUNT],
        };
        let pads = serde_json::to_value(&pads).expect("json");
        assert_eq!(json(pads.clone(), "number"), 5);
        assert_eq!(json(pads, "pads").as_array().map(Vec::len), Some(PAD_COUNT));
        let playback = ShownPlayback {
            number: 6,
            playback: Playback {
                sending: true,
                previewing: false,
                save_armed: false,
                pad: Some(2),
                pads_playing: [false; PAD_COUNT],
            },
        };
        let playback = serde_json::to_value(playback).expect("json");
        assert_eq!(json(playback.clone(), "number"), 6);
        assert_eq!(json(playback.clone(), "sending"), true);
        assert_eq!(json(playback, "pad"), 2);
    }

    #[test]
    fn the_shown_talk_state_has_its_number_next_to_it() {
        let talk = ShownTalk {
            number: 7,
            talk: TalkState {
                mic_open: false,
                holding: vec!["v".to_string()],
                blocked: None,
            },
        };
        assert_eq!(
            serde_json::to_value(talk).expect("json"),
            serde_json::json!({ "number": 7, "micOpen": false, "holding": ["v"], "blocked": null })
        );
    }

    #[test]
    fn the_shown_devices_have_their_number_next_to_them() {
        let devices = ShownDevices {
            number: 10,
            devices: vec![DeviceInfo {
                id: "speakers".to_string(),
                name: "Speakers".to_string(),
                direction: "output",
                is_default: true,
                virtual_cable: None,
            }],
        };
        assert_eq!(
            serde_json::to_value(devices).expect("json"),
            serde_json::json!({
                "number": 10,
                "devices": [{
                    "id": "speakers",
                    "name": "Speakers",
                    "direction": "output",
                    "isDefault": true,
                    "virtualCable": null
                }]
            })
        );
    }

    #[test]
    fn the_shown_clip_has_its_number_next_to_it_also_before_the_first() {
        let none = ShownClip {
            number: 8,
            clip: None,
        };
        assert_eq!(
            serde_json::to_value(none).expect("json"),
            serde_json::json!({ "number": 8, "clip": null })
        );
        let clip = ShownClip {
            number: 9,
            clip: Some(ClipInfo {
                id: "clip-1".to_string(),
                seconds: 2.0,
                peaks: vec![0.5],
                saved_path: None,
            }),
        };
        assert_eq!(
            serde_json::to_value(clip).expect("json"),
            serde_json::json!({
                "number": 9,
                "clip": { "id": "clip-1", "seconds": 2.0, "peaks": [0.5], "savedPath": null }
            })
        );
    }
}
