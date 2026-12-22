//! Finds the hosts of the local network.
//!
//! The viewer sends a UDP broadcast and every host answers with its name and
//! identity. Answers are not authenticated: a false one only leads to a
//! connection that fails, because the identity is checked there.

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};

use if_addrs::IfAddr;

use crate::secure::PublicKey;
use crate::{DEFAULT_PORT, VERSION};

const QUESTION: [u8; 5] = *b"XDSP?";
const ANSWER: [u8; 5] = *b"XDSP!";
/// Longer than any answer, so nobody can use a host to amplify traffic.
const QUESTION_LENGTH: usize = 128;
const MAX_NAME: usize = 64;

#[derive(Clone, Debug, PartialEq)]
pub struct Host {
    pub name: String,
    pub address: SocketAddr,
    pub key: PublicKey,
    /// Both programs speak the same version.
    pub compatible: bool,
}

/// Answers one question. Waits for it as long as the socket's read timeout.
pub fn answer_one(socket: &UdpSocket, name: &str, key: &PublicKey, port: u16) -> io::Result<()> {
    let mut question = [0; QUESTION_LENGTH + 1];
    let (length, from) = socket.recv_from(&mut question)?;
    if length != QUESTION_LENGTH || question[..5] != QUESTION || !is_local(from.ip()) {
        return Ok(());
    }
    let mut end = name.len().min(MAX_NAME);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    let answer = [
        &ANSWER,
        VERSION.to_be_bytes().as_slice(),
        &port.to_be_bytes(),
        key,
        &name.as_bytes()[..end],
    ]
    .concat();
    // Nobody else suffers if this computer cannot be reached.
    let _ = socket.send_to(&answer, from);
    Ok(())
}

/// One socket per network, because a broadcast only leaves through one of them.
pub struct Search(Vec<(UdpSocket, SocketAddr)>);

impl Search {
    pub fn new() -> io::Result<Self> {
        let mut sockets = Vec::new();
        for interface in if_addrs::get_if_addrs()? {
            let IfAddr::V4(v4) = interface.addr else {
                continue;
            };
            if let Some(broadcast) = v4.broadcast
                && is_local(v4.ip.into())
                && !v4.ip.is_loopback()
                // An interface can disappear at any moment, so skip the ones that fail.
                && let Ok(socket) = open(v4.ip)
            {
                sockets.push((socket, SocketAddr::new(broadcast.into(), DEFAULT_PORT)));
            }
        }
        Ok(Self(sockets))
    }

    /// Asks a single computer, for networks that block broadcasts.
    pub fn only(target: SocketAddr) -> io::Result<Self> {
        Ok(Self(vec![(open(Ipv4Addr::UNSPECIFIED)?, target)]))
    }

    pub fn ask(&self) {
        let mut question = [0; QUESTION_LENGTH];
        question[..5].copy_from_slice(&QUESTION);
        for (socket, target) in &self.0 {
            // The next question tries again.
            let _ = socket.send_to(&question, target);
        }
    }

    /// Returns the answers that already arrived, without waiting.
    pub fn answers(&self) -> Vec<Host> {
        let mut hosts = Vec::new();
        for (socket, _) in &self.0 {
            let mut answer = [0; QUESTION_LENGTH];
            // Bounded, so a flood cannot keep the caller here.
            for _ in 0..64 {
                match socket.recv_from(&mut answer) {
                    Ok((length, from)) => hosts.extend(parse(&answer[..length], from.ip())),
                    // Windows reports here that a previous target was unreachable.
                    Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {}
                    Err(_) => break,
                }
            }
        }
        hosts
    }
}

fn open(address: Ipv4Addr) -> io::Result<UdpSocket> {
    let socket = UdpSocket::bind((address, 0))?;
    socket.set_broadcast(true)?;
    socket.set_nonblocking(true)?;
    Ok(socket)
}

fn parse(answer: &[u8], from: IpAddr) -> Option<Host> {
    let rest = answer.strip_prefix(&ANSWER)?;
    let (version, rest) = rest.split_first_chunk()?;
    let (port, rest) = rest.split_first_chunk()?;
    let (key, name) = rest.split_first_chunk()?;
    if !is_local(from) || name.len() > MAX_NAME {
        return None;
    }
    let name: String = std::str::from_utf8(name)
        .ok()?
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    Some(Host {
        name,
        address: SocketAddr::new(from, u16::from_be_bytes(*port)),
        key: *key,
        compatible: u16::from_be_bytes(*version) == VERSION,
    })
}

pub fn is_local(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => ip.is_private() || ip.is_link_local() || ip.is_loopback(),
        IpAddr::V6(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn host() -> UdpSocket {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        socket
    }

    #[test]
    fn a_host_answers_with_its_name_and_identity() {
        let socket = host();
        let search = Search::only(socket.local_addr().unwrap()).unwrap();
        search.ask();
        let name = "ñ".repeat(40);
        answer_one(&socket, &name, &[7; 32], 1234).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let expected = Host {
            name: "ñ".repeat(32),
            address: "127.0.0.1:1234".parse().unwrap(),
            key: [7; 32],
            compatible: true,
        };
        assert_eq!(search.answers(), [expected]);
    }

    #[test]
    fn a_host_ignores_other_messages() {
        let socket = host();
        let other = UdpSocket::bind("127.0.0.1:0").unwrap();
        other
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        for message in [&QUESTION[..], &[0; QUESTION_LENGTH], &[0; 500]] {
            other
                .send_to(message, socket.local_addr().unwrap())
                .unwrap();
            // Windows fails when a message does not fit.
            let _ = answer_one(&socket, "Mac", &[7; 32], 1);
            assert!(other.recv_from(&mut [0; 500]).is_err());
        }
    }

    #[test]
    fn a_viewer_ignores_malformed_answers() {
        let local: IpAddr = "192.168.1.5".parse().unwrap();
        let answer = |version: u16, name: &[u8]| {
            [
                &ANSWER,
                version.to_be_bytes().as_slice(),
                &[0, 1],
                &[7; 32],
                name,
            ]
            .concat()
        };
        assert!(parse(&answer(VERSION, b"Mac"), local).unwrap().compatible);
        assert!(
            !parse(&answer(VERSION + 1, b"Mac"), local)
                .unwrap()
                .compatible
        );
        assert_eq!(
            parse(&answer(VERSION, b"M\nac"), local).unwrap().name,
            "Mac"
        );
        assert_eq!(parse(&answer(VERSION, &[0xff]), local), None);
        assert_eq!(parse(&answer(VERSION, &[b'a'; 65]), local), None);
        assert_eq!(parse(&answer(VERSION, b"")[..40], local), None);
        assert_eq!(parse(b"", local), None);
        let outside = "8.8.8.8".parse().unwrap();
        assert_eq!(parse(&answer(VERSION, b"Mac"), outside), None);
    }

    #[test]
    fn only_accepts_local_addresses() {
        for (address, expected) in [
            ("192.168.1.20", true),
            ("10.0.0.5", true),
            ("169.254.3.4", true),
            ("127.0.0.1", true),
            ("8.8.8.8", false),
            ("::1", false),
        ] {
            assert_eq!(is_local(address.parse().unwrap()), expected, "{address}");
        }
    }
}
