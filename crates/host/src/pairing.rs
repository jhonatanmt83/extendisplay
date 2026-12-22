//! Who can connect: viewers that send the code once, and are remembered.

use std::fs::File;
use std::io::{self, Read};
use std::net::IpAddr;
use std::sync::Arc;

use protocol::secure::{Gatekeeper, Identity, PublicKey};
use protocol::store::Store;

const ATTEMPTS: u32 = 5;

pub struct Pairing {
    store: Store,
    code: String,
    attempts_left: u32,
}

impl Pairing {
    pub fn new(store: Store) -> io::Result<Self> {
        Ok(Self {
            store,
            code: random_code()?,
            attempts_left: ATTEMPTS,
        })
    }

    pub fn identity(&self) -> Arc<Identity> {
        Arc::clone(&self.store.identity)
    }

    /// After too many attempts there is no code until the user starts the host
    /// again. A new one would give whoever is guessing more attempts, without end.
    pub fn code(&self) -> Option<&str> {
        (self.attempts_left > 0).then_some(&self.code)
    }

    /// Trusts a viewer that knew the code. Each code pairs one viewer.
    pub fn remember(&mut self, viewer: PublicKey) -> io::Result<()> {
        self.store.trust(viewer)?;
        self.code = random_code()?;
        self.attempts_left = ATTEMPTS;
        Ok(())
    }
}

impl Gatekeeper for Pairing {
    fn pairing_code(&mut self) -> Option<String> {
        let code = self.code()?.to_string();
        self.attempts_left -= 1;
        Some(code)
    }

    fn trusts(&self, viewer: &PublicKey) -> bool {
        self.store.trusted().contains(viewer)
    }
}

fn random_code() -> io::Result<String> {
    let mut random = [0; 8];
    File::open("/dev/urandom")?.read_exact(&mut random)?;
    Ok(format!("{:06}", u64::from_ne_bytes(random) % 1_000_000))
}

pub fn is_local(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => ip.is_private() || ip.is_link_local() || ip.is_loopback(),
        IpAddr::V6(_) => false,
    }
}

#[cfg(test)]
pub mod tests {
    use std::path::PathBuf;

    use super::*;

    /// A pairing whose files disappear with the test.
    pub struct Scratch(PathBuf);

    impl Scratch {
        pub fn new(name: &str) -> Self {
            let name = format!("extendisplay-host-{name}-{}", std::process::id());
            Self(std::env::temp_dir().join(name))
        }

        pub fn pairing(&self) -> Pairing {
            Pairing::new(Store::open(&self.0).unwrap()).unwrap()
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn generates_six_digits() {
        let scratch = Scratch::new("digits");
        let pairing = scratch.pairing();
        let code = pairing.code().unwrap();
        assert_eq!(code.len(), 6);
        assert!(code.bytes().all(|b| b.is_ascii_digit()));
    }

    #[test]
    fn closes_after_too_many_attempts() {
        let scratch = Scratch::new("attempts");
        let mut pairing = scratch.pairing();
        for _ in 0..ATTEMPTS {
            assert!(pairing.pairing_code().is_some());
        }
        assert_eq!(pairing.pairing_code(), None);
        assert_eq!(pairing.code(), None);
    }

    #[test]
    fn remembers_a_viewer_and_changes_the_code() {
        let scratch = Scratch::new("remember");
        let mut pairing = scratch.pairing();
        let used = pairing.pairing_code().unwrap();
        assert!(!pairing.trusts(&[7; 32]));
        pairing.remember([7; 32]).unwrap();
        assert!(pairing.trusts(&[7; 32]));
        assert_ne!(pairing.code(), Some(used.as_str()));
        assert!(scratch.pairing().trusts(&[7; 32]));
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
