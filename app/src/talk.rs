//! App-side talk controller and crash-marker handling.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use ringpad_core::talk::{Talk, TalkConfig};
use ringpad_windows::KeyOutput;

use crate::dto::TalkState;
use crate::settings::Settings;

const CRASH_MARKER: &str = "talk-held.json";

/// Coordinates core talk state, key output, and the persisted crash marker.
pub struct TalkController {
    talk: Talk,
    /// The key the person talks with. Kept in here, so a press is matched and applied without a
    /// change of the settings in between.
    talk_key: Option<String>,
    /// Whether Windows showed the talk key as down since it was last pressed.
    seen_down: bool,
    output: Box<dyn KeyOutput>,
    game_keys: Vec<String>,
    talk_only_app: Option<String>,
    data_dir: PathBuf,
    blocked: Option<String>,
    last_sent: TalkState,
    test_until: Option<f64>,
    /// The mic switch every engine shares. Moved in here and nowhere else, while whoever changed
    /// the talk state still has the controller to itself, so it always ends where the state did.
    mic_gate: Arc<AtomicBool>,
}

impl TalkController {
    /// Creates a talk controller from settings and a key output implementation. `mic_gate` is the
    /// mic switch it moves from now on.
    #[must_use]
    pub fn new(
        settings: Settings,
        output: Box<dyn KeyOutput>,
        data_dir: PathBuf,
        mic_gate: Arc<AtomicBool>,
    ) -> Self {
        let talk = Talk::new(config_from_settings(&settings));
        let mut controller = Self {
            talk,
            talk_key: talk_key(&settings),
            seen_down: false,
            output,
            game_keys: settings.game_talk_keys.clone(),
            talk_only_app: settings.talk_only_app.clone(),
            data_dir,
            blocked: None,
            last_sent: TalkState {
                mic_open: true,
                holding: Vec::new(),
                blocked: None,
            },
            test_until: None,
            mic_gate,
        };
        let _ = controller.changed();
        controller
    }

    /// Applies new settings and returns a changed talk event, when any.
    pub fn apply_settings(&mut self, settings: &Settings) -> Option<TalkState> {
        self.talk.set_config(config_from_settings(settings));
        let talk_key = talk_key(settings);
        if talk_key != self.talk_key {
            self.talk.rest();
            self.talk_key = talk_key;
        }
        self.game_keys.clone_from(&settings.game_talk_keys);
        self.talk_only_app.clone_from(&settings.talk_only_app);
        self.changed()
    }

    /// Whether the person talks with this key.
    #[must_use]
    pub fn is_talk_key(&self, key: &str) -> bool {
        let talk_key = self.talk_key.as_deref();
        talk_key.is_some_and(|talk_key| talk_key.eq_ignore_ascii_case(key))
    }

    /// Applies a Ringpad talk-key edge.
    pub fn on_talk_key(&mut self, down: bool) -> Option<TalkState> {
        self.seen_down = false;
        self.talk.talk_key(down);
        self.changed()
    }

    /// Stops talk state and releases all held keys.
    pub fn stop(&mut self) -> Option<TalkState> {
        self.talk.stop();
        self.output.release_all();
        self.set_blocked(None);
        self.write_marker();
        self.changed()
    }

    /// Records a clip or pad start and syncs game talk keys immediately.
    pub fn before_clip(&mut self, now: f64) -> (Duration, Option<TalkState>) {
        let allowed = self.keys_allowed();
        let wait = self.talk.clip_requested(now, allowed);
        let changed = self.sync(now, false, allowed);
        (Duration::from_secs_f64(wait), changed)
    }

    /// Ticks the talk controller.
    pub fn tick(&mut self, now: f64, sending: bool) -> Option<TalkState> {
        self.notice_lost_release();
        if self.test_until.is_some_and(|until| now < until) {
            return self.changed();
        }
        self.test_until = None;
        let allowed = self.keys_allowed();
        self.sync(now, sending, allowed)
    }

    /// Starts a two-second test hold.
    pub fn start_test(&mut self, now: f64) -> Result<Option<TalkState>, String> {
        if let Err(error) = self.output.hold(&self.game_keys) {
            self.log_blocked(&error.to_string());
            return Err(error.to_string());
        }
        self.test_until = Some(now + 2.0);
        self.set_blocked(None);
        self.write_marker();
        Ok(self.changed())
    }

    /// Ends a test hold.
    pub fn finish_test(&mut self) -> Option<TalkState> {
        self.test_until = None;
        self.output.release_all();
        self.write_marker();
        self.changed()
    }

    /// Releases all held game talk keys.
    pub fn release_all(&mut self) {
        self.output.release_all();
        self.write_marker();
    }

    /// Returns true when the key was recently sent by Ringpad.
    #[must_use]
    pub fn recently_sent(&self, key: &str) -> bool {
        self.output.recently_sent(key)
    }

    /// Returns the current UI state.
    #[must_use]
    pub fn snapshot(&self) -> TalkState {
        TalkState {
            mic_open: self.talk.mic_open(),
            holding: self.output.holding(),
            blocked: self.blocked.clone(),
        }
    }

    /// The state now, for a window that asks for it. It can differ from what the last change said,
    /// so a change from here is told even when it goes back to that.
    pub fn told(&mut self) -> TalkState {
        let state = self.snapshot();
        self.last_sent = state.clone();
        state
    }

    /// Lets go of a held talk key once Windows no longer shows it as down. Its release never gets
    /// here when the PC is locked, or an administrator's window is in front, as the person lets go.
    /// Only a key that Windows did show as down counts: another program can keep one to itself. And
    /// not one Ringpad presses for the game too: its own release looks like the person's. While the
    /// keyboard is elsewhere neither matters: nobody talks with a key then.
    ///
    /// A key Ringpad presses too says nothing while an administrator's window is in front: Windows
    /// drops Ringpad's release until that window goes, and shows Ringpad neither the person's
    /// release nor a new press. A mic left open is the worse mistake, so that ends push-to-talk.
    fn notice_lost_release(&mut self) {
        if !self.talk.key_down() {
            return;
        }
        let Some(key) = self.talk_key.as_deref() else {
            return;
        };
        let up = if self.output.away() {
            true
        } else if self.output.recently_sent(key) {
            self.seen_down = false;
            self.output.guarded()
        } else {
            match self.output.is_down(key) {
                Some(true) => {
                    self.seen_down = true;
                    false
                }
                Some(false) => self.seen_down,
                None => false,
            }
        };
        if up {
            log::info!("the talk key went up unseen");
            ringpad_windows::hotkeys::forget_key(key);
            self.talk.talk_key(false);
        }
    }

    fn sync(&mut self, now: f64, sending: bool, keys_allowed: bool) -> Option<TalkState> {
        if self.talk.want_keys(now, sending, keys_allowed) && !self.output.away() {
            let held = self.output.hold(&self.game_keys);
            self.set_blocked(held.err().map(|error| error.to_string()));
        } else {
            self.output.release_all();
            self.set_blocked(None);
        }
        self.write_marker();
        self.changed()
    }

    /// Sets or clears `blocked`, and logs each change so a bug report shows when it happened.
    fn set_blocked(&mut self, blocked: Option<String>) {
        if blocked == self.blocked {
            return;
        }
        match &blocked {
            Some(reason) => self.log_blocked(reason),
            None => log::info!("talk key {} no longer blocked", self.game_keys.join(" + ")),
        }
        self.blocked = blocked;
    }

    /// Names the talk key from the settings and the app in front, never a key that was typed.
    fn log_blocked(&self, reason: &str) {
        let keys = self.game_keys.join(" + ");
        let app = ringpad_windows::talk_keys::foreground_exe();
        let app = app.as_deref().unwrap_or("an unknown app");
        log::warn!("talk key {keys} blocked, with {app} in front: {reason}");
    }

    fn keys_allowed(&self) -> bool {
        let Some(only_app) = self.talk_only_app.as_deref() else {
            return true;
        };
        ringpad_windows::talk_keys::foreground_exe()
            .is_some_and(|exe| exe.eq_ignore_ascii_case(only_app))
    }

    /// Moves the mic switch to where the talk state is now. Returns the state when the window has
    /// not been told of it yet.
    fn changed(&mut self) -> Option<TalkState> {
        let state = self.snapshot();
        self.mic_gate.store(state.mic_open, Ordering::Release);
        if state == self.last_sent {
            None
        } else {
            self.last_sent = state.clone();
            Some(state)
        }
    }

    fn write_marker(&self) {
        let holding = self.output.holding();
        let path = marker_path(&self.data_dir);
        if holding.is_empty() {
            let _ = fs::remove_file(path);
            return;
        }
        if let Err(error) = fs::create_dir_all(&self.data_dir) {
            log::warn!("talk marker directory failed: {error}");
            return;
        }
        match serde_json::to_vec(&holding) {
            Ok(bytes) => {
                if let Err(error) = fs::write(path, bytes) {
                    log::warn!("talk marker write failed: {error}");
                }
            }
            Err(error) => log::warn!("talk marker serialize failed: {error}"),
        }
    }
}

/// The key the person talks with, spelled as Ringpad names the keys it sees.
fn talk_key(settings: &Settings) -> Option<String> {
    let key = settings.hotkeys.talk.as_deref();
    key.map(str::to_ascii_lowercase)
}

/// Releases keys from a previous crashed run and removes its marker.
pub fn release_crash_marker(data_dir: &Path) {
    let path = marker_path(data_dir);
    let keys = fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Vec<String>>(&bytes).ok());
    if let Some(keys) = keys {
        ringpad_windows::talk_keys::release_keys(&keys);
    }
    let _ = fs::remove_file(path);
}

fn config_from_settings(settings: &Settings) -> TalkConfig {
    TalkConfig {
        mic_mode: settings.mic_mode.into(),
        press_mode: settings.press_talk_keys.into(),
        lead_seconds: f64::from(settings.talk_lead_ms) / 1000.0,
        tail_seconds: f64::from(settings.talk_tail_ms) / 1000.0,
    }
}

fn marker_path(data_dir: &Path) -> PathBuf {
    data_dir.join(CRASH_MARKER)
}

#[cfg(test)]
pub(crate) mod test_support {
    use ringpad_windows::{KeyOutput, TalkKeyError};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    pub(crate) struct FakeState {
        pub(crate) held: Vec<String>,
        /// What the person holds down, as Windows shows it.
        pub(crate) down: Vec<String>,
        /// The PC is locked.
        pub(crate) away: bool,
        /// An administrator's window is in front: Windows drops what Ringpad presses or lets go.
        pub(crate) guarded: bool,
        pub(crate) fail: Option<String>,
    }

    /// Holds keys in memory only: nothing is pressed.
    #[derive(Default)]
    pub(crate) struct FakeOutput(pub(crate) Arc<Mutex<FakeState>>);

    impl KeyOutput for FakeOutput {
        fn hold(&mut self, keys: &[String]) -> Result<(), TalkKeyError> {
            let mut state = self
                .0
                .lock()
                .map_err(|error| TalkKeyError::Blocked(format!("fake lock failed: {error}")))?;
            if let Some(message) = state.fail.clone() {
                return Err(TalkKeyError::Blocked(message));
            }
            state.held = keys.to_vec();
            Ok(())
        }

        fn release_all(&mut self) {
            if let Ok(mut state) = self.0.lock() {
                // As the real one does: the keys stay held until that window goes.
                if !state.guarded {
                    state.held.clear();
                }
            }
        }

        fn holding(&self) -> Vec<String> {
            self.0
                .lock()
                .map(|state| state.held.clone())
                .unwrap_or_default()
        }

        fn recently_sent(&self, key: &str) -> bool {
            self.0
                .lock()
                .is_ok_and(|state| state.held.iter().any(|held| held == key))
        }

        fn is_down(&self, key: &str) -> Option<bool> {
            let state = self.0.lock().ok()?;
            Some(state.down.iter().any(|down| down == key))
        }

        fn away(&self) -> bool {
            self.0.lock().is_ok_and(|state| state.away)
        }

        fn guarded(&self) -> bool {
            self.0.lock().is_ok_and(|state| state.guarded)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{FakeOutput, FakeState};
    use super::*;
    use crate::settings::{MicModeSetting, PressTalkKeysSetting};
    use std::sync::{Arc, Mutex};

    /// Collects what the current test logs. Each test runs on a thread of its own.
    mod logged {
        use std::cell::RefCell;
        use std::sync::Once;

        thread_local!(static LINES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) });
        static LOGGER: Logger = Logger;
        static SET: Once = Once::new();

        struct Logger;

        impl log::Log for Logger {
            fn enabled(&self, _metadata: &log::Metadata<'_>) -> bool {
                true
            }

            fn log(&self, record: &log::Record<'_>) {
                let line = format!("{} {}", record.level(), record.args());
                LINES.with_borrow_mut(|lines| lines.push(line));
            }

            fn flush(&self) {}
        }

        pub fn start() {
            SET.call_once(|| {
                log::set_logger(&LOGGER).expect("one logger");
                log::set_max_level(log::LevelFilter::Info);
            });
            LINES.with_borrow_mut(Vec::clear);
        }

        pub fn lines() -> Vec<String> {
            LINES.with_borrow(Clone::clone)
        }
    }

    fn controller(
        settings: Settings,
    ) -> (TalkController, Arc<Mutex<FakeState>>, tempfile::TempDir) {
        let fake = Arc::new(Mutex::new(FakeState::default()));
        let dir = tempfile::tempdir().expect("tempdir");
        (
            TalkController::new(
                settings,
                Box::new(FakeOutput(Arc::clone(&fake))),
                dir.path().to_path_buf(),
                Arc::new(AtomicBool::new(true)),
            ),
            fake,
            dir,
        )
    }

    fn talks_with_f11(mic_mode: MicModeSetting) -> Settings {
        let mut settings = Settings {
            mic_mode,
            ..Settings::default()
        };
        settings.hotkeys.talk = Some("f11".to_string());
        settings
    }

    fn settings() -> Settings {
        Settings {
            press_talk_keys: PressTalkKeysSetting::Clips,
            game_talk_keys: vec!["v".to_string()],
            ..Settings::default()
        }
    }

    #[test]
    fn clip_in_clips_mode_holds_then_releases_after_tail() {
        let (mut talk, _fake, _dir) = controller(settings());
        let (lead, _) = talk.before_clip(1.0);
        assert_eq!(lead, Duration::from_millis(100));
        assert_eq!(talk.snapshot().holding, vec!["v"]);
        assert!(talk.tick(1.2, true).is_none());
        assert!(talk.tick(1.45, false).is_none());
        let changed = talk.tick(1.451, false).expect("released");
        assert!(changed.holding.is_empty());
    }

    #[test]
    fn lead_is_zero_once_the_keys_were_held_for_all_of_it() {
        let (mut talk, _fake, _dir) = controller(settings());
        assert_eq!(talk.before_clip(1.0).0, Duration::from_millis(100));
        let rest = talk.before_clip(1.01).0.as_secs_f64();
        assert!((rest - 0.09).abs() < 1e-6, "{rest}");
        assert_eq!(talk.before_clip(1.11).0, Duration::ZERO);
    }

    #[test]
    fn toggle_clips_and_mic_holds_until_next_press() {
        let mut settings = settings();
        settings.mic_mode = MicModeSetting::Toggle;
        settings.press_talk_keys = PressTalkKeysSetting::ClipsAndMic;
        let (mut talk, _fake, _dir) = controller(settings);
        talk.on_talk_key(true);
        talk.on_talk_key(false);
        assert_eq!(talk.tick(1.0, false).expect("hold").holding, vec!["v"]);
        talk.on_talk_key(true);
        talk.on_talk_key(false);
        assert!(talk.tick(1.251, false).expect("release").holding.is_empty());
    }

    /// A window that opens is shown the state as it is, which need not be what the last event said.
    /// A change back to what that event said is then news to the window, so it is told.
    #[test]
    fn a_window_that_asked_is_told_of_a_change_back() {
        let (mut talk, _fake, _dir) = controller(settings());
        let (_, told) = talk.before_clip(1.0);
        assert_eq!(told.expect("held").holding, ["v"]);
        talk.release_all();
        assert!(talk.told().holding.is_empty());
        let again = talk.tick(1.1, true).expect("told again");
        assert_eq!(again.holding, ["v"]);
        assert!(talk.tick(1.2, true).is_none());
    }

    #[test]
    fn ptt_controls_the_mic_gate() {
        let mut settings = settings();
        settings.mic_mode = MicModeSetting::PushToTalk;
        let (mut talk, _fake, _dir) = controller(settings);
        assert!(!talk.snapshot().mic_open);
        talk.on_talk_key(true);
        assert!(talk.snapshot().mic_open);
        talk.on_talk_key(false);
        assert!(!talk.snapshot().mic_open);
    }

    #[test]
    fn blocked_sets_and_success_clears() {
        let (mut talk, fake, _dir) = controller(settings());
        fake.lock().expect("fake").fail = Some("blocked".to_string());
        assert_eq!(
            talk.before_clip(1.0).1.expect("blocked").blocked.as_deref(),
            Some("blocked")
        );
        fake.lock().expect("fake").fail = None;
        assert_eq!(talk.tick(1.01, false).expect("clear").blocked, None);
    }

    #[test]
    fn a_blocked_key_is_logged_once_and_again_when_it_clears() {
        let (mut talk, fake, _dir) = controller(settings());
        logged::start();
        fake.lock().expect("fake").fail = Some("Windows said no".to_string());
        talk.before_clip(1.0);
        talk.tick(1.03, false);
        talk.tick(1.06, false);
        let lines = logged::lines();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(
            lines[0].starts_with("WARN talk key v blocked, with "),
            "{lines:?}"
        );
        assert!(
            lines[0].ends_with(" in front: Windows said no"),
            "{lines:?}"
        );

        fake.lock().expect("fake").fail = None;
        talk.tick(1.09, false);
        talk.tick(1.12, false);
        assert_eq!(logged::lines()[1..], ["INFO talk key v no longer blocked"]);
    }

    #[test]
    fn a_blocked_test_press_is_logged_and_does_not_hold_up_the_next_clip() {
        let (mut talk, fake, _dir) = controller(settings());
        logged::start();
        fake.lock().expect("fake").fail = Some("Windows said no".to_string());
        assert_eq!(talk.start_test(1.0), Err("Windows said no".to_string()));
        let lines = logged::lines();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].starts_with("WARN talk key v blocked"), "{lines:?}");

        fake.lock().expect("fake").fail = None;
        assert_eq!(talk.tick(1.1, true).expect("hold").holding, vec!["v"]);
    }

    #[test]
    fn app_mismatch_never_holds_and_stop_releases() {
        let mut gated = settings();
        gated.talk_only_app = Some("not-the-foreground.exe".to_string());
        let (mut talk, _fake, _dir) = controller(gated);
        assert_eq!(talk.before_clip(1.0).0, Duration::ZERO);
        assert!(talk.snapshot().holding.is_empty());

        let (mut talk, _fake, _dir) = controller(settings());
        talk.before_clip(2.0);
        assert!(!talk.snapshot().holding.is_empty());
        assert!(talk.stop().expect("stop").holding.is_empty());
    }

    #[test]
    fn crash_marker_is_written_and_removed() {
        let (mut talk, _fake, dir) = controller(settings());
        talk.before_clip(1.0);
        assert!(dir.path().join(CRASH_MARKER).exists());
        talk.stop();
        assert!(!dir.path().join(CRASH_MARKER).exists());
    }

    /// The PC is locked, or an administrator's window comes to the front, with the key held: its
    /// release goes there.
    #[test]
    fn a_talk_key_let_go_where_ringpad_cannot_see_it_turns_the_mic_off() {
        let (mut talk, fake, _dir) = controller(talks_with_f11(MicModeSetting::PushToTalk));
        let windows_shows = |keys: &[&str]| {
            fake.lock().expect("fake").down = keys.iter().map(|key| key.to_string()).collect();
        };
        talk.on_talk_key(true).expect("opens");
        windows_shows(&["f11"]);
        assert_eq!(talk.tick(1.0, false), None, "held");
        windows_shows(&[]);
        assert!(!talk.tick(1.1, false).expect("changed").mic_open);
        // And the next press talks again.
        assert!(talk.on_talk_key(true).expect("changed").mic_open);
        assert_eq!(
            talk.tick(1.2, false),
            None,
            "just pressed, Windows is a moment behind"
        );
        windows_shows(&["f11"]);
        assert_eq!(talk.tick(1.3, false), None);
        assert!(!talk.on_talk_key(false).expect("changed").mic_open);
    }

    /// Another program can take the key for itself: Ringpad sees it, Windows never shows it.
    #[test]
    fn a_talk_key_windows_never_shows_as_down_still_talks() {
        let (mut talk, _fake, _dir) = controller(talks_with_f11(MicModeSetting::PushToTalk));
        talk.on_talk_key(true).expect("opens");
        for tick in 1..100 {
            assert_eq!(talk.tick(f64::from(tick), false), None);
        }
        assert!(talk.snapshot().mic_open);
    }

    #[test]
    fn a_toggled_mic_stays_on_whatever_the_key_does() {
        let (mut talk, fake, _dir) = controller(talks_with_f11(MicModeSetting::Toggle));
        talk.on_talk_key(true).expect("opens");
        fake.lock().expect("fake").down = vec!["f11".to_string()];
        assert_eq!(talk.tick(1.0, false), None);
        fake.lock().expect("fake").down.clear();
        assert_eq!(talk.tick(1.1, false), None);
        assert!(talk.snapshot().mic_open);
        let next = talk.on_talk_key(true).expect("the next press counts");
        assert!(!next.mic_open);
    }

    /// The person talks with the key the game listens to. Ringpad lets go of it after a clip.
    #[test]
    fn ringpad_letting_go_of_the_same_key_does_not_turn_the_mic_off() {
        let mut settings = talks_with_f11(MicModeSetting::PushToTalk);
        settings.press_talk_keys = PressTalkKeysSetting::Clips;
        settings.game_talk_keys = vec!["f11".to_string()];
        let (mut talk, fake, _dir) = controller(settings);
        talk.before_clip(1.0);
        fake.lock().expect("fake").down = vec!["f11".to_string()];
        talk.on_talk_key(true).expect("opens");
        talk.tick(1.1, true);
        assert_eq!(talk.snapshot().holding, ["f11"]);
        talk.tick(9.0, false);
        assert!(talk.snapshot().holding.is_empty());
        fake.lock().expect("fake").down.clear();
        talk.tick(9.1, false);
        assert!(talk.snapshot().mic_open, "the person still holds it");
        talk.on_talk_key(false).expect("closes");
        assert!(!talk.snapshot().mic_open);
    }

    #[test]
    fn the_case_of_the_talk_key_does_not_matter() {
        let mut settings = talks_with_f11(MicModeSetting::PushToTalk);
        settings.hotkeys.talk = Some("F11".to_string());
        let (mut talk, fake, _dir) = controller(settings.clone());
        assert!(talk.is_talk_key("f11"));
        talk.on_talk_key(true).expect("opens");
        fake.lock().expect("fake").down = vec!["f11".to_string()];
        talk.tick(1.0, false);
        assert_eq!(talk.apply_settings(&settings), None, "nothing changed");
        fake.lock().expect("fake").down.clear();
        assert!(!talk.tick(1.1, false).expect("closes").mic_open);
    }

    /// Ringpad holds the same key for the game, so the state of the key says nothing about the
    /// person, and the open mic would keep Ringpad holding it.
    #[test]
    fn locking_the_pc_ends_push_to_talk_also_when_ringpad_holds_the_same_key() {
        let mut settings = talks_with_f11(MicModeSetting::PushToTalk);
        settings.press_talk_keys = PressTalkKeysSetting::ClipsAndMic;
        settings.game_talk_keys = vec!["f11".to_string()];
        let (mut talk, fake, _dir) = controller(settings);
        talk.before_clip(1.0);
        fake.lock().expect("fake").down = vec!["f11".to_string()];
        talk.on_talk_key(true).expect("opens");
        talk.tick(9.0, false);
        assert_eq!(talk.snapshot().holding, ["f11"], "for the open mic");

        fake.lock().expect("fake").away = true;
        talk.tick(9.1, false).expect("closes");
        let locked = talk.snapshot();
        assert!(!locked.mic_open);
        assert!(locked.holding.is_empty(), "at once, with no tail");
        let mut unlocked = fake.lock().expect("fake");
        (unlocked.away, unlocked.down) = (false, Vec::new());
        drop(unlocked);
        assert_eq!(talk.tick(60.0, false), None, "nobody pressed anything");
        assert!(talk.on_talk_key(true).expect("the next press").mic_open);
    }

    /// The same key again, let go while an administrator's window is in front: Ringpad sees no
    /// release, and the key stays down for as long as Ringpad holds it.
    #[test]
    fn an_administrators_window_ends_push_to_talk_when_ringpad_holds_the_same_key() {
        let mut settings = talks_with_f11(MicModeSetting::PushToTalk);
        settings.press_talk_keys = PressTalkKeysSetting::ClipsAndMic;
        settings.game_talk_keys = vec!["f11".to_string()];
        let (mut talk, fake, _dir) = controller(settings);
        talk.before_clip(1.0);
        fake.lock().expect("fake").down = vec!["f11".to_string()];
        talk.on_talk_key(true).expect("opens");
        talk.tick(9.0, false);
        assert_eq!(talk.snapshot().holding, ["f11"], "for the open mic");

        fake.lock().expect("fake").guarded = true;
        let guarded = talk.tick(9.1, false).expect("closes");
        assert!(!guarded.mic_open);
        assert_eq!(guarded.holding, ["f11"], "Windows drops it for now");
        assert_eq!(talk.tick(9.2, false), None, "once");
        let mut gone = fake.lock().expect("fake");
        (gone.guarded, gone.down) = (false, Vec::new());
        drop(gone);
        assert!(talk.tick(9.3, false).expect("lets go").holding.is_empty());
        assert!(talk.on_talk_key(true).expect("the next press").mic_open);
    }

    /// Windows still shows the key itself, so push-to-talk ends when the person lets go.
    #[test]
    fn an_administrators_window_leaves_push_to_talk_on_while_the_key_is_down() {
        let (mut talk, fake, _dir) = controller(talks_with_f11(MicModeSetting::PushToTalk));
        talk.on_talk_key(true).expect("opens");
        let mut guarded = fake.lock().expect("fake");
        (guarded.guarded, guarded.down) = (true, vec!["f11".to_string()]);
        drop(guarded);
        assert_eq!(talk.tick(1.0, false), None, "held");
        fake.lock().expect("fake").down.clear();
        assert!(!talk.tick(1.1, false).expect("let go").mic_open);
    }

    #[test]
    fn locking_the_pc_right_after_the_press_ends_push_to_talk() {
        let (mut talk, fake, _dir) = controller(talks_with_f11(MicModeSetting::PushToTalk));
        talk.on_talk_key(true).expect("opens");
        fake.lock().expect("fake").away = true;
        assert!(!talk.tick(1.0, false).expect("closes").mic_open);
    }

    /// The mic was switched on to stay on. Only the game's key is let go, and it comes back.
    #[test]
    fn locking_the_pc_leaves_a_toggled_mic_on() {
        let mut settings = talks_with_f11(MicModeSetting::Toggle);
        settings.press_talk_keys = PressTalkKeysSetting::ClipsAndMic;
        let (mut talk, fake, _dir) = controller(settings);
        talk.on_talk_key(true).expect("opens");
        talk.tick(1.0, false);
        assert_eq!(talk.snapshot().holding, ["v"]);
        fake.lock().expect("fake").away = true;
        for sending in [false, true] {
            talk.tick(1.1, sending);
            assert!(talk.snapshot().mic_open);
            assert!(talk.snapshot().holding.is_empty(), "sending: {sending}");
        }
        fake.lock().expect("fake").away = false;
        talk.tick(1.2, false);
        assert_eq!(talk.snapshot().holding, ["v"]);
        assert!(!talk.on_talk_key(true).expect("the next press").mic_open);
    }
}
