//! Keeps the list of hosts that are answering now.

use std::time::{Duration, Instant};

use protocol::discovery::Host;
use protocol::secure::PublicKey;

pub const ASK_INTERVAL: Duration = Duration::from_secs(2);
/// A host can miss some questions, for example on a busy Wi-Fi network.
const FORGET_AFTER: Duration = Duration::from_secs(7);

#[derive(Default)]
pub struct Found(Vec<(Host, Instant)>);

impl Found {
    /// A host reachable through several networks keeps its first address.
    pub fn update(&mut self, answers: Vec<Host>, now: Instant) {
        for host in answers {
            match self.0.iter_mut().find(|(known, _)| known.key == host.key) {
                Some((known, seen)) if known.address == host.address => {
                    (*known, *seen) = (host, now);
                }
                Some(_) => {}
                None => self.0.push((host, now)),
            }
        }
        self.0
            .retain(|(_, seen)| now.duration_since(*seen) < FORGET_AFTER);
        self.0
            .sort_by(|(a, _), (b, _)| (&a.name, a.key).cmp(&(&b.name, b.key)));
    }

    /// Lets another address of the same host take its place.
    pub fn forget(&mut self, key: &PublicKey) {
        self.0.retain(|(host, _)| host.key != *key);
    }

    pub fn hosts(&self) -> impl Iterator<Item = &Host> {
        self.0.iter().map(|(host, _)| host)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(name: &str, key: u8, address: &str) -> Host {
        Host {
            name: name.into(),
            address: address.parse().unwrap(),
            key: [key; 32],
            compatible: true,
        }
    }

    #[test]
    fn lists_each_host_once_until_it_stops_answering() {
        let (mut found, start) = (Found::default(), Instant::now());
        let (studio, wired) = (
            host("Studio", 2, "192.168.1.2:1"),
            host("Air", 1, "192.168.1.3:1"),
        );
        let wifi = host("Air", 1, "192.168.1.4:1");
        found.update(vec![studio, wired.clone(), wifi.clone()], start);
        let names: Vec<_> = found.hosts().map(|h| h.name.as_str()).collect();
        assert_eq!(names, ["Air", "Studio"]);
        assert_eq!(found.hosts().next(), Some(&wired));

        found.update(vec![wired], start + FORGET_AFTER - ASK_INTERVAL);
        found.update(vec![wifi.clone()], start + FORGET_AFTER);
        assert_eq!(found.hosts().count(), 1);
        // The wired address stopped answering, so the other one takes its place.
        found.update(vec![], start + FORGET_AFTER * 2);
        found.update(vec![wifi.clone()], start + FORGET_AFTER * 2);
        assert_eq!(found.hosts().collect::<Vec<_>>(), [&wifi]);
        // So does another address after a failed connection.
        found.forget(&wifi.key);
        assert_eq!(found.hosts().count(), 0);
    }
}
