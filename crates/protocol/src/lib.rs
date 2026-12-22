//! Messages between the host (Mac) and the viewer (Windows).
//!
//! Every message is a big-endian `u32` body length, then the body: one byte
//! with the message kind, followed by its fields in big-endian order.
//!
//! The connection is not encrypted. Use it on a trusted local network only.

use std::io::{self, Read, Write};
use std::time::Duration;

pub const VERSION: u16 = 3;
pub const DEFAULT_PORT: u16 = 45800;

/// The host sends a `Ping` this often, so silence means the other side is gone.
pub const PING_INTERVAL: Duration = Duration::from_secs(1);
pub const SILENCE_LIMIT: Duration = Duration::from_secs(5);

/// Small, because the host reads the first one before it knows the peer.
const MAX_VIEWER_BODY: usize = 256;
const MAX_HOST_BODY: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub enum ViewerMessage {
    Hello {
        version: u16,
        code: String,
    },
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
}

#[derive(Clone, Debug, PartialEq)]
pub enum HostMessage {
    Welcome {
        width: u32,
        height: u32,
    },
    Rejected(Rejection),
    /// H.264 in Annex B. The first frame of a connection is a keyframe.
    Frame {
        id: u32,
        data: Vec<u8>,
    },
    /// Checks that the viewer is still there.
    Ping,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Rejection {
    Version,
    Code,
}

impl ViewerMessage {
    pub fn write(&self, out: &mut impl Write) -> io::Result<()> {
        match self {
            Self::Hello { version, code } => {
                send(out, 1, &[&version.to_be_bytes(), code.as_bytes()])
            }
            Self::Presented { frame } => send(out, 2, &[&frame.to_be_bytes()]),
            Self::Skipped { frame } => send(out, 3, &[&frame.to_be_bytes()]),
            Self::Pong => send(out, 4, &[]),
        }
    }

    pub fn read(input: &mut impl Read) -> io::Result<Self> {
        let body = receive(input, MAX_VIEWER_BODY)?;
        let mut fields = Fields(&body[1..]);
        let message = match body[0] {
            1 => Self::Hello {
                version: u16::from_be_bytes(fields.take()?),
                code: String::from_utf8(fields.rest().to_vec())
                    .map_err(|_| invalid("the code is not text"))?,
            },
            2 => Self::Presented {
                frame: u32::from_be_bytes(fields.take()?),
            },
            3 => Self::Skipped {
                frame: u32::from_be_bytes(fields.take()?),
            },
            4 => Self::Pong,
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
            Self::Rejected(Rejection::Version) => send(out, 2, &[&[1]]),
            Self::Rejected(Rejection::Code) => send(out, 2, &[&[2]]),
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
            2 => Self::Rejected(match fields.take()? {
                [1] => Rejection::Version,
                [2] => Rejection::Code,
                _ => return Err(invalid("unknown rejection")),
            }),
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
            ViewerMessage::Hello {
                version: VERSION,
                code: "123456".into(),
            },
            ViewerMessage::Presented { frame: 70_000 },
            ViewerMessage::Skipped { frame: 70_001 },
            ViewerMessage::Pong,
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
            HostMessage::Rejected(Rejection::Version),
            HostMessage::Rejected(Rejection::Code),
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
            // Empty, oversized, unknown kind, short, long, and not text.
            &[0, 0, 0, 0][..],
            &[0xff, 0xff, 0xff, 0xff],
            &[0, 0, 0, 1, 9],
            &[0, 0, 0, 3, 2, 0, 0],
            &[0, 0, 0, 6, 2, 0, 0, 0, 0, 0],
            &[0, 0, 0, 4, 1, 0, 1, 0xff],
        ] {
            let error = ViewerMessage::read(&mut &wire[..]).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{wire:?}");
        }
    }
}
