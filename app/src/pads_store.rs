//! Pad metadata persistence.

use std::fs;
use std::io::Write;
use std::path::Path;

use ringpad_core::pads::{PadBank, PlayMode};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Number of pad slots in Ringpad.
pub const PAD_COUNT: usize = 8;

/// Default pad hotkeys, indexed by zero-based UI slot.
pub const DEFAULT_PAD_HOTKEYS: [Option<&str>; PAD_COUNT] = [
    Some("f1"),
    Some("f2"),
    Some("f3"),
    Some("f4"),
    None,
    None,
    None,
    None,
];

/// What a press does to a pad's sound, as saved and as the UI names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PlayModeSetting {
    /// Plays alone and starts over when pressed again. What every pad did before modes existed.
    #[default]
    Restart,
    /// Plays over other sounds; pressing again adds another copy.
    Overlap,
    /// Plays over other sounds; pressing again stops it.
    Stop,
    /// Plays over other sounds and repeats until pressed again.
    Loop,
}

impl From<PlayModeSetting> for PlayMode {
    fn from(value: PlayModeSetting) -> Self {
        match value {
            PlayModeSetting::Restart => Self::Restart,
            PlayModeSetting::Overlap => Self::Overlap,
            PlayModeSetting::Stop => Self::Stop,
            PlayModeSetting::Loop => Self::Loop,
        }
    }
}

impl From<PlayMode> for PlayModeSetting {
    fn from(value: PlayMode) -> Self {
        match value {
            PlayMode::Restart => Self::Restart,
            PlayMode::Overlap => Self::Overlap,
            PlayMode::Stop => Self::Stop,
            PlayMode::Loop => Self::Loop,
        }
    }
}

/// Persisted metadata for one one-based pad slot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PadMetadata {
    /// One-based slot number.
    pub slot: usize,
    /// User-visible pad name.
    pub name: String,
    /// Playback volume.
    pub volume: f32,
    /// Optional hotkey name.
    pub hotkey: Option<String>,
    /// What a press does. Files saved before play modes existed have no such field and load as
    /// `restart`, which is how every pad played then.
    #[serde(default)]
    pub play_mode: PlayModeSetting,
    /// Whether the mic goes quiet while the pad sounds. Off in files saved before it existed.
    #[serde(default)]
    pub mute_mic: bool,
    /// Whether the person typed the name. Unset in files saved before it existed, and on a pad
    /// nobody named, see [`PadMetadata::has_typed_name`]. A flag and not a list of origins: an
    /// older Ringpad drops a field it does not know, but a value it does not know would cost it
    /// the whole board.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_typed: Option<bool>,
}

impl PadMetadata {
    /// Whether the name is the person's own, so a new sound must leave it alone. When the file does
    /// not say, every name but the pad's own "Pad N" counts as typed.
    fn has_typed_name(&self) -> bool {
        self.name_typed
            .unwrap_or_else(|| self.name != own_name(self.slot))
    }
}

/// Metadata for all pads.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PadsStore {
    /// Slot metadata.
    pub pads: Vec<PadMetadata>,
}

/// Pad metadata persistence error.
#[derive(Debug, Error)]
pub enum PadsStoreError {
    /// Filesystem error.
    #[error("{0}")]
    Io(#[from] std::io::Error),
    /// JSON error.
    #[error("{0}")]
    Json(#[from] serde_json::Error),
}

impl Default for PadsStore {
    fn default() -> Self {
        Self {
            pads: (1..=PAD_COUNT).map(default_metadata).collect(),
        }
    }
}

impl PadsStore {
    /// Loads pad metadata, returning defaults when the file is missing or invalid.
    pub fn load(path: &Path) -> Result<Self, PadsStoreError> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(error.into()),
        };
        let mut store = serde_json::from_slice::<Self>(&bytes).unwrap_or_default();
        store.normalize();
        Ok(store)
    }

    /// Saves pad metadata atomically.
    pub fn save(&self, path: &Path) -> Result<(), PadsStoreError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
        let mut file = fs::File::create(&tmp)?;
        file.write_all(&serde_json::to_vec_pretty(self)?)?;
        file.sync_all()?;
        replace_file(&tmp, path)?;
        Ok(())
    }

    /// Returns metadata for a one-based slot.
    #[cfg(test)]
    #[must_use]
    pub fn get(&self, slot: usize) -> Option<&PadMetadata> {
        self.pads.iter().find(|pad| pad.slot == slot)
    }

    /// Returns mutable metadata for a one-based slot.
    pub fn get_mut(&mut self, slot: usize) -> Option<&mut PadMetadata> {
        self.pads.iter_mut().find(|pad| pad.slot == slot)
    }

    /// Applies persisted metadata to filled core pad slots.
    pub fn apply_to_bank(&self, bank: &mut PadBank) {
        for metadata in &self.pads {
            let _ = bank.rename(metadata.slot, metadata.name.clone());
            let _ = bank.set_volume(metadata.slot, metadata.volume);
            let _ = bank.set_hotkey(metadata.slot, metadata.hotkey.clone());
            let _ = bank.set_mode(metadata.slot, metadata.play_mode.into());
            let _ = bank.set_mute_mic(metadata.slot, metadata.mute_mic);
        }
    }

    /// Updates metadata for a pad that got a new sound, with the name that sound brings. A name the
    /// person typed stays.
    pub fn set_filled_defaults(&mut self, slot: usize, name: &str) {
        if let Some(metadata) = self.get_mut(slot) {
            if !metadata.has_typed_name() {
                metadata.name = clean_name(name, slot);
                metadata.name_typed = Some(false);
            }
            metadata.volume = metadata.volume.clamp(0.0, 1.0);
        }
    }

    /// Gives a pad the name the person typed. Nothing, or "Pad N", gives the name back: the next
    /// sound brings its own again.
    pub fn set_typed_name(&mut self, slot: usize, name: &str) {
        if let Some(metadata) = self.get_mut(slot) {
            let name = clean_name(name, slot);
            if name != metadata.name {
                metadata.name_typed = Some(name != own_name(slot));
                metadata.name = name;
            }
        }
    }

    /// Clears metadata back to defaults for a one-based slot.
    pub fn reset_slot(&mut self, slot: usize) {
        if let Some(metadata) = self.get_mut(slot) {
            *metadata = default_metadata(slot);
        }
    }

    fn normalize(&mut self) {
        let mut pads = Vec::with_capacity(PAD_COUNT);
        for slot in 1..=PAD_COUNT {
            let mut metadata = match self.pads.iter().find(|pad| pad.slot == slot).cloned() {
                Some(metadata) => metadata,
                None => default_metadata(slot),
            };
            metadata.name = clean_name(&metadata.name, slot);
            metadata.volume = metadata.volume.clamp(0.0, 1.0);
            pads.push(metadata);
        }
        self.pads = pads;
    }
}

fn default_metadata(slot: usize) -> PadMetadata {
    PadMetadata {
        slot,
        name: own_name(slot),
        volume: 1.0,
        hotkey: DEFAULT_PAD_HOTKEYS[slot - 1].map(str::to_string),
        play_mode: PlayModeSetting::default(),
        mute_mic: false,
        name_typed: None,
    }
}

/// What a pad is called when neither its sound nor the person names it.
fn own_name(slot: usize) -> String {
    format!("Pad {slot}")
}

fn clean_name(name: &str, slot: usize) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        own_name(slot)
    } else {
        trimmed.to_string()
    }
}

fn replace_file(tmp: &Path, path: &Path) -> Result<(), std::io::Error> {
    match fs::rename(tmp, path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            fs::remove_file(path)?;
            fs::rename(tmp, path)
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ringpad_core::clip::clip_from_vec;

    #[test]
    fn defaults_match_ui_hotkeys() {
        let store = PadsStore::default();
        assert_eq!(
            store.get(1).and_then(|pad| pad.hotkey.as_deref()),
            Some("f1")
        );
        assert_eq!(
            store.get(4).and_then(|pad| pad.hotkey.as_deref()),
            Some("f4")
        );
        assert_eq!(store.get(5).and_then(|pad| pad.hotkey.as_deref()), None);
    }

    #[test]
    fn round_trips() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("pads.json");
        let mut store = PadsStore::default();
        store.get_mut(3).expect("slot").name = "Nice".to_string();
        store.save(&path).expect("save");
        assert_eq!(PadsStore::load(&path).expect("load"), store);
    }

    #[test]
    fn applies_metadata_to_filled_pads_only() {
        let mut bank = PadBank::new();
        bank.store(2, clip_from_vec(vec![0.1, 0.2]), "Old")
            .expect("store");
        let mut store = PadsStore::default();
        let metadata = store.get_mut(2).expect("slot");
        metadata.name = "New".to_string();
        metadata.volume = 0.4;
        metadata.hotkey = Some("f8".to_string());
        store.apply_to_bank(&mut bank);
        let pad = bank.get(2).expect("bounds").expect("filled");
        assert_eq!(pad.name, "New");
        assert_eq!(pad.volume, 0.4);
        assert_eq!(pad.hotkey.as_deref(), Some("f8"));
    }

    /// A pads.json exactly as version 0.1.2 wrote it: no play modes.
    const PADS_JSON_0_1_2: &str = r#"{
  "pads": [
    { "slot": 1, "name": "gg", "volume": 0.8, "hotkey": "f1" },
    { "slot": 2, "name": "Airhorn", "volume": 1.0, "hotkey": "f2" },
    { "slot": 3, "name": "Pad 3", "volume": 1.0, "hotkey": "f3" },
    { "slot": 4, "name": "Pad 4", "volume": 1.0, "hotkey": "f4" },
    { "slot": 5, "name": "Clutch", "volume": 0.35, "hotkey": "mouse4" },
    { "slot": 6, "name": "Pad 6", "volume": 1.0, "hotkey": null },
    { "slot": 7, "name": "Pad 7", "volume": 1.0, "hotkey": null },
    { "slot": 8, "name": "Pad 8", "volume": 1.0, "hotkey": null }
  ]
}"#;

    #[test]
    fn a_board_saved_before_play_modes_loads_unchanged_and_plays_as_it_did() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("pads.json");
        std::fs::write(&path, PADS_JSON_0_1_2).expect("write");
        let store = PadsStore::load(&path).expect("load");

        let names: Vec<&str> = store.pads.iter().map(|pad| pad.name.as_str()).collect();
        assert_eq!(
            names,
            ["gg", "Airhorn", "Pad 3", "Pad 4", "Clutch", "Pad 6", "Pad 7", "Pad 8"]
        );
        let clutch = store.get(5).expect("slot");
        assert_eq!(clutch.volume, 0.35);
        assert_eq!(clutch.hotkey.as_deref(), Some("mouse4"));
        assert_eq!(store.get(1).expect("slot").volume, 0.8);
        assert!(store
            .pads
            .iter()
            .all(|pad| pad.play_mode == PlayModeSetting::Restart && !pad.mute_mic));

        let mut bank = PadBank::new();
        bank.store(5, clip_from_vec(vec![0.1; 8]), "x")
            .expect("store");
        store.apply_to_bank(&mut bank);
        let pad = bank.get(5).expect("bounds").expect("filled");
        assert_eq!(pad.mode, PlayMode::Restart);
        assert_eq!(pad.name, "Clutch");
    }

    /// A pads.json exactly as version 0.2.0 wrote it: play modes, but no mic setting.
    const PADS_JSON_0_2_0: &str = r#"{
  "pads": [
    { "slot": 1, "name": "gg", "volume": 0.8, "hotkey": "f1", "playMode": "loop" },
    { "slot": 2, "name": "Airhorn", "volume": 1.0, "hotkey": "f2", "playMode": "overlap" },
    { "slot": 3, "name": "Pad 3", "volume": 1.0, "hotkey": "f3", "playMode": "stop" },
    { "slot": 4, "name": "Pad 4", "volume": 1.0, "hotkey": "f4", "playMode": "restart" },
    { "slot": 5, "name": "Clutch", "volume": 0.35, "hotkey": "mouse4", "playMode": "restart" },
    { "slot": 6, "name": "Pad 6", "volume": 1.0, "hotkey": null, "playMode": "restart" },
    { "slot": 7, "name": "Pad 7", "volume": 1.0, "hotkey": null, "playMode": "restart" },
    { "slot": 8, "name": "Pad 8", "volume": 1.0, "hotkey": null, "playMode": "restart" }
  ]
}"#;

    #[test]
    fn a_board_saved_before_the_mic_setting_loads_unchanged_with_it_off() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("pads.json");
        std::fs::write(&path, PADS_JSON_0_2_0).expect("write");
        let store = PadsStore::load(&path).expect("load");

        // Saved again, the file holds what it held before, and the new setting beside it.
        store.save(&path).expect("save");
        let before: serde_json::Value = serde_json::from_str(PADS_JSON_0_2_0).expect("json");
        let after: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("json");
        for slot in 0..PAD_COUNT {
            let (before, after) = (&before["pads"][slot], &after["pads"][slot]);
            for key in ["slot", "name", "hotkey", "playMode"] {
                assert_eq!(before[key], after[key], "pad {slot}: {key}");
            }
            let volume = |pad: &serde_json::Value| pad["volume"].as_f64().expect("volume");
            assert!((volume(before) - volume(after)).abs() < 1e-6);
            assert_eq!(after["muteMic"], false);
        }
    }

    #[test]
    fn the_mic_setting_is_saved_reaches_the_pad_and_goes_with_a_cleared_one() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("pads.json");
        let mut store = PadsStore::default();
        store.get_mut(3).expect("slot").mute_mic = true;
        store.save(&path).expect("save");
        let mut store = PadsStore::load(&path).expect("load");

        let mut bank = PadBank::new();
        for slot in [2, 3] {
            bank.store(slot, clip_from_vec(vec![0.1; 8]), "x")
                .expect("store");
        }
        store.apply_to_bank(&mut bank);
        let muted = |slot| bank.get(slot).expect("bounds").expect("filled").mute_mic;
        assert!(!muted(2));
        assert!(muted(3));

        store.reset_slot(3);
        assert!(!store.get(3).expect("slot").mute_mic);
    }

    #[test]
    fn play_modes_are_saved_by_their_ui_names() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("pads.json");
        let mut store = PadsStore::default();
        store.get_mut(1).expect("slot").play_mode = PlayModeSetting::Overlap;
        store.get_mut(2).expect("slot").play_mode = PlayModeSetting::Stop;
        store.get_mut(3).expect("slot").play_mode = PlayModeSetting::Loop;
        store.save(&path).expect("save");
        let text = std::fs::read_to_string(&path).expect("read");
        for name in ["\"restart\"", "\"overlap\"", "\"stop\"", "\"loop\""] {
            assert!(text.contains(name), "{name} missing from {text}");
        }
        assert_eq!(PadsStore::load(&path).expect("load"), store);

        let mut bank = PadBank::new();
        bank.store(3, clip_from_vec(vec![0.1; 8]), "x")
            .expect("store");
        store.apply_to_bank(&mut bank);
        assert_eq!(
            bank.get(3).expect("bounds").expect("filled").mode,
            PlayMode::Loop
        );
    }
    #[test]
    fn an_old_file_does_not_say_who_named_a_pad_so_only_pad_n_counts_as_automatic() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("pads.json");
        for file in [PADS_JSON_0_1_2, PADS_JSON_0_2_0] {
            std::fs::write(&path, file).expect("write");
            let mut store = PadsStore::load(&path).expect("load");
            for slot in [2, 3] {
                store.set_filled_defaults(slot, "horn");
            }
            assert_eq!(store.get(2).expect("slot").name, "Airhorn");
            assert_eq!(store.get(3).expect("slot").name, "horn");

            // A cleared pad has nothing of the person's left.
            store.reset_slot(2);
            store.set_filled_defaults(2, "horn");
            assert_eq!(store.get(2).expect("slot").name, "horn");
        }
    }
}
