//! Opens the encrypted connection with a host.

use std::error::Error;
use std::io::BufReader;
use std::net::{SocketAddr, TcpStream};

use protocol::secure::{self, Identity, PublicKey, Refusal, SecureReader, SecureWriter};
use protocol::{HostMessage, SILENCE_LIMIT, ViewerMessage};

pub type Failure = Box<dyn Error + Send + Sync>;

pub type Input = SecureReader<BufReader<TcpStream>>;

pub enum Access {
    /// The two computers already paired.
    Known(PublicKey),
    Code(String),
}

#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
pub struct Connection {
    pub host: PublicKey,
    /// Size of the display in pixels.
    pub size: (u32, u32),
    pub input: Input,
    pub output: SecureWriter<TcpStream>,
    /// The same connection, to close it from another thread.
    pub stream: TcpStream,
}

#[derive(Debug, PartialEq)]
pub enum Problem {
    WrongCode,
    /// The host no longer knows this computer.
    Forgotten,
    Other(String),
}

pub fn connect(
    address: SocketAddr,
    identity: &Identity,
    access: Access,
) -> Result<Connection, Problem> {
    open(address, identity, access).map_err(|error| match error.downcast_ref::<secure::Error>() {
        Some(secure::Error::Refused(Refusal::WrongCode)) => Problem::WrongCode,
        Some(secure::Error::Refused(Refusal::NotTrusted)) => Problem::Forgotten,
        _ => Problem::Other(error.to_string()),
    })
}

fn open(address: SocketAddr, identity: &Identity, access: Access) -> Result<Connection, Failure> {
    let mut stream = TcpStream::connect_timeout(&address, SILENCE_LIMIT)
        .map_err(|e| format!("could not reach the Mac: {e}"))?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(SILENCE_LIMIT))?;
    let (session, host) = match access {
        Access::Known(host) => (secure::resume(&mut stream, identity, &host)?, host),
        Access::Code(code) => secure::pair(&mut stream, identity, &code)?,
    };
    let input = BufReader::with_capacity(256 * 1024, stream.try_clone()?);
    let (mut input, mut output) = session.split(input, stream.try_clone()?);
    ViewerMessage::Ready.write(&mut output)?;
    let HostMessage::Welcome { width, height } = HostMessage::read(&mut input)? else {
        return Err("the Mac sent an unexpected message".into());
    };
    Ok(Connection {
        host,
        size: (width, height),
        input,
        output,
        stream,
    })
}
