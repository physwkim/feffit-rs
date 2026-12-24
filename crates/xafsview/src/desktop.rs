//! The file and folder dialogs of the desktop, and what keeps a test off it:
//! a test's dialogs are cancelled unopened, and on Linux the calls rsplot's
//! toolbar and shortcuts make themselves find no desktop.

use std::path::{Path, PathBuf};

/// The one way to an [`rfd::FileDialog`]; in a test, one the user cancels, or
/// picks the file `PICKED` or the files `PICKED_ALL` or saves to `SAVE_TO` in.
#[derive(Default)]
pub struct FileDialog(rfd::FileDialog);

impl FileDialog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_filter(self, name: &str, extensions: &[&str]) -> Self {
        Self(self.0.add_filter(name, extensions))
    }

    pub fn set_directory(self, dir: impl AsRef<Path>) -> Self {
        Self(self.0.set_directory(dir))
    }

    pub fn set_file_name(self, name: impl Into<String>) -> Self {
        Self(self.0.set_file_name(name))
    }

    pub fn pick_file(self) -> Option<PathBuf> {
        #[cfg(test)]
        if let Some(file) = PICKED.take() {
            return Some(file);
        }
        self.or_any().ask(rfd::FileDialog::pick_file)
    }

    pub fn pick_files(self) -> Option<Vec<PathBuf>> {
        #[cfg(test)]
        if let Some(files) = PICKED_ALL.take() {
            return Some(files);
        }
        self.or_any().ask(rfd::FileDialog::pick_files)
    }

    pub fn pick_folder(self) -> Option<PathBuf> {
        self.ask(rfd::FileDialog::pick_folder)
    }

    pub fn save_file(self) -> Option<PathBuf> {
        #[cfg(test)]
        if let Some(file) = SAVE_TO.take() {
            return Some(file);
        }
        self.ask(rfd::FileDialog::save_file)
    }

    /// A file saved under a name typed without its ending is found as well.
    /// Windows offers this itself, and macOS adds the ending on saving.
    fn or_any(self) -> Self {
        match cfg!(target_os = "linux") {
            true => self.add_filter("All files", &["*"]),
            false => self,
        }
    }

    fn ask<T>(self, open: fn(rfd::FileDialog) -> Option<T>) -> Option<T> {
        if cfg!(test) { None } else { open(self.0) }
    }
}

#[cfg(test)]
thread_local! {
    /// The file the user of a test picks in the next dialog for one.
    pub static PICKED: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
    /// The files they pick in the next dialog for several.
    pub static PICKED_ALL: std::cell::RefCell<Option<Vec<PathBuf>>> =
        const { std::cell::RefCell::new(None) };
    /// The file they name in the next dialog to save one.
    pub static SAVE_TO: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// Run by the loader before `main`, hence before any thread of a test.
#[cfg(all(test, any(target_os = "linux", windows)))]
#[used]
#[cfg_attr(target_os = "linux", unsafe(link_section = ".init_array"))]
#[cfg_attr(windows, unsafe(link_section = ".CRT$XCU"))]
static BEFORE_MAIN: extern "C" fn() = before_main;

#[cfg(all(test, any(target_os = "linux", windows)))]
extern "C" fn before_main() {
    #[cfg(target_os = "linux")]
    off_the_desktop();
    // The app's `main` does this, but a test program has a `main` of its own:
    // FEFF10 runs each stage in this program again.
    feffit::feffrun::init_worker();
}

/// Leaves the process no session bus, display or program to reach a dialog,
/// the clipboard or a printer by. A bus or `PATH` left unset has a default.
#[cfg(all(test, target_os = "linux"))]
fn off_the_desktop() {
    // SAFETY: no other thread runs yet that could read the environment.
    unsafe {
        std::env::remove_var("DISPLAY");
        std::env::remove_var("WAYLAND_DISPLAY");
        std::env::remove_var("WAYLAND_SOCKET");
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", "disabled:");
        std::env::set_var("PATH", "/nonexistent");
        // The test harness prefers lavapipe, but opens the driver of every
        // graphics card to find it, for which test processes wait in turn.
        let mut drivers = std::fs::read_dir("/usr/share/vulkan/icd.d")
            .into_iter()
            .flatten()
            .flatten();
        if drivers.any(|d| d.file_name().to_string_lossy().starts_with("lvp_icd")) {
            std::env::set_var("VK_LOADER_DRIVERS_SELECT", "lvp_icd*");
            std::env::set_var("WGPU_BACKEND", "vulkan");
        }
    }
}
