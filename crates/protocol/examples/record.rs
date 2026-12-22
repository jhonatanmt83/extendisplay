//! A viewer without a screen: saves the stream to a file and confirms every frame.
//!
//! Usage: `record ADDRESS CODE OUTPUT.h264 SECONDS [DELAY_MS]`

use std::error::Error;
use std::fs::File;
use std::io::{BufReader, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use protocol::{DEFAULT_PORT, HostMessage, VERSION, ViewerMessage};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [address, code, output, seconds, delay @ ..] = args.as_slice() else {
        return Err("usage: record ADDRESS CODE OUTPUT.h264 SECONDS [DELAY_MS]".into());
    };
    let delay = Duration::from_millis(delay.first().map_or(Ok(0), |ms| ms.parse())?);
    let deadline = Instant::now() + Duration::from_secs(seconds.parse::<u32>()?.into());

    let mut stream = TcpStream::connect((address.as_str(), DEFAULT_PORT))?;
    stream.set_nodelay(true)?;
    ViewerMessage::Hello {
        version: VERSION,
        code: code.clone(),
    }
    .write(&mut stream)?;
    let mut input = BufReader::new(stream.try_clone()?);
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
