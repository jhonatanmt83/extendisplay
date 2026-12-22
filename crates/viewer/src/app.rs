//! Connects to the host and runs the window and the video threads.

use std::error::Error;
use std::io::{self, BufReader, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpStream};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use protocol::secure::{self, Refusal, SecureReader, SecureWriter, Session};
use protocol::store::Store;
use protocol::{DEFAULT_PORT, HostMessage, SILENCE_LIMIT, ViewerMessage};
use windows::Win32::Media::MediaFoundation::{MF_VERSION, MFSTARTUP_LITE, MFStartup};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::Power::{
    ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
};

use crate::decoder::{Decoder, Picture};
use crate::gpu::Gpu;
use crate::pacing;
use crate::renderer::Renderer;
use crate::window::{Closer, Window};

type Input = SecureReader<BufReader<TcpStream>>;
type Failure = Box<dyn Error + Send + Sync>;

/// The host stops at 4 unconfirmed frames, so holding more would freeze the image.
const MAX_HELD_FRAMES: u32 = 3;

pub fn main() -> ExitCode {
    let result = run();
    if let Err(error) = &result {
        eprintln!("error: {error}");
    }
    // Keeps the message readable when the program was opened with a double click.
    let _ = ask("Press Enter to close");
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

fn run() -> Result<(), Failure> {
    let mut args = std::env::args().skip(1);
    let address = args.next().map_or_else(|| ask("Mac address: "), Ok)?;
    let code = args.next();
    if args.next().is_some() {
        return Err("usage: viewer [ADDRESS [CODE]]".into());
    }
    let address: IpAddr = address
        .trim()
        .parse()
        .map_err(|_| "the address must look like 192.168.1.20")?;

    let address = SocketAddr::new(address, DEFAULT_PORT);
    let folder = std::env::var_os("LOCALAPPDATA").ok_or("no folder for application data")?;
    let mut store = Store::open(&Path::new(&folder).join("Extendisplay"))?;
    let (stream, session) = connect(address, code, &mut store)?;
    let input = BufReader::with_capacity(256 * 1024, stream.try_clone()?);
    let (mut input, mut output) = session.split(input, stream.try_clone()?);
    ViewerMessage::Ready.write(&mut output)?;
    let source = match HostMessage::read(&mut input)? {
        HostMessage::Welcome { width, height } => (width, height),
        HostMessage::Frame { .. } | HostMessage::Ping => {
            return Err("the Mac sent an unexpected message".into());
        }
    };
    println!("connected, {}x{}. Esc closes the image", source.0, source.1);

    let window = Window::open()?;
    let (closer, screen) = (window.closer(), window.size);
    let closing = Arc::new(AtomicBool::new(false));
    let video = {
        let closing = Arc::clone(&closing);
        std::thread::spawn(move || {
            let result = play(input, output, closer, source, screen);
            // Closing the window interrupts the video, which is not an error.
            let expected = closing.load(Ordering::SeqCst);
            closer.close();
            if expected { Ok(()) } else { result }
        })
    };
    unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED) };
    window.run();
    closing.store(true, Ordering::SeqCst);
    let _ = stream.shutdown(Shutdown::Both);
    video.join().map_err(|_| "the video thread crashed")?
}

/// Tries the Macs it knows first, so a repeated command does not spend an attempt.
fn connect(
    address: SocketAddr,
    code: Option<String>,
    store: &mut Store,
) -> Result<(TcpStream, Session), Failure> {
    let open = || -> Result<TcpStream, Failure> {
        let stream = TcpStream::connect_timeout(&address, SILENCE_LIMIT)
            .map_err(|e| format!("could not reach the Mac: {e}"))?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(SILENCE_LIMIT))?;
        Ok(stream)
    };
    for host in store.trusted() {
        let mut stream = open()?;
        match secure::resume(&mut stream, &store.identity, host) {
            Ok(session) => return Ok((stream, session)),
            Err(secure::Error::Refused(Refusal::NotTrusted)) => {}
            Err(error) => return Err(error.into()),
        }
    }
    if !store.trusted().is_empty() {
        println!("warning: this is not a Mac you already paired, or it forgot this computer");
    }
    let code = code.map_or_else(|| ask("Code: "), Ok)?;
    let mut stream = open()?;
    let (session, host) = secure::pair(&mut stream, &store.identity, code.trim())?;
    store.trust(host)?;
    Ok((stream, session))
}

/// Receives on its own thread, so the video thread knows if newer messages are waiting.
/// The host limits how many can wait here.
fn receive(mut input: Input) -> Receiver<Result<HostMessage, String>> {
    let (messages, inbox) = mpsc::channel();
    std::thread::spawn(move || {
        loop {
            let message = HostMessage::read(&mut input)
                .map_err(|e| format!("the connection with the Mac ended: {e}"));
            let ended = message.is_err();
            if messages.send(message).is_err() || ended {
                break;
            }
        }
    });
    inbox
}

fn play(
    input: Input,
    mut output: SecureWriter<TcpStream>,
    window: Closer,
    source: (u32, u32),
    screen: (u32, u32),
) -> Result<(), Failure> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
    }
    let gpu = Gpu::new().map_err(step("open the graphics card"))?;
    let decoder = Decoder::new(&gpu, source).map_err(step("open the video decoder"))?;
    let renderer =
        Renderer::new(&gpu, window.handle(), source, screen).map_err(step("prepare the screen"))?;

    let messages = receive(input);
    let mut held = 0;
    let mut skipped_in_a_row = 0;
    let mut newest: Option<Picture> = None;
    loop {
        let next = match messages.try_recv() {
            Ok(message) => Some(message?),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => return Err("the network thread crashed".into()),
        };
        if pacing::must_show(next.is_some(), skipped_in_a_row)
            && let Some(picture) = newest.take()
        {
            renderer.show(&picture).map_err(step("show a frame"))?;
            held -= 1;
            skipped_in_a_row = 0;
            ViewerMessage::Presented {
                frame: picture.frame,
            }
            .write(&mut output)?;
        }
        let message = match next {
            Some(message) => message,
            None => messages.recv()??,
        };
        let (id, data) = match message {
            HostMessage::Frame { id, data } => (id, data),
            HostMessage::Ping => {
                ViewerMessage::Pong.write(&mut output)?;
                continue;
            }
            _ => return Err("the Mac sent an unexpected message".into()),
        };
        held += 1;
        let mut skipped = Vec::new();
        decoder
            .decode(id, &data, |picture| {
                skipped.extend(newest.replace(picture).map(|old| old.frame));
                Ok(())
            })
            .map_err(step("decode a frame"))?;
        for frame in skipped {
            held -= 1;
            skipped_in_a_row += 1;
            ViewerMessage::Skipped { frame }.write(&mut output)?;
        }
        if held > MAX_HELD_FRAMES {
            return Err(format!("the decoder is holding {held} frames").into());
        }
    }
}

fn step(action: &'static str) -> impl Fn(windows::core::Error) -> Failure {
    move |error| format!("could not {action}: {error}").into()
}

fn ask(prompt: &str) -> io::Result<String> {
    print!("{prompt}");
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(answer)
}
