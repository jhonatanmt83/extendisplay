//! What the host is doing, shared between the server and the menu.

use std::sync::Mutex;

#[derive(Clone, Default, PartialEq)]
pub struct Status {
    pub connected: bool,
    pub address: Option<String>,
    /// `None` when pairing is closed.
    pub code: Option<String>,
    /// False until the user lets this app control the Mac.
    pub pen: bool,
}

pub type SharedStatus = Mutex<Status>;

impl Status {
    /// Lines of the menu.
    pub fn lines(&self) -> Vec<String> {
        let mut lines = self.connection();
        if !self.pen {
            lines.push("Pen off: allow Extendisplay in Privacy & Security > Accessibility".into());
        }
        lines
    }

    fn connection(&self) -> Vec<String> {
        if self.connected {
            return vec!["Connected".into()];
        }
        let address = self.address.as_deref().unwrap_or("no network");
        let code = match &self.code {
            Some(code) => format!("Code for a new computer: {code}"),
            None => "Too many wrong codes: quit and open again to pair".into(),
        };
        vec![
            "Waiting for your other computer".into(),
            code,
            format!("Address: {address}"),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_the_code_only_while_it_is_useful() {
        let mut status = Status {
            connected: false,
            address: Some("192.168.1.2".into()),
            code: Some("012345".into()),
            pen: true,
        };
        assert!(status.lines()[1].ends_with("012345"));
        assert_eq!(status.lines()[2], "Address: 192.168.1.2");
        status.connected = true;
        assert_eq!(status.lines(), ["Connected"]);
        status.pen = false;
        assert!(status.lines()[1].starts_with("Pen off"));
        status.connected = false;
        status.code = None;
        assert!(status.lines()[1].starts_with("Too many wrong codes"));
    }
}
