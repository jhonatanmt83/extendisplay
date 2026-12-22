//! A host without a Mac: sends a recorded stream at 60 fps and prints what the viewer answers.
//!
//! Usage: `replay STREAM.h264 CODE`
//! The stream needs an access unit delimiter before each frame.

use std::collections::HashMap;
use std::error::Error;
use std::io::{BufReader, ErrorKind};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use protocol::secure::{self, Gatekeeper, Identity, PublicKey};
use protocol::{DEFAULT_PORT, HostMessage, ViewerMessage, discovery};

const DELIMITER: [u8; 5] = [0, 0, 0, 1, 9];
/// The real host stops here too.
const MAX_UNCONFIRMED: usize = 4;

struct Door {
    code: String,
    known: Vec<PublicKey>,
}

impl Gatekeeper for Door {
    fn pairing_code(&mut self) -> Option<String> {
        Some(self.code.clone())
    }

    fn trusts(&self, viewer: &PublicKey) -> bool {
        self.known.contains(viewer)
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [stream, code] = args.as_slice() else {
        return Err("usage: replay STREAM.h264 CODE".into());
    };
    let data = std::fs::read(stream)?;
    let starts: Vec<_> = (0..data.len())
        .filter(|&at| data[at..].starts_with(&DELIMITER))
        .chain([data.len()])
        .collect();
    let frames: Vec<_> = starts.windows(2).map(|w| &data[w[0]..w[1]]).collect();
    println!("{} frames", frames.len());

    let identity = Identity::generate()?;
    let key = *identity.public();
    let questions = UdpSocket::bind(("0.0.0.0", DEFAULT_PORT))?;
    std::thread::spawn(move || {
        while discovery::answer_one(&questions, "Replay", &key, DEFAULT_PORT).is_ok() {}
    });
    let mut door = Door {
        code: code.clone(),
        known: Vec::new(),
    };
    let listener = TcpListener::bind(("0.0.0.0", DEFAULT_PORT))?;
    for stream in listener.incoming() {
        if let Err(error) = serve(stream?, &identity, &mut door, &frames) {
            println!("ended: {error}");
        }
    }
    Ok(())
}

fn serve(
    mut stream: TcpStream,
    identity: &Identity,
    door: &mut Door,
    frames: &[&[u8]],
) -> Result<(), Box<dyn Error>> {
    stream.set_nodelay(true)?;
    let (session, accepted) = secure::accept(&mut stream, identity, door)?;
    if let secure::Accepted::Paired(viewer) = accepted {
        door.known.push(viewer);
    }
    let (mut input, mut output) =
        session.split(BufReader::new(stream.try_clone()?), stream.try_clone()?);
    HostMessage::Welcome {
        width: 1920,
        height: 1080,
    }
    .write(&mut output)?;

    let sent = Arc::new(Mutex::new(HashMap::new()));
    let waiting = Arc::clone(&sent);
    let answers = std::thread::spawn(move || {
        let (mut delays, mut skipped) = (Vec::new(), 0);
        let error = loop {
            match ViewerMessage::read(&mut input) {
                Ok(ViewerMessage::Presented { frame }) => {
                    let start: Option<Instant> = waiting.lock().unwrap().remove(&frame);
                    delays.extend(start.map(|start| start.elapsed()));
                }
                Ok(ViewerMessage::Skipped { frame }) => {
                    waiting.lock().unwrap().remove(&frame);
                    skipped += 1;
                }
                Ok(ViewerMessage::Ready | ViewerMessage::Pong) => {}
                Ok(other) => println!("{other:?}"),
                Err(error) => break error,
            }
        };
        delays.sort();
        let at = |part: usize| delays.get(delays.len() * part / 100);
        println!(
            "presented {}, skipped {skipped}, delay p50 {:?} p95 {:?}",
            delays.len(),
            at(50),
            at(95)
        );
        if error.kind() != ErrorKind::UnexpectedEof {
            println!("stopped reading: {error}");
        }
    });

    let mut stalled = 0;
    let result = (0u32..)
        .zip(frames.iter().cycle())
        .try_for_each(|(id, data)| {
            std::thread::sleep(Duration::from_micros(16_667));
            // Every frame is needed to decode the next one, so waits instead of dropping it.
            while sent.lock().unwrap().len() >= MAX_UNCONFIRMED && !answers.is_finished() {
                stalled += 1;
                std::thread::sleep(Duration::from_millis(1));
            }
            sent.lock().unwrap().insert(id, Instant::now());
            let data = data.to_vec();
            HostMessage::Frame { id, data }.write(&mut output)
        });
    answers.join().map_err(|_| "the reading thread crashed")?;
    println!("stalled {stalled} ms");
    Ok(result?)
}
