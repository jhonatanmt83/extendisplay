//! Encrypted connection between a viewer and a host.
//!
//! - Pairing: both sides derive a key from the short code with SPAKE2, so a
//!   recorded or intercepted connection does not allow guessing the code later.
//!   That key protects a Noise XX handshake, where each side learns the
//!   identity of the other.
//! - Resuming: a Noise IK handshake between two identities that already met.
//!
//! The host answers every handshake step with a status byte. It is not
//! authenticated: whoever controls the network can always break the connection.

use std::fmt;
use std::io::{self, Read, Write};
use std::sync::Arc;

use snow::{Builder, HandshakeState, StatelessTransportState};
use spake2::{Ed25519Group, Identity as Role, Password, Spake2};

use crate::VERSION;

const MAGIC: [u8; 4] = *b"XDSP";
const PAIR: u8 = 1;
const RESUME: u8 = 2;
const PAIR_PATTERN: &str = "Noise_XXpsk0_25519_ChaChaPoly_BLAKE2s";
const RESUME_PATTERN: &str = "Noise_IK_25519_ChaChaPoly_BLAKE2s";

/// Limits what a peer without credentials can make this side store.
const MAX_HANDSHAKE_MESSAGE: usize = 256;
const MAX_RECORD: usize = 65535;
const TAG: usize = 16;

pub type PublicKey = [u8; 32];

/// The permanent keys of this computer.
pub struct Identity {
    private: [u8; 32],
    public: PublicKey,
}

impl Identity {
    pub fn generate() -> io::Result<Self> {
        let keys = Builder::new(parse(PAIR_PATTERN)?)
            .generate_keypair()
            .map_err(io::Error::other)?;
        Self::from_bytes(&[keys.private, keys.public].concat())
            .ok_or_else(|| io::Error::other("unexpected key length"))
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let (private, public) = bytes.split_first_chunk()?;
        Some(Self {
            private: *private,
            public: public.try_into().ok()?,
        })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        [self.private, self.public].concat()
    }

    pub fn public(&self) -> &PublicKey {
        &self.public
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Refusal {
    Version,
    PairingClosed,
    WrongCode,
    NotTrusted,
}

impl Refusal {
    const ALL: [(u8, Self); 4] = [
        (1, Self::Version),
        (2, Self::PairingClosed),
        (3, Self::WrongCode),
        (4, Self::NotTrusted),
    ];
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Version => "the two programs have different versions",
            Self::PairingClosed => "pairing is closed, start the host again to get a new code",
            Self::WrongCode => "wrong code",
            Self::NotTrusted => "the two computers are not paired",
        })
    }
}

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    /// On the host, the refusal it sent. On the viewer, the one it received.
    Refused(Refusal),
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => error.fmt(f),
            Self::Refused(refusal) => refusal.fmt(f),
        }
    }
}

impl std::error::Error for Error {}

/// Decides who can connect to the host.
pub trait Gatekeeper {
    /// Spends one attempt and returns the code, or `None` if pairing is closed.
    fn pairing_code(&mut self) -> Option<String>;
    fn trusts(&self, viewer: &PublicKey) -> bool;
}

pub enum Accepted {
    Paired(PublicKey),
    Resumed,
}

/// Viewer side of the first connection. Returns the identity of the host.
pub fn pair(
    stream: &mut (impl Read + Write),
    identity: &Identity,
    code: &str,
) -> Result<(Session, PublicKey), Error> {
    let opening = opening(PAIR);
    stream.write_all(&opening)?;
    let (exchange, message) = Spake2::<Ed25519Group>::start_a(
        &Password::new(code),
        &Role::new(b"viewer"),
        &Role::new(b"host"),
    );
    send(stream, &message)?;
    let key = finish_exchange(exchange, &receive_answer(stream)?)?;

    let mut noise = Builder::new(parse(PAIR_PATTERN)?)
        .psk(0, &key)
        .and_then(|b| b.local_private_key(&identity.private))
        .and_then(|b| b.prologue(&opening))
        .and_then(Builder::build_initiator)
        .map_err(invalid)?;
    send_step(stream, &mut noise)?;
    read_step(&mut noise, &receive_answer(stream)?)?;
    send_step(stream, &mut noise)?;
    let host = remote_key(&noise)?;
    Ok((Session::new(noise)?, host))
}

/// Viewer side of the next connections.
pub fn resume(
    stream: &mut (impl Read + Write),
    identity: &Identity,
    host: &PublicKey,
) -> Result<Session, Error> {
    let opening = opening(RESUME);
    stream.write_all(&opening)?;
    let mut noise = Builder::new(parse(RESUME_PATTERN)?)
        .local_private_key(&identity.private)
        .and_then(|b| b.remote_public_key(host))
        .and_then(|b| b.prologue(&opening))
        .and_then(Builder::build_initiator)
        .map_err(invalid)?;
    send_step(stream, &mut noise)?;
    read_step(&mut noise, &receive_answer(stream)?)?;
    Ok(Session::new(noise)?)
}

/// Host side of both. A recorded `resume` can be replayed up to this point, so
/// wait for a message through the session before trusting that the viewer is there.
pub fn accept(
    stream: &mut (impl Read + Write),
    identity: &Identity,
    gatekeeper: &mut impl Gatekeeper,
) -> Result<(Session, Accepted), Error> {
    let mut opening = [0; 7];
    stream.read_exact(&mut opening)?;
    if opening[..4] != MAGIC {
        return Err(invalid("not a viewer").into());
    }
    if opening[4..6] != VERSION.to_be_bytes() {
        // Closing with this unread would discard the refusal on its way.
        receive(stream)?;
        return Err(refuse(stream, Refusal::Version));
    }
    match opening[6] {
        PAIR => accept_pairing(stream, identity, gatekeeper, &opening),
        RESUME => accept_resume(stream, identity, gatekeeper, &opening),
        _ => Err(invalid("unknown connection mode").into()),
    }
}

fn accept_pairing(
    stream: &mut (impl Read + Write),
    identity: &Identity,
    gatekeeper: &mut impl Gatekeeper,
    opening: &[u8],
) -> Result<(Session, Accepted), Error> {
    let theirs = receive(stream)?;
    // Spent before answering, because the answer is enough to check one guess.
    let Some(code) = gatekeeper.pairing_code() else {
        return Err(refuse(stream, Refusal::PairingClosed));
    };
    let (exchange, ours) = Spake2::<Ed25519Group>::start_b(
        &Password::new(code),
        &Role::new(b"viewer"),
        &Role::new(b"host"),
    );
    let key = finish_exchange(exchange, &theirs)?;
    answer(stream, &ours)?;

    let mut noise = Builder::new(parse(PAIR_PATTERN)?)
        .psk(0, &key)
        .and_then(|b| b.local_private_key(&identity.private))
        .and_then(|b| b.prologue(opening))
        .and_then(Builder::build_responder)
        .map_err(invalid)?;
    if read_step(&mut noise, &receive(stream)?).is_err() {
        return Err(refuse(stream, Refusal::WrongCode));
    }
    answer_step(stream, &mut noise)?;
    read_step(&mut noise, &receive(stream)?)?;
    let viewer = remote_key(&noise)?;
    Ok((Session::new(noise)?, Accepted::Paired(viewer)))
}

fn accept_resume(
    stream: &mut (impl Read + Write),
    identity: &Identity,
    gatekeeper: &mut impl Gatekeeper,
    opening: &[u8],
) -> Result<(Session, Accepted), Error> {
    let mut noise = Builder::new(parse(RESUME_PATTERN)?)
        .local_private_key(&identity.private)
        .and_then(|b| b.prologue(opening))
        .and_then(Builder::build_responder)
        .map_err(invalid)?;
    // It fails if the viewer was looking for another host.
    if read_step(&mut noise, &receive(stream)?).is_err() || !gatekeeper.trusts(&remote_key(&noise)?)
    {
        return Err(refuse(stream, Refusal::NotTrusted));
    }
    answer_step(stream, &mut noise)?;
    Ok((Session::new(noise)?, Accepted::Resumed))
}

/// Keys of an established connection.
pub struct Session(Arc<StatelessTransportState>);

impl Session {
    fn new(noise: HandshakeState) -> io::Result<Self> {
        Ok(Self(Arc::new(
            noise.into_stateless_transport_mode().map_err(invalid)?,
        )))
    }

    /// Can be called only once, because repeating a counter would break the encryption.
    pub fn split<R: Read, W: Write>(
        self,
        input: R,
        output: W,
    ) -> (SecureReader<R>, SecureWriter<W>) {
        (
            SecureReader {
                input,
                keys: Arc::clone(&self.0),
                counter: 0,
                plain: Vec::new(),
                used: 0,
            },
            SecureWriter {
                output,
                keys: self.0,
                counter: 0,
            },
        )
    }
}

pub struct SecureReader<R> {
    input: R,
    keys: Arc<StatelessTransportState>,
    counter: u64,
    plain: Vec<u8>,
    used: usize,
}

impl<R> SecureReader<R> {
    pub fn get_mut(&mut self) -> &mut R {
        &mut self.input
    }
}

impl<R: Read> Read for SecureReader<R> {
    /// An altered, repeated or missing record is an `InvalidData` error.
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        while self.used == self.plain.len() {
            let mut length = [0; 2];
            self.input.read_exact(&mut length)?;
            let mut record = vec![0; usize::from(u16::from_be_bytes(length))];
            self.input.read_exact(&mut record)?;
            self.plain.resize(record.len(), 0);
            self.used = 0;
            let length = self
                .keys
                .read_message(self.counter, &record, &mut self.plain)
                .inspect_err(|_| self.plain.clear())
                .map_err(invalid)?;
            self.plain.truncate(length);
            self.counter += 1;
        }
        let count = buffer.len().min(self.plain.len() - self.used);
        buffer[..count].copy_from_slice(&self.plain[self.used..self.used + count]);
        self.used += count;
        Ok(count)
    }
}

pub struct SecureWriter<W> {
    output: W,
    keys: Arc<StatelessTransportState>,
    counter: u64,
}

impl<W: Write> Write for SecureWriter<W> {
    /// Sends everything with a single call. After an error, the connection is unusable.
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let chunks = buffer.chunks(MAX_RECORD - TAG);
        let mut records = vec![0; buffer.len() + chunks.len() * (2 + TAG)];
        let mut rest = records.as_mut_slice();
        for chunk in chunks {
            let (record, next) = rest.split_at_mut(2 + chunk.len() + TAG);
            record[..2].copy_from_slice(&((chunk.len() + TAG) as u16).to_be_bytes());
            self.keys
                .write_message(self.counter, chunk, &mut record[2..])
                .map_err(invalid)?;
            self.counter += 1;
            rest = next;
        }
        self.output.write_all(&records)?;
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

/// Also part of the Noise handshake, so altering it breaks the connection.
fn opening(mode: u8) -> [u8; 7] {
    let mut opening = [0; 7];
    opening[..4].copy_from_slice(&MAGIC);
    opening[4..6].copy_from_slice(&VERSION.to_be_bytes());
    opening[6] = mode;
    opening
}

fn finish_exchange(exchange: Spake2<Ed25519Group>, theirs: &[u8]) -> io::Result<[u8; 32]> {
    let key = exchange
        .finish(theirs)
        .map_err(|_| invalid("invalid key exchange"))?;
    key.try_into()
        .map_err(|_| invalid("invalid key exchange length"))
}

fn remote_key(noise: &HandshakeState) -> io::Result<PublicKey> {
    noise
        .get_remote_static()
        .and_then(|key| key.try_into().ok())
        .ok_or_else(|| invalid("the other side has no identity"))
}

fn step_message(noise: &mut HandshakeState) -> io::Result<Vec<u8>> {
    let mut message = vec![0; MAX_HANDSHAKE_MESSAGE];
    let length = noise.write_message(&[], &mut message).map_err(invalid)?;
    message.truncate(length);
    Ok(message)
}

fn read_step(noise: &mut HandshakeState, message: &[u8]) -> io::Result<()> {
    noise
        .read_message(message, &mut [0; MAX_HANDSHAKE_MESSAGE])
        .map(drop)
        .map_err(invalid)
}

fn send_step(stream: &mut impl Write, noise: &mut HandshakeState) -> io::Result<()> {
    send(stream, &step_message(noise)?)
}

fn answer_step(stream: &mut impl Write, noise: &mut HandshakeState) -> io::Result<()> {
    answer(stream, &step_message(noise)?)
}

fn send(stream: &mut impl Write, message: &[u8]) -> io::Result<()> {
    let length = (message.len() as u16).to_be_bytes();
    stream.write_all(&[&length, message].concat())
}

fn receive(stream: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut length = [0; 2];
    stream.read_exact(&mut length)?;
    let length = usize::from(u16::from_be_bytes(length));
    if length > MAX_HANDSHAKE_MESSAGE {
        return Err(invalid("the handshake message is too long"));
    }
    let mut message = vec![0; length];
    stream.read_exact(&mut message)?;
    Ok(message)
}

fn answer(stream: &mut impl Write, message: &[u8]) -> io::Result<()> {
    stream.write_all(&[0])?;
    send(stream, message)
}

fn refuse(stream: &mut impl Write, refusal: Refusal) -> Error {
    let status = Refusal::ALL.into_iter().find(|(_, r)| *r == refusal);
    let status = status.expect("every refusal has a status").0;
    match stream.write_all(&[status]) {
        Ok(()) => Error::Refused(refusal),
        Err(error) => Error::Io(error),
    }
}

fn receive_answer(stream: &mut impl Read) -> Result<Vec<u8>, Error> {
    let mut status = [0];
    stream.read_exact(&mut status)?;
    if status[0] == 0 {
        return Ok(receive(stream)?);
    }
    match Refusal::ALL.into_iter().find(|(s, _)| *s == status[0]) {
        Some((_, refusal)) => Err(Error::Refused(refusal)),
        None => Err(invalid("unknown answer").into()),
    }
}

fn parse(pattern: &str) -> io::Result<snow::params::NoiseParams> {
    pattern.parse().map_err(invalid)
}

fn invalid(reason: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

#[cfg(test)]
mod tests {
    use std::net::{TcpListener, TcpStream};

    use super::*;

    struct Door {
        code: Option<&'static str>,
        trusted: Vec<PublicKey>,
        attempts: u32,
    }

    impl Gatekeeper for Door {
        fn pairing_code(&mut self) -> Option<String> {
            self.attempts += 1;
            self.code.map(String::from)
        }

        fn trusts(&self, viewer: &PublicKey) -> bool {
            self.trusted.contains(viewer)
        }
    }

    fn door(code: Option<&'static str>, trusted: &[&Identity]) -> Door {
        Door {
            code,
            trusted: trusted.iter().map(|i| *i.public()).collect(),
            attempts: 0,
        }
    }

    /// Runs both sides over a real socket.
    fn connect<V: Send>(
        host: &Identity,
        door: &mut Door,
        viewer: impl FnOnce(&mut TcpStream) -> V + Send,
    ) -> (Result<(Session, Accepted), Error>, V) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::scope(|scope| {
            let viewer = scope.spawn(move || viewer(&mut TcpStream::connect(address).unwrap()));
            let (mut stream, _) = listener.accept().unwrap();
            let accepted = accept(&mut stream, host, door);
            drop(stream);
            (accepted, viewer.join().unwrap())
        })
    }

    fn sessions() -> (Session, Session) {
        let (host, viewer) = (Identity::generate().unwrap(), Identity::generate().unwrap());
        let (accepted, resumed) = connect(&host, &mut door(None, &[&viewer]), |stream| {
            resume(stream, &viewer, host.public())
        });
        (accepted.unwrap().0, resumed.unwrap())
    }

    #[test]
    fn pairing_teaches_both_identities() {
        let (host, viewer) = (Identity::generate().unwrap(), Identity::generate().unwrap());
        let mut door = door(Some("012345"), &[]);
        let (accepted, paired) =
            connect(&host, &mut door, |stream| pair(stream, &viewer, "012345"));
        assert!(matches!(accepted, Ok((_, Accepted::Paired(key))) if key == *viewer.public()));
        assert_eq!(paired.unwrap().1, *host.public());
        assert_eq!(door.attempts, 1);
    }

    #[test]
    fn a_wrong_code_is_refused_and_spends_an_attempt() {
        let (host, viewer) = (Identity::generate().unwrap(), Identity::generate().unwrap());
        let mut door = door(Some("012345"), &[]);
        let (accepted, paired) =
            connect(&host, &mut door, |stream| pair(stream, &viewer, "012346"));
        assert!(matches!(accepted, Err(Error::Refused(Refusal::WrongCode))));
        assert!(matches!(paired, Err(Error::Refused(Refusal::WrongCode))));
        assert_eq!(door.attempts, 1);
    }

    #[test]
    fn leaving_after_the_first_answer_still_spends_an_attempt() {
        let host = Identity::generate().unwrap();
        let mut door = door(Some("012345"), &[]);
        let (accepted, _) = connect(&host, &mut door, |stream| {
            stream.write_all(&opening(PAIR)).unwrap();
            let (_, message) = Spake2::<Ed25519Group>::start_a(
                &Password::new("012345"),
                &Role::new(b"viewer"),
                &Role::new(b"host"),
            );
            send(stream, &message).unwrap();
            receive_answer(stream).unwrap();
        });
        assert!(accepted.is_err());
        assert_eq!(door.attempts, 1);
    }

    #[test]
    fn closed_pairing_refuses_even_the_right_code() {
        let (host, viewer) = (Identity::generate().unwrap(), Identity::generate().unwrap());
        let (accepted, paired) = connect(&host, &mut door(None, &[]), |stream| {
            pair(stream, &viewer, "012345").map(drop)
        });
        assert!(accepted.is_err());
        assert!(matches!(
            paired,
            Err(Error::Refused(Refusal::PairingClosed))
        ));
    }

    #[test]
    fn only_a_trusted_viewer_can_resume() {
        let (host, viewer) = (Identity::generate().unwrap(), Identity::generate().unwrap());
        let stranger = Identity::generate().unwrap();
        for (identity, expected) in [(&viewer, true), (&stranger, false)] {
            let mut door = door(Some("012345"), &[&viewer]);
            let (accepted, resumed) = connect(&host, &mut door, |stream| {
                resume(stream, identity, host.public())
            });
            assert_eq!(accepted.is_ok(), expected);
            assert_eq!(resumed.is_ok(), expected);
            assert_eq!(door.attempts, 0);
        }
    }

    #[test]
    fn a_viewer_rejects_another_host() {
        let (host, viewer) = (Identity::generate().unwrap(), Identity::generate().unwrap());
        let impostor = Identity::generate().unwrap();
        let (accepted, resumed) = connect(&impostor, &mut door(None, &[&viewer]), |stream| {
            resume(stream, &viewer, host.public())
        });
        assert!(accepted.is_err());
        assert!(resumed.is_err());
    }

    #[test]
    fn another_version_is_refused() {
        let host = Identity::generate().unwrap();
        let (accepted, answer) = connect(&host, &mut door(None, &[]), |stream| {
            let mut opening = opening(RESUME);
            opening[5] ^= 1;
            stream.write_all(&opening).unwrap();
            send(stream, &[0; 96]).unwrap();
            // The host has already closed its side.
            std::thread::sleep(std::time::Duration::from_millis(50));
            receive_answer(stream)
        });
        assert!(matches!(accepted, Err(Error::Refused(Refusal::Version))));
        assert!(matches!(answer, Err(Error::Refused(Refusal::Version))));
    }

    #[test]
    fn long_messages_survive_and_are_not_readable_on_the_wire() {
        let (host, viewer) = sessions();
        let text: Vec<u8> = b"private text ".repeat(20_000);
        let mut wire = Vec::new();
        let (_, mut writer) = host.split(io::empty(), &mut wire);
        writer.write_all(&text).unwrap();
        writer.write_all(b"end").unwrap();
        assert!(!wire.windows(7).any(|w| w == b"private"));

        let (mut reader, _) = viewer.split(wire.as_slice(), io::sink());
        let mut received = vec![0; text.len() + 3];
        reader.read_exact(&mut received).unwrap();
        assert!(received.starts_with(&text) && received.ends_with(b"end"));
    }

    #[test]
    fn altered_repeated_or_missing_records_are_errors() {
        let (host, viewer) = sessions();
        let mut wire = Vec::new();
        let (_, mut writer) = host.split(io::empty(), &mut wire);
        writer.write_all(b"one").unwrap();
        writer.write_all(b"two").unwrap();
        let record = wire.len() / 2;
        let mut altered = wire.clone();
        altered[3] ^= 1;
        let repeated = [&wire[..record], &wire[..record]].concat();
        let missing = wire[record..].to_vec();
        for wire in [altered, repeated, missing] {
            let mut reader = SecureReader {
                input: wire.as_slice(),
                keys: Arc::clone(&viewer.0),
                counter: 0,
                plain: Vec::new(),
                used: 0,
            };
            let error = reader.read_exact(&mut [0; 6]).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        }
    }
}
