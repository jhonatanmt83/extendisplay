//! A viewer without a screen: saves the stream to a file and confirms every frame.
//!
//! Usage: `record ADDRESS KEYS_FOLDER CODE OUTPUT.h264 SECONDS [DELAY_MS]`
//! A `-` as the code connects without one, to a host that already knows this folder.

use std::error::Error;
use std::fs::File;
use std::io::{BufReader, Write};
use std::net::TcpStream;
use std::path::Path;
use std::time::{Duration, Instant};

use protocol::store::Store;
use protocol::{DEFAULT_PORT, HostMessage, ViewerMessage, secure};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [address, folder, code, output, seconds, delay @ ..] = args.as_slice() else {
        return Err("usage: record ADDRESS KEYS_FOLDER CODE OUTPUT.h264 SECONDS [DELAY_MS]".into());
    };
    let delay = Duration::from_millis(delay.first().map_or(Ok(0), |ms| ms.parse())?);
    let deadline = Instant::now() + Duration::from_secs(seconds.parse::<u32>()?.into());

    let mut store = Store::open(Path::new(folder))?;
    let mut stream = TcpStream::connect((address.as_str(), DEFAULT_PORT))?;
    stream.set_nodelay(true)?;
    let session = if code == "-" {
        let host = store.trusted().last().ok_or("no known host")?;
        secure::resume(&mut stream, &store.identity, host)?
    } else {
        let (session, host) = secure::pair(&mut stream, &store.identity, code)?;
        store.trust(host)?;
        session
    };
    let (mut input, mut stream) = session.split(BufReader::new(stream.try_clone()?), stream);
    ViewerMessage::Ready.write(&mut stream)?;

    let mut file = File::create(output)?;
    let mut frames = 0;
    while Instant::now() < deadline {
        match HostMessage::read(&mut input)? {
            HostMessage::Frame { id, data } => {
                file.write_all(&data)?;
                frames += 1;
                std::thread::sleep(delay);
                ViewerMessage::Presented { frame: id }.write(&mut stream)?;
            }
            HostMessage::Ping => ViewerMessage::Pong.write(&mut stream)?,
            other => println!("{other:?}"),
        }
    }
    println!("{frames} frames");
    Ok(())
}
