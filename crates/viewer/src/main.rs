//! Finds the Mac on the local network and shows its virtual display full screen.
//! Esc closes the image and returns to the list.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod connection;
#[cfg(windows)]
mod decoder;
mod finder;
#[cfg(windows)]
mod gpu;
mod home;
#[cfg(any(windows, target_os = "linux", test))]
mod input;
#[cfg(any(windows, target_os = "linux", test))]
mod layout;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(windows, target_os = "linux"))]
mod network;
#[cfg(any(windows, test))]
mod pacing;
#[cfg(any(windows, target_os = "linux", test))]
mod pen;
#[cfg(windows)]
mod player;
#[cfg(windows)]
mod renderer;
#[cfg(any(windows, target_os = "linux", test))]
mod touch;
#[cfg(windows)]
mod window;

#[cfg(any(target_os = "linux", test))]
use std::ffi::OsString;
use std::path::PathBuf;

use connection::Connection;
use eframe::egui::ViewportBuilder;
use home::{Home, Outcome};
use protocol::discovery::Search;
use protocol::store::Store;

fn main() -> eframe::Result {
    let result = run();
    #[cfg(windows)]
    if let Err(error) = &result {
        window::show_error(&error.to_string());
    }
    result
}

fn run() -> eframe::Result {
    let mut message = unused_arguments(std::env::args().count() - 1);
    while let Some(connection) = choose(message.take())? {
        message = play(connection);
    }
    Ok(())
}

/// Earlier versions took the address and the code as arguments.
fn unused_arguments(count: usize) -> Option<String> {
    (count > 0).then(|| "This version takes no arguments. Choose your Mac here.".into())
}

/// Shows the list of Macs. Returns `None` when the user closes it.
fn choose(message: Option<String>) -> eframe::Result<Option<Connection>> {
    let outcome = Outcome::default();
    let shared = Outcome::clone(&outcome);
    let options = eframe::NativeOptions {
        run_and_return: true,
        viewport: ViewportBuilder::default()
            // Linux finds the icon with it.
            .with_app_id("extendisplay")
            .with_inner_size([560.0, 480.0])
            .with_min_inner_size([420.0, 360.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Extendisplay",
        options,
        Box::new(move |creation| {
            Home::style(&creation.egui_ctx);
            let store = Store::open(&keys_folder()?)?;
            let searches = vec![Search::new()?];
            Ok(Box::new(Home::new(store, searches, shared, message)))
        }),
    )?;
    Ok(outcome.lock().unwrap().take())
}

fn keys_folder() -> Result<PathBuf, &'static str> {
    #[cfg(windows)]
    let folder = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(target_os = "linux")]
    let folder = linux_data_folder(std::env::var_os("XDG_DATA_HOME"), std::env::var_os("HOME"));
    // Only to try the window while developing on the Mac.
    #[cfg(not(any(windows, target_os = "linux")))]
    let folder = Some(std::env::temp_dir().join("viewer"));
    Ok(folder
        .ok_or("no folder for application data")?
        .join("Extendisplay"))
}

#[cfg(any(target_os = "linux", test))]
fn linux_data_folder(data: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    // The standard says to ignore relative paths.
    data.map(PathBuf::from)
        .filter(|folder| folder.is_absolute())
        .or_else(|| Some(PathBuf::from(home?).join(".local/share")))
}

/// Returns what went wrong, if the user did not close the image.
#[cfg(windows)]
fn play(connection: Connection) -> Option<String> {
    player::run(connection).err().map(|e| e.to_string())
}

#[cfg(target_os = "linux")]
fn play(connection: Connection) -> Option<String> {
    linux::run(connection).err().map(|e| e.to_string())
}

#[cfg(not(any(windows, target_os = "linux")))]
fn play(_: Connection) -> Option<String> {
    Some("Connected. The image is only shown on Windows and Linux.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warns_that_arguments_are_not_used() {
        assert_eq!(unused_arguments(0), None);
        assert!(unused_arguments(2).unwrap().contains("no arguments"));
    }

    #[test]
    fn follows_the_folders_of_linux() {
        let folder = |data: &str| linux_data_folder(Some(data.into()), Some("/home/me".into()));
        assert_eq!(folder("/data"), Some("/data".into()));
        assert_eq!(folder(""), Some("/home/me/.local/share".into()));
        assert_eq!(linux_data_folder(None, None), None);
    }
}
