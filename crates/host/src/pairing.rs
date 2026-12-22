//! A six-digit code that the viewer must send first.

use std::fs::File;
use std::io::{self, Read};
use std::net::IpAddr;

const ATTEMPTS: u32 = 5;

pub struct Pairing {
    code: String,
    attempts_left: u32,
}

impl Pairing {
    pub fn new() -> io::Result<Self> {
        let mut random = [0; 8];
        File::open("/dev/urandom")?.read_exact(&mut random)?;
        Ok(Self::with_code(format!(
            "{:06}",
            u64::from_ne_bytes(random) % 1_000_000
        )))
    }

    fn with_code(code: String) -> Self {
        Self {
            code,
            attempts_left: ATTEMPTS,
        }
    }

    pub fn code(&self) -> &str {
        &self.code
    }

    pub fn accepts(&mut self, code: &str) -> bool {
        if self.exhausted() {
            return false;
        }
        let accepted = code == self.code;
        if !accepted {
            self.attempts_left -= 1;
        }
        accepted
    }

    /// After too many wrong codes, only a new pairing can accept a viewer.
    pub fn exhausted(&self) -> bool {
        self.attempts_left == 0
    }
}

pub fn is_local(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => ip.is_private() || ip.is_link_local() || ip.is_loopback(),
        IpAddr::V6(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_six_digits() {
        let pairing = Pairing::new().unwrap();
        assert_eq!(pairing.code().len(), 6);
        assert!(pairing.code().bytes().all(|b| b.is_ascii_digit()));
    }

    #[test]
    fn stops_accepting_after_too_many_wrong_codes() {
        let mut pairing = Pairing::with_code("012345".into());
        for _ in 0..ATTEMPTS - 1 {
            assert!(!pairing.accepts("12345"));
        }
        assert!(pairing.accepts("012345"));
        assert!(!pairing.accepts(""));
        assert!(pairing.exhausted());
        assert!(!pairing.accepts("012345"));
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
