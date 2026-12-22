//! Extends the Mac's desktop to a viewer on the local network.
//!
//! `scripts/install.sh` installs it as an app. While developing, use `run.sh`, so
//! macOS grants its permissions to this app only and not to the terminal.
//! With `--pattern`, it covers the display with a moving test pattern.

mod finger;
mod gate;
mod menu;
mod pairing;
mod pen;
mod session;
mod status;

use std::io::{self, IsTerminal};
use std::net::{Ipv4Addr, TcpListener, UdpSocket};
use std::process::{Command, ExitCode};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use capture_poc::test_pattern;
use menu::MenuBar;
use objc2::MainThreadMarker;
use objc2_core_foundation::CGSize;
use objc2_core_graphics::{CGPreflightScreenCaptureAccess, CGRequestScreenCaptureAccess};
use pairing::Pairing;
use protocol::store::Store;
use protocol::{DEFAULT_PORT, discovery};
use session::Display;
use status::SharedStatus;
use virtual_display_poc::displays::{active_displays, wait_until};
use virtual_display_poc::virtual_display::{Config, VirtualDisplay};

const WIDTH: u32 = 1920;
const HEIGHT: u32 = 1080;
const FPS: i32 = 60;
/// For what the user can change outside the app: the network and the permissions.
const CHECK_INTERVAL: Duration = Duration::from_secs(5);

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            if !io::stderr().is_terminal()
                && let Some(main) = MainThreadMarker::new()
            {
                menu::show_error(main, &message);
            }
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let pattern = match args.as_slice() {
        [] => false,
        [flag] if flag == "--pattern" => true,
        _ => return Err("usage: host [--pattern]".into()),
    };
    if !CGPreflightScreenCaptureAccess() {
        CGRequestScreenCaptureAccess();
        return Err(
            "Permission missing. Enable Extendisplay in System Settings > Privacy & Security > \
             Screen & System Audio Recording, then open it again."
                .into(),
        );
    }

    let main = MainThreadMarker::new().ok_or("not on the main thread")?;
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    ctrlc::set_handler(move || flag.store(true, Ordering::SeqCst)).map_err(|e| e.to_string())?;

    let listener =
        TcpListener::bind((Ipv4Addr::UNSPECIFIED, DEFAULT_PORT)).map_err(|e| match e.kind() {
            io::ErrorKind::AddrInUse => {
                format!("Extendisplay is already open, or another app uses port {DEFAULT_PORT}.")
            }
            _ => format!("could not listen on port {DEFAULT_PORT}: {e}"),
        })?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let home = std::env::home_dir().ok_or("no home folder")?;
    let store = Store::open(&home.join("Library/Application Support/Extendisplay"))
        .map_err(|e| format!("could not open the keys of this computer: {e}"))?;
    let announcements = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, DEFAULT_PORT))
        .and_then(|s| {
            s.set_read_timeout(Some(Duration::from_millis(500)))
                .map(|()| s)
        })
        // Without this no viewer finds the Mac, not even with its address.
        .map_err(|e| format!("could not listen for viewers that search: {e}"))?;
    let pairing = Pairing::new(store).map_err(|e| format!("could not create a code: {e}"))?;

    let virtual_display = VirtualDisplay::create(&Config {
        name: "Extendisplay",
        width: WIDTH,
        height: HEIGHT,
        refresh_rate: FPS.into(),
        size_mm: CGSize::new(344.0, 194.0),
        vendor_id: 0x4558,
        product_id: 0x0001,
        serial: 1,
    })
    .map_err(|e| e.to_string())?;
    let id = virtual_display.id();
    if !wait_until(|| Ok(active_displays()?.contains(&id)))? {
        return Err(format!("display {id} never became active"));
    }
    let mut window = None;
    if pattern {
        let shown = wait_until(|| {
            window = test_pattern::show(main, id);
            Ok(window.is_some())
        })?;
        if !shown {
            return Err("could not show the test pattern".into());
        }
    }

    let announcer = {
        let (stop, identity) = (Arc::clone(&stop), pairing.identity());
        std::thread::spawn(move || {
            let name = computer_name();
            while !stop.load(Ordering::SeqCst) {
                match discovery::answer_one(&announcements, &name, identity.public(), DEFAULT_PORT)
                {
                    Err(e) if e.kind() != io::ErrorKind::WouldBlock => {
                        eprintln!("could not answer a search: {e}");
                        std::thread::sleep(Duration::from_secs(1));
                    }
                    _ => {}
                }
            }
        })
    };
    let status = Arc::new(SharedStatus::default());
    let server = {
        let (stop, status) = (Arc::clone(&stop), Arc::clone(&status));
        std::thread::spawn(move || {
            let display = Display {
                id,
                width: WIDTH,
                height: HEIGHT,
                fps: FPS,
            };
            serve(&listener, &display, pairing, &status, &stop)
        })
    };
    let mut menu = MenuBar::new(main);
    if !pen::allowed() {
        pen::request();
    }
    let mut checked: Option<Instant> = None;
    // The main thread keeps servicing macOS while the server works.
    while !stop.load(Ordering::SeqCst) && !server.is_finished() {
        if checked.is_none_or(|at| at.elapsed() >= CHECK_INTERVAL) {
            status.lock().unwrap().pen = pen::allowed();
            checked = Some(Instant::now());
        }
        menu.show(&status.lock().unwrap().clone());
        if !menu.attend() {
            break;
        }
    }
    stop.store(true, Ordering::SeqCst);
    let result = server.join().map_err(|_| "the server crashed")?;
    let _ = announcer.join();
    drop(window);
    result
}

fn serve(
    listener: &TcpListener,
    display: &Display,
    mut pairing: Pairing,
    status: &SharedStatus,
    stop: &AtomicBool,
) -> Result<(), String> {
    announce(&pairing, status);
    let mut checked = Instant::now();
    while !stop.load(Ordering::SeqCst) {
        let (stream, peer) = match listener.accept() {
            Ok(connection) => connection,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                // The Mac can change networks while it waits.
                if checked.elapsed() >= CHECK_INTERVAL {
                    status.lock().unwrap().address = local_address();
                    checked = Instant::now();
                }
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            // For example, a viewer that left before it was accepted.
            Err(e) => {
                eprintln!("could not accept a viewer: {e}");
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
        };
        if !discovery::is_local(peer.ip()) {
            eprintln!("refused a viewer outside the local network");
            continue;
        }
        stream.set_nonblocking(false).map_err(|e| e.to_string())?;
        match session::run(&stream, display, &mut pairing, status, stop) {
            Ok(reason) => println!("session ended: {reason}"),
            Err(reason) => eprintln!("session failed: {reason}"),
        }
        if !stop.load(Ordering::SeqCst) {
            announce(&pairing, status);
        }
    }
    Ok(())
}

fn announce(pairing: &Pairing, status: &SharedStatus) {
    let address = local_address();
    println!("waiting for a viewer");
    println!("address: {}", address.as_deref().unwrap_or("unknown"));
    {
        let mut status = status.lock().unwrap();
        status.connected = false;
        status.address = address;
        status.code = pairing.code().map(String::from);
    }
    match pairing.code() {
        Some(code) => println!("code: {code}"),
        None => println!("too many wrong codes: only known viewers, until you start it again"),
    }
}

/// The name that the user gave to this Mac in System Settings.
fn computer_name() -> String {
    Command::new("/usr/sbin/scutil")
        .args(["--get", "ComputerName"])
        .output()
        .ok()
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Mac".into())
}

/// Asks the system which address it would use to go out. Sends nothing.
fn local_address() -> Option<String> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    Some(socket.local_addr().ok()?.ip().to_string())
}

#[cfg(test)]
mod tests {
    use std::net::TcpStream;

    use protocol::secure::{Error, Identity, Refusal, pair};

    use super::*;
    use crate::pairing::tests::Scratch;

    #[test]
    fn stops_pairing_after_too_many_wrong_codes() {
        let scratch = Scratch::new("serve");
        let pairing = scratch.pairing();
        let code = pairing.code().unwrap().to_string();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let status = Arc::new(SharedStatus::default());
        let server = {
            let (stop, shared) = (Arc::clone(&stop), Arc::clone(&status));
            // A refused viewer never reaches the display, so it does not have to exist.
            let display = Display {
                id: 0,
                width: WIDTH,
                height: HEIGHT,
                fps: FPS,
            };
            std::thread::spawn(move || serve(&listener, &display, pairing, &shared, &stop))
        };
        let viewer = Identity::generate().unwrap();
        let attempt = |code: &str| {
            let mut stream = TcpStream::connect(address).unwrap();
            match pair(&mut stream, &viewer, code) {
                Err(Error::Refused(refusal)) => Some(refusal),
                _ => None,
            }
        };
        // The first attempt only ends after the server published its code.
        attempt("wrong");
        assert_eq!(status.lock().unwrap().code.as_ref(), Some(&code));
        let wrong: Vec<_> = (0..4).map(|_| attempt("wrong")).collect();
        let right = attempt(&code);
        stop.store(true, Ordering::SeqCst);
        server.join().unwrap().unwrap();
        assert_eq!(status.lock().unwrap().code, None);
        assert_eq!(wrong, [Some(Refusal::WrongCode); 4]);
        assert_eq!(right, Some(Refusal::PairingClosed));
    }
}
