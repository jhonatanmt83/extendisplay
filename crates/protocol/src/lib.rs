//! Messages between the host (Mac) and the viewer (Windows or Linux).
//!
//! Every message is a big-endian `u32` body length, then the body: one byte
//! with the message kind, followed by its fields in big-endian order.
//!
//! They travel through the encrypted connection of the `secure` module.

pub mod discovery;
pub mod secure;
pub mod store;

use std::io::{self, Read, Write};
use std::time::Duration;

pub const VERSION: u16 = 6;
pub const DEFAULT_PORT: u16 = 45800;

/// The host sends a `Ping` this often, so silence means the other side is gone.
pub const PING_INTERVAL: Duration = Duration::from_secs(1);
pub const SILENCE_LIMIT: Duration = Duration::from_secs(5);

const MAX_VIEWER_BODY: usize = 256;
const MAX_HOST_BODY: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub enum ViewerMessage {
    /// The first message. It proves that the connection is not a repeated recording.
    Ready,
    /// The frame was handed to the screen.
    Presented {
        frame: u32,
    },
    /// The frame was decoded but not shown, because a newer one was waiting.
    Skipped {
        frame: u32,
    },
    /// Answers a `Ping`.
    Pong,
    Pen(Pen),
    /// The pen is too far to be detected.
    PenAway,
    /// One finger that clicks and drags. Not touching means that it was lifted.
    Finger {
        x: u16,
        y: u16,
        touching: bool,
    },
    /// Where the middle of two fingers is while they scroll.
    Scroll {
        x: u16,
        y: u16,
    },
    ScrollEnd,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pen {
    /// From one edge of the display to the other, over the whole range.
    pub x: u16,
    pub y: u16,
    /// Over the whole range.
    pub pressure: u16,
    /// Degrees from the vertical, positive to the right.
    pub tilt_x: i8,
    /// Degrees from the vertical, positive toward the user.
    pub tilt_y: i8,
    /// False while the pen hovers.
    pub touching: bool,
    /// The side button is pressed.
    pub button: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum HostMessage {
    Welcome {
        width: u32,
        height: u32,
    },
    /// H.264 in Annex B. The first frame of a connection is a keyframe.
    Frame {
        id: u32,
        data: Vec<u8>,
    },
    /// Checks that the viewer is still there.
    Ping,
}

impl ViewerMessage {
    pub fn write(&self, out: &mut impl Write) -> io::Result<()> {
        match self {
            Self::Ready => send(out, 1, &[]),
            Self::Presented { frame } => send(out, 2, &[&frame.to_be_bytes()]),
            Self::Skipped { frame } => send(out, 3, &[&frame.to_be_bytes()]),
            Self::Pong => send(out, 4, &[]),
            Self::Pen(pen) => send(
                out,
                5,
                &[
                    &pen.x.to_be_bytes(),
                    &pen.y.to_be_bytes(),
                    &pen.pressure.to_be_bytes(),
                    &pen.tilt_x.to_be_bytes(),
                    &pen.tilt_y.to_be_bytes(),
                    &[pen.touching.into(), pen.button.into()],
                ],
            ),
            Self::PenAway => send(out, 6, &[]),
            Self::Finger { x, y, touching } => send(
                out,
                7,
                &[&x.to_be_bytes(), &y.to_be_bytes(), &[(*touching).into()]],
            ),
            Self::Scroll { x, y } => send(out, 8, &[&x.to_be_bytes(), &y.to_be_bytes()]),
            Self::ScrollEnd => send(out, 9, &[]),
        }
    }

    pub fn read(input: &mut impl Read) -> io::Result<Self> {
        let body = receive(input, MAX_VIEWER_BODY)?;
        let mut fields = Fields(&body[1..]);
        let message = match body[0] {
            1 => Self::Ready,
            2 => Self::Presented {
                frame: u32::from_be_bytes(fields.take()?),
            },
            3 => Self::Skipped {
                frame: u32::from_be_bytes(fields.take()?),
            },
            4 => Self::Pong,
            5 => Self::Pen(Pen {
                x: u16::from_be_bytes(fields.take()?),
                y: u16::from_be_bytes(fields.take()?),
                pressure: u16::from_be_bytes(fields.take()?),
                tilt_x: i8::from_be_bytes(fields.take()?),
                tilt_y: i8::from_be_bytes(fields.take()?),
                touching: fields.flag()?,
                button: fields.flag()?,
            }),
            6 => Self::PenAway,
            7 => Self::Finger {
                x: u16::from_be_bytes(fields.take()?),
                y: u16::from_be_bytes(fields.take()?),
                touching: fields.flag()?,
            },
            8 => Self::Scroll {
                x: u16::from_be_bytes(fields.take()?),
                y: u16::from_be_bytes(fields.take()?),
            },
            9 => Self::ScrollEnd,
            _ => return Err(invalid("unknown message kind")),
        };
        fields.finish()?;
        Ok(message)
    }
}

impl HostMessage {
    pub fn write(&self, out: &mut impl Write) -> io::Result<()> {
        match self {
            Self::Welcome { width, height } => {
                send(out, 1, &[&width.to_be_bytes(), &height.to_be_bytes()])
            }
            Self::Frame { id, data } => send(out, 3, &[&id.to_be_bytes(), data]),
            Self::Ping => send(out, 4, &[]),
        }
    }

    pub fn read(input: &mut impl Read) -> io::Result<Self> {
        let body = receive(input, MAX_HOST_BODY)?;
        let mut fields = Fields(&body[1..]);
        let message = match body[0] {
            1 => Self::Welcome {
                width: u32::from_be_bytes(fields.take()?),
                height: u32::from_be_bytes(fields.take()?),
            },
            3 => Self::Frame {
                id: u32::from_be_bytes(fields.take()?),
                data: fields.rest().to_vec(),
            },
            4 => Self::Ping,
            _ => return Err(invalid("unknown message kind")),
        };
        fields.finish()?;
        Ok(message)
    }
}

/// Writes the message with a single call, so it is not split into small packets.
fn send(out: &mut impl Write, kind: u8, fields: &[&[u8]]) -> io::Result<()> {
    let length = 1 + fields.iter().map(|field| field.len()).sum::<usize>();
    if length > MAX_HOST_BODY {
        return Err(invalid("the message is too long"));
    }
    let mut message = Vec::with_capacity(4 + length);
    message.extend_from_slice(&(length as u32).to_be_bytes());
    message.push(kind);
    for field in fields {
        message.extend_from_slice(field);
    }
    out.write_all(&message)
}

/// The returned body has at least the kind byte.
fn receive(input: &mut impl Read, max: usize) -> io::Result<Vec<u8>> {
    let mut length = [0; 4];
    input.read_exact(&mut length)?;
    let length = u32::from_be_bytes(length) as usize;
    if length == 0 || length > max {
        return Err(invalid("invalid message length"));
    }
    let mut body = vec![0; length];
    input.read_exact(&mut body)?;
    Ok(body)
}

struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn take<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        let (field, rest) = self
            .0
            .split_first_chunk()
            .ok_or_else(|| invalid("the message is too short"))?;
        self.0 = rest;
        Ok(*field)
    }

    fn flag(&mut self) -> io::Result<bool> {
        match self.take()? {
            [0] => Ok(false),
            [1] => Ok(true),
            _ => Err(invalid("a flag is neither on nor off")),
        }
    }

    fn rest(&mut self) -> &'a [u8] {
        std::mem::take(&mut self.0)
    }

    fn finish(self) -> io::Result<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(invalid("the message is too long"))
        }
    }
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewer_messages_survive_the_trip() {
        let messages = [
            ViewerMessage::Ready,
            ViewerMessage::Presented { frame: 70_000 },
            ViewerMessage::Skipped { frame: 70_001 },
            ViewerMessage::Pong,
            ViewerMessage::Pen(Pen {
                x: 1,
                y: 65_535,
                pressure: 40_000,
                tilt_x: -60,
                tilt_y: 45,
                touching: true,
                button: false,
            }),
            ViewerMessage::Pen(Pen {
                button: true,
                ..Pen::default()
            }),
            ViewerMessage::PenAway,
            ViewerMessage::Finger {
                x: 3,
                y: 60_000,
                touching: true,
            },
            ViewerMessage::Scroll { x: 60_000, y: 4 },
            ViewerMessage::ScrollEnd,
        ];
        let mut wire = Vec::new();
        for message in &messages {
            message.write(&mut wire).unwrap();
        }
        let mut wire = wire.as_slice();
        for message in &messages {
            assert_eq!(&ViewerMessage::read(&mut wire).unwrap(), message);
        }
        assert!(wire.is_empty());
    }

    #[test]
    fn host_messages_survive_the_trip() {
        let messages = [
            HostMessage::Welcome {
                width: 1920,
                height: 1080,
            },
            HostMessage::Frame {
                id: 7,
                data: vec![0, 0, 0, 1, 0x65],
            },
            HostMessage::Ping,
        ];
        let mut wire = Vec::new();
        for message in &messages {
            message.write(&mut wire).unwrap();
        }
        let mut wire = wire.as_slice();
        for message in &messages {
            assert_eq!(&HostMessage::read(&mut wire).unwrap(), message);
        }
        assert!(wire.is_empty());
    }

    #[test]
    fn rejects_malformed_viewer_messages() {
        for wire in [
            // Empty, oversized, unknown kind, short and long.
            &[0, 0, 0, 0][..],
            &[0xff, 0xff, 0xff, 0xff],
            &[0, 0, 0, 1, 99],
            &[0, 0, 0, 3, 2, 0, 0],
            &[0, 0, 0, 6, 2, 0, 0, 0, 0, 0],
            // A pen that neither touches nor hovers.
            &[0, 0, 0, 11, 5, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0],
        ] {
            let error = ViewerMessage::read(&mut &wire[..]).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{wire:?}");
        }
    }
}
