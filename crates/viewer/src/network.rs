//! Threads that keep the network away from the window and the video.

use std::net::{Shutdown, TcpStream};
#[cfg(windows)]
use std::sync::mpsc::Receiver;
use std::sync::mpsc::{self, Sender};

#[cfg(windows)]
use protocol::HostMessage;
use protocol::ViewerMessage;
use protocol::secure::SecureWriter;

#[cfg(windows)]
use crate::connection;
use crate::connection::Failure;

/// The host stops at 4 unconfirmed frames, so holding more would freeze the image.
#[cfg(windows)]
pub const MAX_HELD_FRAMES: u32 = 3;

/// Sends on its own thread, so a slow network freezes neither the window nor the video.
pub fn send(mut output: SecureWriter<TcpStream>, stream: TcpStream) -> Sender<ViewerMessage> {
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
#[cfg(windows)]
pub fn receive(mut input: connection::Input) -> Receiver<Result<HostMessage, String>> {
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

pub fn confirm(output: &Sender<ViewerMessage>, message: ViewerMessage) -> Result<(), Failure> {
    // The sending thread only stops when it can no longer write.
    let ended = |_| "the connection with the Mac ended".into();
    output.send(message).map_err(ended)
}
