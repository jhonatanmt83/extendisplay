//! Shows the display of a connected host in a GTK window until it closes.

mod decoder;
mod events;
mod layer;
mod parameters;
mod window;

use std::net::Shutdown;
use std::sync::mpsc::Sender;

use async_channel::Sender as EventSender;
use protocol::{HostMessage, ViewerMessage};

use crate::connection::{self, Connection, Failure};
use crate::network::{confirm, send};
use decoder::{Decoder, Picture};

/// What the video tells the window.
enum Event {
    Picture(Box<Picture>),
    /// The image cannot continue.
    Failed(Failure),
}

pub fn run(connection: Connection) -> Result<(), Failure> {
    let Connection {
        size,
        input,
        output,
        stream,
        ..
    } = connection;
    // Linux finds the icon with it.
    gtk4::glib::set_prgname(Some("extendisplay"));
    gtk4::init()?;
    let output = send(output, stream.try_clone()?);
    let (events, inbox) = async_channel::unbounded();
    let mut decoder = Decoder::new(size, events.clone())?;
    let video = {
        let output = output.clone();
        std::thread::spawn(move || {
            // Closing the window interrupts this too, when nobody reads the event.
            if let Err(failure) = play(input, &mut decoder, &output) {
                notify(&events, Event::Failed(failure));
            }
        })
    };
    let result = window::run(size, inbox, output);
    let _ = stream.shutdown(Shutdown::Both);
    video.join().map_err(|_| "the video thread crashed")?;
    result
}

fn play(
    mut input: connection::Input,
    decoder: &mut Decoder,
    output: &Sender<ViewerMessage>,
) -> Result<(), Failure> {
    loop {
        let message = HostMessage::read(&mut input)
            .map_err(|e| format!("the connection with the Mac ended: {e}"))?;
        match message {
            HostMessage::Frame { id, data } => decoder.decode(id, data)?,
            HostMessage::Ping => {
                // The host stops sending frames when none comes out, but not this.
                decoder.check()?;
                confirm(output, ViewerMessage::Pong)?;
            }
            _ => return Err("the Mac sent an unexpected message".into()),
        }
    }
}

fn notify(events: &EventSender<Event>, event: Event) {
    // Fails only if the window is already closed.
    let _ = events.try_send(event);
}
