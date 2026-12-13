//! The "Start with Windows" entry: one value under the `Run` registry key.
//!
//! The program's path is quoted. Without quotes, a user name with a space (`C:\Users\Ana Maria`)
//! leaves Windows guessing where the path ends, and it tries `C:\Users\Ana.exe` first.

use std::io;
use std::path::Path;

/// Name of the value. The uninstaller deletes the value with this name.
pub const ENTRY_NAME: &str = "Ringpad";
/// Starts Ringpad in the tray.
pub const MINIMIZED_ARG: &str = "--minimized";

/// One `Run` key's Ringpad entry: the user's, the whole PC's, or a test's.
pub trait StartupEntry {
    /// Reads the command Windows runs at sign-in, if there is one.
    fn read(&self) -> io::Result<Option<String>>;
    /// Writes the command.
    fn write(&self, command: &str) -> io::Result<()>;
    /// Removes the command; not an error when there is none.
    fn remove(&self) -> io::Result<()>;
    /// Undoes "Disabled" on Task Manager's Startup apps page.
    fn approve(&self) -> io::Result<()>;
}

/// The command that starts `exe` in the tray at sign-in.
#[must_use]
pub fn start_command(exe: &Path) -> String {
    format!("\"{}\" {MINIMIZED_ARG}", exe.display())
}

/// Makes Windows start `exe` at sign-in.
pub fn turn_on(entry: &impl StartupEntry, exe: &Path) -> io::Result<()> {
    entry.write(&start_command(exe))?;
    entry.approve()
}

/// Repairs the entry when Ringpad starts, and returns whether it had to. `wanted` is the setting.
///
/// Ringpad up to 0.1.1 left the path unquoted. Upgrading with the installer runs the old
/// uninstaller first, which removes the entry while the setting stays on. An entry for another
/// copy is left alone, and one turned off in Task Manager stays off.
pub fn repair(entry: &impl StartupEntry, exe: &Path, wanted: bool) -> io::Result<bool> {
    let unquoted = format!("{} {MINIMIZED_ARG}", exe.display());
    let broken = match entry.read()? {
        Some(command) => command == unquoted,
        None => wanted,
    };
    if broken {
        entry.write(&start_command(exe))?;
    }
    Ok(broken)
}

/// Turns "Start with Windows" on or off for the signed-in user.
#[cfg(windows)]
pub fn set_start_with_windows(on: bool) -> io::Result<()> {
    if on {
        return turn_on(&registry::USER, &std::env::current_exe()?);
    }
    if registry::MACHINE.read()?.is_some() {
        if let Err(error) = registry::MACHINE.remove() {
            log::warn!("only an administrator can remove the startup entry for all users: {error}");
        }
    }
    registry::USER.remove()
}

/// Repairs the entry when Ringpad starts; see [`repair`].
#[cfg(windows)]
pub fn repair_start_with_windows(wanted: bool) -> io::Result<bool> {
    let exe = std::env::current_exe()?;
    // A second entry would start Ringpad twice, and the second start opens its window.
    if registry::MACHINE.read()?.is_some() {
        return repair(&registry::MACHINE, &exe, false);
    }
    repair(&registry::USER, &exe, wanted)
}

#[cfg(windows)]
mod registry {
    use std::io;

    use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows_registry::{Key, Type, CURRENT_USER, LOCAL_MACHINE};

    use super::{StartupEntry, ENTRY_NAME};

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    /// Where Task Manager keeps its on/off switch for each entry.
    const APPROVED: &str =
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
    const APPROVED_ON: [u8; 12] = [2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

    /// The signed-in user's entry.
    pub(super) const USER: RunKey = RunKey(CURRENT_USER);
    /// The entry for everyone on this PC. Ringpad up to 0.1.1 wrote this one when it ran as
    /// administrator.
    pub(super) const MACHINE: RunKey = RunKey(LOCAL_MACHINE);

    pub(super) struct RunKey(&'static Key);

    impl StartupEntry for RunKey {
        fn read(&self) -> io::Result<Option<String>> {
            found(self.0.open(RUN).and_then(|run| run.get_string(ENTRY_NAME)))
        }

        fn write(&self, command: &str) -> io::Result<()> {
            let run = self.0.create(RUN)?;
            Ok(run.set_string(ENTRY_NAME, command)?)
        }

        fn remove(&self) -> io::Result<()> {
            let run = self.0.options().write().open(RUN);
            found(run.and_then(|run| run.remove_value(ENTRY_NAME))).map(|_| ())
        }

        fn approve(&self) -> io::Result<()> {
            let approved = self.0.options().write().open(APPROVED);
            found(approved.and_then(|key| key.set_bytes(ENTRY_NAME, Type::Bytes, &APPROVED_ON)))
                .map(|_| ())
        }
    }

    /// Turns "no such key or value" into `None`.
    pub(super) fn found<T>(result: windows_registry::Result<T>) -> io::Result<Option<T>> {
        match result {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.code() == ERROR_FILE_NOT_FOUND.to_hresult() => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    const EXE: &str = r"C:\Users\Ana Maria\AppData\Local\Ringpad\ringpad.exe";
    const OLD: &str = r"C:\Users\Ana Maria\AppData\Local\Ringpad\ringpad.exe --minimized";
    const QUOTED: &str = r#""C:\Users\Ana Maria\AppData\Local\Ringpad\ringpad.exe" --minimized"#;

    #[derive(Default)]
    struct FakeEntry {
        command: RefCell<Option<String>>,
        writes: Cell<usize>,
        approved: Cell<bool>,
    }

    impl FakeEntry {
        fn holding(command: &str) -> Self {
            Self {
                command: RefCell::new(Some(command.to_string())),
                ..Self::default()
            }
        }
    }

    impl StartupEntry for FakeEntry {
        fn read(&self) -> io::Result<Option<String>> {
            Ok(self.command.borrow().clone())
        }

        fn write(&self, command: &str) -> io::Result<()> {
            self.writes.set(self.writes.get() + 1);
            *self.command.borrow_mut() = Some(command.to_string());
            Ok(())
        }

        fn remove(&self) -> io::Result<()> {
            *self.command.borrow_mut() = None;
            Ok(())
        }

        fn approve(&self) -> io::Result<()> {
            self.approved.set(true);
            Ok(())
        }
    }

    #[test]
    fn turning_it_on_quotes_a_path_with_a_space() {
        let entry = FakeEntry::default();
        turn_on(&entry, Path::new(EXE)).expect("turn on");
        assert_eq!(entry.command.borrow().as_deref(), Some(QUOTED));
        assert!(entry.approved.get());
    }

    #[cfg(windows)]
    #[test]
    fn a_missing_registry_value_reads_as_none() {
        let missing = windows_registry::CURRENT_USER
            .open("Software")
            .and_then(|key| key.get_string("No such Ringpad value"));
        assert!(registry::found(missing).expect("read").is_none());
    }

    #[test]
    fn repair_quotes_an_old_entry_once() {
        for wanted in [true, false] {
            let entry = FakeEntry::holding(OLD);
            assert!(repair(&entry, Path::new(EXE), wanted).expect("repair"));
            assert_eq!(entry.command.borrow().as_deref(), Some(QUOTED));
            assert!(!repair(&entry, Path::new(EXE), wanted).expect("repair again"));
            assert_eq!(entry.writes.get(), 1);
            // Task Manager's switch is the user's: an entry turned off there stays off.
            assert!(!entry.approved.get());
        }
    }

    #[test]
    fn repair_brings_back_an_entry_an_upgrade_removed() {
        let entry = FakeEntry::default();
        assert!(repair(&entry, Path::new(EXE), true).expect("repair"));
        assert_eq!(entry.command.borrow().as_deref(), Some(QUOTED));
        assert!(!entry.approved.get());
    }

    #[test]
    fn repair_leaves_other_entries_alone() {
        let off = FakeEntry::default();
        assert!(!repair(&off, Path::new(EXE), false).expect("off"));
        let another_copy = FakeEntry::holding(r"D:\Apps\ringpad.exe --minimized");
        assert!(!repair(&another_copy, Path::new(EXE), true).expect("another copy"));
        assert_eq!(off.writes.get() + another_copy.writes.get(), 0);
    }
}
