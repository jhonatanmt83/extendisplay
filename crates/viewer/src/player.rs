//! Shows the display of a connected host until the window closes.

use std::net::{Shutdown, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

use protocol::secure::SecureWriter;
use protocol::{HostMessage, ViewerMessage};
use windows::Win32::Media::MediaFoundation::{MF_VERSION, MFSTARTUP_LITE, MFStartup};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::Power::{
    ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
};

use crate::connection::{self, Connection, Failure};
use crate::decoder::{Decoder, Picture};
use crate::gpu::Gpu;
use crate::layout::{Rect, fit, locate};
use crate::pacing;
use crate::pen::translate;
use crate::renderer::Renderer;
use crate::touch::{Gesture, Touch};
use crate::window::{Closer, Input, Window};

/// The host stops at 4 unconfirmed frames, so holding more would freeze the image.
const MAX_HELD_FRAMES: u32 = 3;

pub fn run(connection: Connection) -> Result<(), Failure> {
    let Connection {
        size,
        input,
        output,
        stream,
        ..
    } = connection;
    let window = Window::open()?;
    let (closer, screen) = (window.closer(), window.size);
    let output = send(output, stream.try_clone()?);
    let commands = output.clone();
    let closing = Arc::new(AtomicBool::new(false));
    let video = {
        let closing = Arc::clone(&closing);
        std::thread::spawn(move || {
            let result = play(input, output, closer, size, screen);
            // Closing the window interrupts the video, which is not an error.
            let expected = closing.load(Ordering::SeqCst);
            closer.close();
            if expected { Ok(()) } else { result }
        })
    };
    unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED) };
    let image = fit(size, screen);
    let mut touch = Touch::default();
    window.run(move |input| {
        let gestures = match input {
            Input::Pen(_) => touch.pen(true),
            Input::PenAway => touch.pen(false),
            Input::Finger {
                id,
                point,
                touching,
            } => touch.finger(id, point, touching),
            Input::FingerCancelled(id) => touch.cancel(id),
        };
        // First ends what the fingers were doing, then moves the pen.
        let fingers = gestures.into_iter().map(|gesture| message(gesture, image));
        let pen = match input {
            Input::Pen(reading) => Some(ViewerMessage::Pen(translate(&reading, image))),
            Input::PenAway => Some(ViewerMessage::PenAway),
            Input::Finger { .. } | Input::FingerCancelled(_) => None,
        };
        for message in fingers.chain(pen) {
            // Fails only if the connection ended, and the video thread reports that.
            let _ = commands.send(message);
        }
    });
    unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
    closing.store(true, Ordering::SeqCst);
    let _ = stream.shutdown(Shutdown::Both);
    video.join().map_err(|_| "the video thread crashed")?
}

fn message(gesture: Gesture, image: Rect) -> ViewerMessage {
    let finger = |point, touching| {
        let (x, y) = locate(image, point);
        ViewerMessage::Finger { x, y, touching }
    };
    match gesture {
        Gesture::Press(point) | Gesture::Drag(point) => finger(point, true),
        Gesture::Lift(point) => finger(point, false),
        Gesture::Scroll(point) => {
            let (x, y) = locate(image, point);
            ViewerMessage::Scroll { x, y }
        }
        Gesture::ScrollEnd => ViewerMessage::ScrollEnd,
    }
}

/// Sends on its own thread, so a slow network freezes neither the window nor the video.
fn send(mut output: SecureWriter<TcpStream>, stream: TcpStream) -> Sender<ViewerMessage> {
    let (messages, outbox) = mpsc::channel::<ViewerMessage>();
    std::thread::spawn(move || {
        for message in outbox {
            if message.write(&mut output).is_err() {
                // Ends the reading side too.
                let _ = stream.shutdown(Shutdown::Both);
                break;
            }
        }
    });
    messages
}

/// Receives on its own thread, so the video thread knows if newer messages are waiting.
/// The host limits how many can wait here.
fn receive(mut input: connection::Input) -> Receiver<Result<HostMessage, String>> {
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
    input: connection::Input,
    output: Sender<ViewerMessage>,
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
            confirm(
                &output,
                ViewerMessage::Presented {
                    frame: picture.frame,
                },
            )?;
        }
        let message = match next {
            Some(message) => message,
            None => messages.recv()??,
        };
        let (id, data) = match message {
            HostMessage::Frame { id, data } => (id, data),
            HostMessage::Ping => {
                confirm(&output, ViewerMessage::Pong)?;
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
            confirm(&output, ViewerMessage::Skipped { frame })?;
        }
        if held > MAX_HELD_FRAMES {
            return Err(format!("the decoder is holding {held} frames").into());
        }
    }
}

fn confirm(output: &Sender<ViewerMessage>, message: ViewerMessage) -> Result<(), Failure> {
    // The sending thread only stops when it can no longer write.
    let ended = |_| "the connection with the Mac ended".into();
    output.send(message).map_err(ended)
}

fn step(action: &'static str) -> impl Fn(windows::core::Error) -> Failure {
    move |error| format!("could not {action}: {error}").into()
}
