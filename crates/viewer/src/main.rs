//! Shows the Mac's virtual display full screen. Esc closes it.
//!
//! Usage: `viewer [ADDRESS [CODE]]`. The code is only needed the first time.

#[cfg(windows)]
mod app;
#[cfg(windows)]
mod decoder;
#[cfg(windows)]
mod gpu;
#[cfg(any(windows, test))]
mod layout;
#[cfg(any(windows, test))]
mod pacing;
#[cfg(windows)]
mod renderer;
#[cfg(windows)]
mod window;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    app::main()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("the viewer only runs on Windows");
}
