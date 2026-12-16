use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::mem::size_of;
use std::os::windows::ffi::OsStringExt;
use std::path::Path;
use std::time::{Duration, Instant};

use windows::core::{BOOL, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::RemoteDesktop::{
    WTSFreeMemory, WTSQuerySessionInformationW, WTSSessionInfoEx, WTSINFOEXW, WTS_CURRENT_SESSION,
    WTS_SESSIONSTATE_LOCK,
};
use windows::Win32::System::StationsAndDesktops::{
    GetThreadDesktop, GetUserObjectInformationW, HDESK, UOI_IO,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThreadId, OpenProcess, OpenProcessToken,
    QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE,
    KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MAPVK_VK_TO_VSC_EX,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT,
    VIRTUAL_KEY, VK_MBUTTON, VK_XBUTTON1, VK_XBUTTON2,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use super::{key_target, KeyOutput, KeyTarget, MouseButton, TalkKeyError};

const RECENTLY_SENT: Duration = Duration::from_millis(500);
const BLOCKED: &str = "Windows blocked Ringpad's key press.";

/// The keyboard and mouse as Windows shows them to Ringpad.
pub trait Desktop: Send {
    /// Whether the key is down now.
    fn is_down(&self, target: KeyTarget) -> bool;
    /// Presses or releases the key; false when Windows reports that it did not.
    fn send(&self, target: KeyTarget, down: bool) -> bool;
    /// The app in front, when it runs as administrator and Ringpad does not.
    fn guarded_app(&self) -> Option<String>;
    /// See [`KeyOutput::away`].
    fn away(&self) -> bool;
}

/// The signed-in user's desktop.
pub struct UserDesktop {
    ringpad_elevated: bool,
}

/// Sends normal Windows key presses for game talk keys.
pub struct KeyPresser<D: Desktop = UserDesktop> {
    desktop: D,
    held: HashSet<String>,
    /// Let go while [`Desktop::away`], where that can get lost, so it is due again on the return.
    let_go_away: HashSet<String>,
    released: HashMap<String, Instant>,
}

impl KeyPresser {
    /// Creates a key presser.
    #[must_use]
    pub fn new() -> Self {
        Self::on(UserDesktop {
            ringpad_elevated: ringpad_is_elevated(),
        })
    }
}

impl<D: Desktop> KeyPresser<D> {
    fn on(desktop: D) -> Self {
        Self {
            desktop,
            held: HashSet::new(),
            let_go_away: HashSet::new(),
            released: HashMap::new(),
        }
    }
}

impl Default for KeyPresser {
    fn default() -> Self {
        Self::new()
    }
}

impl<D: Desktop> KeyOutput for KeyPresser<D> {
    fn hold(&mut self, keys: &[String]) -> Result<(), TalkKeyError> {
        for key in keys {
            let target = key_target(key).ok_or_else(|| TalkKeyError::Unknown(key.clone()))?;
            let still_down = self.let_go_away.remove(key);
            if self.desktop.is_down(target) {
                if still_down {
                    self.held.insert(key.clone());
                }
                continue;
            }
            // Windows drops this press, yet SendInput reports it as sent.
            if let Some(app) = self.desktop.guarded_app() {
                return Err(TalkKeyError::Blocked(format!(
                    "{app} runs as administrator, so Windows blocks Ringpad's key presses. Run Ringpad as administrator too."
                )));
            }
            if !self.desktop.send(target, true) {
                return Err(TalkKeyError::Blocked(BLOCKED.to_string()));
            }
            self.held.insert(key.clone());
            self.released.remove(key);
        }
        Ok(())
    }

    fn release_all(&mut self) {
        // The release would be dropped too, leaving the key stuck down. The keys stay held, and
        // the next call (Ringpad makes one every tick) tries again.
        let nothing_due = self.held.is_empty() && self.let_go_away.is_empty();
        if nothing_due || self.desktop.guarded_app().is_some() {
            return;
        }
        let mut keys = std::mem::take(&mut self.held);
        if self.desktop.away() {
            // Once and not on every tick: input keeps the screen from turning off.
            self.let_go_away.extend(keys.iter().cloned());
        } else {
            keys.extend(self.let_go_away.drain());
        }
        for key in keys {
            if let Some(target) = key_target(&key) {
                let _ = self.desktop.send(target, false);
            }
            self.released.insert(key, Instant::now());
        }
    }

    fn holding(&self) -> Vec<String> {
        let mut keys = self.held.iter().cloned().collect::<Vec<_>>();
        keys.sort();
        keys
    }

    fn recently_sent(&self, key: &str) -> bool {
        self.held.contains(key)
            || self
                .released
                .get(key)
                .is_some_and(|when| when.elapsed() <= RECENTLY_SENT)
    }

    fn is_down(&self, key: &str) -> Option<bool> {
        key_target(key).map(|target| self.desktop.is_down(target))
    }

    fn away(&self) -> bool {
        self.desktop.away()
    }

    fn guarded(&self) -> bool {
        self.desktop.guarded_app().is_some()
    }
}

impl<D: Desktop> Drop for KeyPresser<D> {
    fn drop(&mut self) {
        self.release_all();
    }
}

/// Sends ups for these keys regardless of state.
pub fn release_keys(names: &[String]) {
    for name in names {
        if let Some(target) = key_target(name) {
            let _ = send_target(target, false);
        }
    }
}

/// Returns the foreground executable file name.
#[must_use]
pub fn foreground_exe() -> Option<String> {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        return None;
    }
    let mut pid = 0_u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 {
        return None;
    }
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()? };
    let result = process_image_name(process);
    let _ = unsafe { CloseHandle(process) };
    result
}

/// Returns whether the foreground process is elevated.
#[must_use]
pub fn foreground_is_elevated() -> bool {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        return false;
    }
    let mut pid = 0_u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 {
        return false;
    }
    let Ok(process) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
    else {
        return false;
    };
    let elevated = is_elevated(process);
    let _ = unsafe { CloseHandle(process) };
    elevated
}

/// Returns whether this Ringpad process is elevated.
#[must_use]
pub fn ringpad_is_elevated() -> bool {
    is_elevated(unsafe { GetCurrentProcess() })
}

impl Desktop for UserDesktop {
    fn is_down(&self, target: KeyTarget) -> bool {
        target_down(target)
    }

    fn send(&self, target: KeyTarget, down: bool) -> bool {
        send_target(target, down)
    }

    fn guarded_app(&self) -> Option<String> {
        if self.ringpad_elevated || !foreground_is_elevated() {
            return None;
        }
        Some(foreground_exe().unwrap_or_else(|| "The app in front".to_string()))
    }

    fn away(&self) -> bool {
        let own = unsafe { GetThreadDesktop(GetCurrentThreadId()) };
        own.is_ok_and(|own| !has_the_keyboard(own)) || session_is_locked()
    }
}

/// Whether a desktop is the one that gets what is typed. Windows has others for the lock screen, a
/// password prompt and the screen saver. Yes when Windows does not say.
fn has_the_keyboard(desktop: HDESK) -> bool {
    let mut answer = BOOL(1);
    let asked = unsafe {
        GetUserObjectInformationW(
            HANDLE(desktop.0),
            UOI_IO,
            Some(std::ptr::from_mut(&mut answer).cast()),
            size_of::<BOOL>() as u32,
            None,
        )
    };
    asked.is_err() || answer.as_bool()
}

/// Whether the PC is locked. The picture before the password prompt can be on the person's own
/// desktop, so the desktop alone does not tell. No when Windows does not say.
fn session_is_locked() -> bool {
    let (mut buffer, mut bytes) = (PWSTR::null(), 0_u32);
    let asked = unsafe {
        WTSQuerySessionInformationW(
            None,
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &mut buffer,
            &mut bytes,
        )
    };
    if asked.is_err() || buffer.is_null() {
        return false;
    }
    let complete = bytes as usize >= size_of::<WTSINFOEXW>();
    let locked = complete && says_locked(unsafe { &*buffer.0.cast::<WTSINFOEXW>() });
    unsafe { WTSFreeMemory(buffer.0.cast()) };
    locked
}

fn says_locked(info: &WTSINFOEXW) -> bool {
    info.Level == 1
        && unsafe { info.Data.WTSInfoExLevel1.SessionFlags } == WTS_SESSIONSTATE_LOCK as i32
}

fn target_down(target: KeyTarget) -> bool {
    let vkey = match target {
        KeyTarget::Keyboard { vkey, .. } => vkey,
        KeyTarget::Mouse(MouseButton::Middle) => VK_MBUTTON.0,
        KeyTarget::Mouse(MouseButton::X1) => VK_XBUTTON1.0,
        KeyTarget::Mouse(MouseButton::X2) => VK_XBUTTON2.0,
    };
    let state = unsafe { GetAsyncKeyState(i32::from(vkey)) };
    state < 0
}

fn send_target(target: KeyTarget, down: bool) -> bool {
    let input = match target {
        KeyTarget::Keyboard { vkey, extended } => keyboard_input(vkey, extended, down),
        KeyTarget::Mouse(button) => mouse_input(button, down),
    };
    let sent = unsafe { SendInput(&[input], size_of::<INPUT>() as i32) };
    sent == 1
}

fn keyboard_input(vkey: u16, extended: bool, down: bool) -> INPUT {
    let mapped = unsafe { MapVirtualKeyW(u32::from(vkey), MAPVK_VK_TO_VSC_EX) };
    let scan = (mapped & 0xff) as u16;
    let mapped_extended = (mapped & 0xff00) != 0;
    let mut flags = KEYEVENTF_SCANCODE;
    if extended || mapped_extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0),
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn mouse_input(button: MouseButton, down: bool) -> INPUT {
    let (flags, data) = match (button, down) {
        (MouseButton::Middle, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
        (MouseButton::Middle, false) => (MOUSEEVENTF_MIDDLEUP, 0),
        (MouseButton::X1, true) => (MOUSEEVENTF_XDOWN, 1),
        (MouseButton::X1, false) => (MOUSEEVENTF_XUP, 1),
        (MouseButton::X2, true) => (MOUSEEVENTF_XDOWN, 2),
        (MouseButton::X2, false) => (MOUSEEVENTF_XUP, 2),
    };
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn process_image_name(process: HANDLE) -> Option<String> {
    let mut buffer = vec![0_u16; 32_768];
    let mut len = buffer.len() as u32;
    unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut len,
        )
        .ok()?;
    }
    buffer.truncate(len as usize);
    let path = OsString::from_wide(&buffer);
    Path::new(&path).file_name()?.to_str().map(str::to_string)
}

fn is_elevated(process: HANDLE) -> bool {
    let mut token = HANDLE::default();
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) }.is_err() {
        return false;
    }
    let mut elevation = TOKEN_ELEVATION::default();
    let mut returned = 0_u32;
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
    }
    .is_ok();
    let _ = unsafe { CloseHandle(token) };
    ok && elevation.TokenIsElevated != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// What a stand-in desktop holds down, what it was sent, and who is in front.
    #[derive(Default)]
    struct Fake {
        down: Vec<KeyTarget>,
        sent: Vec<bool>,
        refuses: bool,
        guarded_app: Option<String>,
        away: bool,
    }

    struct FakeDesktop(Arc<Mutex<Fake>>);

    impl Desktop for FakeDesktop {
        fn is_down(&self, target: KeyTarget) -> bool {
            self.0.lock().expect("fake").down.contains(&target)
        }

        fn send(&self, target: KeyTarget, down: bool) -> bool {
            let mut fake = self.0.lock().expect("fake");
            if fake.refuses {
                return false;
            }
            fake.sent.push(down);
            // As Windows does: the press is dropped and still reported as sent.
            if fake.guarded_app.is_some() || fake.away {
                return true;
            }
            fake.down.retain(|held| *held != target);
            if down {
                fake.down.push(target);
            }
            true
        }

        fn guarded_app(&self) -> Option<String> {
            self.0.lock().expect("fake").guarded_app.clone()
        }

        fn away(&self) -> bool {
            self.0.lock().expect("fake").away
        }
    }

    fn presser() -> (KeyPresser<FakeDesktop>, Arc<Mutex<Fake>>) {
        let fake = Arc::new(Mutex::new(Fake::default()));
        (KeyPresser::on(FakeDesktop(Arc::clone(&fake))), fake)
    }

    fn v() -> Vec<String> {
        vec!["v".to_string()]
    }

    #[test]
    fn holds_once_and_releases() {
        let (mut keys, fake) = presser();
        keys.hold(&v()).expect("hold");
        keys.hold(&v()).expect("hold again");
        assert_eq!(keys.holding(), v());
        keys.release_all();
        assert!(keys.holding().is_empty());
        assert!(keys.recently_sent("v"));
        assert_eq!(fake.lock().expect("fake").sent, [true, false]);
    }

    #[test]
    fn knows_which_keys_windows_shows_as_down() {
        let (mut keys, _fake) = presser();
        assert_eq!(keys.is_down("v"), Some(false));
        keys.hold(&v()).expect("hold");
        assert_eq!(keys.is_down("v"), Some(true));
        assert_eq!(keys.is_down("vk07"), None);
    }

    #[test]
    fn a_refused_press_is_blocked() {
        let (mut keys, fake) = presser();
        fake.lock().expect("fake").refuses = true;
        assert_eq!(
            keys.hold(&v()),
            Err(TalkKeyError::Blocked(BLOCKED.to_string()))
        );
        assert!(keys.holding().is_empty());
    }

    #[test]
    fn an_administrator_app_in_front_blocks_the_press_and_is_named() {
        let (mut keys, fake) = presser();
        assert!(!keys.guarded());
        fake.lock().expect("fake").guarded_app = Some("Game.exe".to_string());
        assert!(keys.guarded());
        let Err(TalkKeyError::Blocked(reason)) = keys.hold(&v()) else {
            panic!("the press was not blocked");
        };
        assert!(
            reason.starts_with("Game.exe runs as administrator"),
            "{reason}"
        );
        assert!(keys.holding().is_empty());
        assert!(fake.lock().expect("fake").sent.is_empty());
    }

    #[test]
    fn a_key_held_when_an_administrator_app_comes_to_the_front_is_released_later() {
        let (mut keys, fake) = presser();
        keys.hold(&v()).expect("hold");
        fake.lock().expect("fake").guarded_app = Some("Taskmgr.exe".to_string());
        keys.release_all();
        assert_eq!(keys.holding(), v());

        fake.lock().expect("fake").guarded_app = None;
        keys.release_all();
        assert!(keys.holding().is_empty());
        assert!(fake.lock().expect("fake").down.is_empty());
    }

    #[test]
    fn a_key_let_go_while_the_pc_is_locked_is_let_go_again_on_the_return() {
        let (mut keys, fake) = presser();
        keys.hold(&v()).expect("hold");
        fake.lock().expect("fake").away = true;
        for _ in 0..3 {
            keys.release_all();
            assert!(keys.holding().is_empty());
        }
        // Once: one on every tick would keep the screen from turning off.
        assert_eq!(fake.lock().expect("fake").sent, [true, false]);

        fake.lock().expect("fake").away = false;
        keys.release_all();
        keys.release_all();
        assert_eq!(fake.lock().expect("fake").sent, [true, false, false]);
        assert!(fake.lock().expect("fake").down.is_empty());
    }

    /// The release while locked was lost, and a sound still plays on the return.
    #[test]
    fn a_key_still_down_on_the_return_is_held_on_and_let_go_at_the_end() {
        let (mut keys, fake) = presser();
        keys.hold(&v()).expect("hold");
        fake.lock().expect("fake").away = true;
        keys.release_all();
        fake.lock().expect("fake").away = false;
        keys.hold(&v()).expect("hold again");
        assert_eq!(keys.holding(), v());
        keys.release_all();
        assert!(fake.lock().expect("fake").down.is_empty());
    }

    /// Asks Windows itself. The second desktop is made for this and never shown.
    #[test]
    fn only_the_desktop_in_use_has_the_keyboard() {
        use windows::core::{w, PCWSTR};
        use windows::Win32::System::StationsAndDesktops::{
            CloseDesktop, CreateDesktopW, OpenInputDesktop, DESKTOP_CONTROL_FLAGS,
            DESKTOP_CREATEWINDOW, DESKTOP_READOBJECTS,
        };
        let access = DESKTOP_READOBJECTS.0 | DESKTOP_CREATEWINDOW.0;
        let flags = DESKTOP_CONTROL_FLAGS(0);
        let name = w!("ringpad-test");
        let hidden = unsafe { CreateDesktopW(name, PCWSTR::null(), None, flags, access, None) };
        let hidden = hidden.expect("a desktop");
        let on_hidden = has_the_keyboard(hidden);
        let _ = unsafe { CloseDesktop(hidden) };
        assert!(!on_hidden);
        // Not to be opened while the PC is locked.
        if let Ok(shown) = unsafe { OpenInputDesktop(flags, false, DESKTOP_READOBJECTS) } {
            let on_shown = has_the_keyboard(shown);
            let _ = unsafe { CloseDesktop(shown) };
            assert!(on_shown);
        }
    }

    #[test]
    fn only_a_locked_session_says_so() {
        for (level, flags, locked) in [(1, 0, true), (1, 1, false), (1, -1, false), (0, 0, false)] {
            let mut info = WTSINFOEXW {
                Level: level,
                ..WTSINFOEXW::default()
            };
            info.Data.WTSInfoExLevel1.SessionFlags = flags;
            assert_eq!(says_locked(&info), locked, "level {level}, flags {flags}");
        }
    }
}
