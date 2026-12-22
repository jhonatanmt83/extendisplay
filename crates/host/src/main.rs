//! Extends the Mac's desktop to a viewer on the local network.
//!
//! Usage: `host [--pattern]`. Run it through `run.sh`, so macOS grants its
//! permissions to this app only and not to the terminal.

mod gate;
mod pairing;
mod session;

use std::io;
use std::net::{Ipv4Addr, TcpListener, UdpSocket};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use capture_poc::test_pattern;
use objc2::MainThreadMarker;
use objc2_core_foundation::CGSize;
use objc2_core_graphics::{CGPreflightScreenCaptureAccess, CGRequestScreenCaptureAccess};
use pairing::Pairing;
use protocol::DEFAULT_PORT;
use session::Display;
use virtual_display_poc::displays::{active_displays, pump, wait_until};
use virtual_display_poc::virtual_display::{Config, VirtualDisplay};

const WIDTH: u32 = 1920;
const HEIGHT: u32 = 1080;
const FPS: i32 = 60;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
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
            "permission missing: enable Extendisplay in System Settings > Privacy & Security > \
             Screen & System Audio Recording, then run it again"
                .into(),
        );
    }

    let main = MainThreadMarker::new().ok_or("not on the main thread")?;
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    ctrlc::set_handler(move || flag.store(true, Ordering::SeqCst)).map_err(|e| e.to_string())?;

    let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, DEFAULT_PORT))
        .map_err(|e| format!("could not listen on port {DEFAULT_PORT}: {e}"))?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let pairing = Pairing::new().map_err(|e| format!("could not create a code: {e}"))?;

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

    let server = {
        let stop = Arc::clone(&stop);
        std::thread::spawn(move || {
            let display = Display {
                id,
                width: WIDTH,
                height: HEIGHT,
                fps: FPS,
            };
            serve(&listener, &display, pairing, &stop)
        })
    };
    // The main thread keeps servicing macOS while the server works.
    while !stop.load(Ordering::SeqCst) && !server.is_finished() {
        pump();
    }
    let result = server.join().map_err(|_| "the server crashed")?;
    drop(window);
    result
}

fn serve(
    listener: &TcpListener,
    display: &Display,
    mut pairing: Pairing,
    stop: &AtomicBool,
) -> Result<(), String> {
    announce(&pairing);
    while !stop.load(Ordering::SeqCst) {
        let (stream, peer) = match listener.accept() {
            Ok(connection) => connection,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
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
        if !pairing::is_local(peer.ip()) {
            eprintln!("refused a viewer outside the local network");
            continue;
        }
        stream.set_nonblocking(false).map_err(|e| e.to_string())?;
        match session::run(&stream, display, &mut pairing, stop) {
            Ok(reason) => println!("session ended: {reason}"),
            Err(reason) => eprintln!("session failed: {reason}"),
        }
        if pairing.exhausted() {
            // A new code would give whoever is guessing five more attempts, without end.
            return Err("too many wrong codes, run it again to get a new one".into());
        }
        if !stop.load(Ordering::SeqCst) {
            announce(&pairing);
        }
    }
    Ok(())
}

fn announce(pairing: &Pairing) {
    let address = local_address().map_or("unknown".into(), |ip| ip.to_string());
    println!("waiting for a viewer");
    println!("address: {address}");
    println!("code: {}", pairing.code());
}

/// Asks the system which address it would use to go out. Sends nothing.
fn local_address() -> io::Result<std::net::IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9))?;
    Ok(socket.local_addr()?.ip())
}

#[cfg(test)]
mod tests {
    use std::net::TcpStream;
    use std::time::Instant;

    use protocol::{HostMessage, Rejection, VERSION, ViewerMessage};

    use super::*;

    #[test]
    fn stops_accepting_after_too_many_wrong_codes() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let server = {
            let stop = Arc::clone(&stop);
            // A rejected viewer never reaches the display, so it does not have to exist.
            let display = Display {
                id: 0,
                width: WIDTH,
                height: HEIGHT,
                fps: FPS,
            };
            std::thread::spawn(move || serve(&listener, &display, Pairing::new().unwrap(), &stop))
        };
        for _ in 0..5 {
            let mut stream = TcpStream::connect(address).unwrap();
            let hello = ViewerMessage::Hello {
                version: VERSION,
                code: "wrong".into(),
            };
            hello.write(&mut stream).unwrap();
            let answer = HostMessage::read(&mut stream).unwrap();
            assert_eq!(answer, HostMessage::Rejected(Rejection::Code));
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while !server.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let stopped_by_itself = server.is_finished();
        stop.store(true, Ordering::SeqCst);
        assert!(server.join().unwrap().is_err() && stopped_by_itself);
    }
}
