//! Connects to the host and runs the window and the video threads.

use std::error::Error;
use std::io::{self, BufReader, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpStream};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use protocol::{DEFAULT_PORT, HostMessage, Rejection, VERSION, ViewerMessage};
use windows::Win32::Media::MediaFoundation::{MF_VERSION, MFSTARTUP_LITE, MFStartup};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::Power::{
    ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
};

use crate::decoder::Decoder;
use crate::gpu::Gpu;
use crate::renderer::Renderer;
use crate::window::{Closer, Window};

type Failure = Box<dyn Error + Send + Sync>;

const TIMEOUT: Duration = Duration::from_secs(5);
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
    let code = args.next().map_or_else(|| ask("Code: "), Ok)?;
    let address: IpAddr = address
        .trim()
        .parse()
        .map_err(|_| "the address must look like 192.168.1.20")?;

    let mut stream = TcpStream::connect_timeout(&SocketAddr::new(address, DEFAULT_PORT), TIMEOUT)
        .map_err(|e| format!("could not reach the Mac: {e}"))?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    ViewerMessage::Hello {
        version: VERSION,
        code: code.trim().to_string(),
    }
    .write(&mut stream)?;
    let mut input = BufReader::with_capacity(256 * 1024, stream.try_clone()?);
    let source = match HostMessage::read(&mut input)? {
        HostMessage::Welcome { width, height } => (width, height),
        HostMessage::Rejected(Rejection::Code) => return Err("wrong code".into()),
        HostMessage::Rejected(Rejection::Version) => {
            return Err("the Mac runs another version".into());
        }
        HostMessage::Frame { .. } => return Err("the Mac sent an unexpected message".into()),
    };
    stream.set_read_timeout(None)?;
    println!("connected, {}x{}. Esc closes the image", source.0, source.1);

    let window = Window::open()?;
    let (closer, screen) = (window.closer(), window.size);
    let closing = Arc::new(AtomicBool::new(false));
    let video = {
        let (closing, output) = (Arc::clone(&closing), stream.try_clone()?);
        std::thread::spawn(move || {
            let result = play(input, output, closer, source, screen);
            closer.close();
            // Closing the window interrupts the video, which is not an error.
            if closing.load(Ordering::SeqCst) {
                Ok(())
            } else {
                result
            }
        })
    };
    unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED) };
    window.run();
    closing.store(true, Ordering::SeqCst);
    let _ = stream.shutdown(Shutdown::Both);
    video.join().map_err(|_| "the video thread crashed")?
}

fn play(
    mut input: BufReader<TcpStream>,
    mut output: TcpStream,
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

    let mut held = 0;
    loop {
        let message = HostMessage::read(&mut input)
            .map_err(|e| format!("the connection with the Mac ended: {e}"))?;
        let HostMessage::Frame { id, data } = message else {
            return Err("the Mac sent an unexpected message".into());
        };
        held += 1;
        let mut shown = Vec::new();
        decoder
            .decode(id, &data, |picture| {
                renderer.show(&picture)?;
                shown.push(picture.frame);
                Ok(())
            })
            .map_err(step("show a frame"))?;
        for frame in shown {
            held -= 1;
            ViewerMessage::Presented { frame }.write(&mut output)?;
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
