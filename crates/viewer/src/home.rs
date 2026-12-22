//! The window where the user chooses a Mac.

use std::net::{IpAddr, SocketAddr};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Button, CentralPanel, Color32, CornerRadius, Frame, Layout, Margin, RichText,
    Spinner, Stroke, TextEdit, Ui, Vec2,
};
use protocol::DEFAULT_PORT;
use protocol::discovery::{Host, Search};
use protocol::secure::PublicKey;
use protocol::store::Store;

use crate::connection::{self, Access, Connection, Problem};
use crate::finder::{ASK_INTERVAL, Found};

const ACCENT: Color32 = Color32::from_rgb(0xff, 0x8a, 0x3d);
const BACKGROUND: Color32 = Color32::from_rgb(0x17, 0x18, 0x1c);
const CARD: Color32 = Color32::from_rgb(0x23, 0x25, 0x2b);
const FAINT: Color32 = Color32::from_rgb(0xa0, 0xa4, 0xae);
const ERROR: Color32 = Color32::from_rgb(0xff, 0x9b, 0x94);
/// Comfortable for a finger or the pen.
const TOUCH: f32 = 44.0;
const CODE_LENGTH: usize = 6;
/// How long a typed address can take to answer.
const ANSWER_LIMIT: Duration = Duration::from_secs(5);

/// Where the window leaves the connection when it closes.
pub type Outcome = Arc<Mutex<Option<Connection>>>;

pub struct Home {
    store: Store,
    outcome: Outcome,
    searches: Vec<Search>,
    asked: Option<Instant>,
    found: Found,
    message: Option<String>,
    /// The Mac that waits for its code, and what the user typed.
    pairing: Option<(PublicKey, String)>,
    /// Macs that refused this computer although it remembers them.
    forgotten: Vec<PublicKey>,
    connecting: Option<(PublicKey, Receiver<Result<Connection, Problem>>)>,
    address: Option<String>,
    /// A typed address that has not answered yet.
    awaited: Option<(IpAddr, Instant)>,
}

enum Action {
    Connect(Host, Access),
    AskCode(PublicKey),
    Cancel,
}

impl Home {
    pub fn new(
        store: Store,
        searches: Vec<Search>,
        outcome: Outcome,
        message: Option<String>,
    ) -> Self {
        Self {
            store,
            outcome,
            searches,
            asked: None,
            found: Found::default(),
            message,
            pairing: None,
            forgotten: Vec::new(),
            connecting: None,
            address: None,
            awaited: None,
        }
    }

    pub fn style(context: &egui::Context) {
        context.set_theme(egui::Theme::Dark);
        context.all_styles_mut(|style| {
            style.spacing.item_spacing = Vec2::new(10.0, 10.0);
            style.spacing.button_padding = Vec2::new(18.0, 8.0);
            style.visuals.panel_fill = BACKGROUND;
            style.visuals.selection.bg_fill = ACCENT.gamma_multiply(0.5);
            for state in [
                &mut style.visuals.widgets.inactive,
                &mut style.visuals.widgets.hovered,
                &mut style.visuals.widgets.active,
            ] {
                state.corner_radius = CornerRadius::same(8);
            }
            for font in style.text_styles.values_mut() {
                font.size *= 1.25;
            }
        });
    }

    pub fn show(&mut self, ui: &mut Ui) {
        self.search();
        if self.receive_connection() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
        // Answers and connections arrive without any input from the user.
        ui.ctx().request_repaint_after(Duration::from_millis(250));

        let panel = Frame::new().fill(BACKGROUND).inner_margin(Margin::same(28));
        CentralPanel::default().frame(panel).show(ui, |ui| {
            ui.label(RichText::new("Extendisplay").size(28.0).strong());
            ui.label(RichText::new("Choose the Mac you want to extend").color(FAINT));
            ui.add_space(12.0);
            if let Some(message) = &self.message {
                ui.label(RichText::new(message).color(ERROR));
            }

            let hosts: Vec<Host> = self.found.hosts().cloned().collect();
            let mut action = None;
            egui::ScrollArea::vertical().show(ui, |ui| {
                for host in &hosts {
                    action = self.card(ui, host).or(action.take());
                }
                if hosts.is_empty() {
                    ui.horizontal(|ui| {
                        ui.add(Spinner::new().color(ACCENT));
                        ui.label("Looking for your Mac…");
                    });
                    let hint = "Open Extendisplay on the Mac and use the same network.";
                    ui.label(RichText::new(hint).color(FAINT));
                }
                ui.add_space(8.0);
                self.manual_address(ui);
            });
            match action {
                Some(Action::Connect(host, access)) => self.connect(&host, access),
                Some(Action::AskCode(key)) => {
                    self.message = None;
                    self.pairing = Some((key, String::new()));
                }
                Some(Action::Cancel) => self.pairing = None,
                None => {}
            }
        });
    }

    fn card(&mut self, ui: &mut Ui, host: &Host) -> Option<Action> {
        let known = self.store.trusted().contains(&host.key) && !self.forgotten.contains(&host.key);
        let connecting = matches!(&self.connecting, Some((key, _)) if *key == host.key);
        let busy = self.connecting.is_some();
        let mut action = None;
        let card = Frame::new()
            .fill(CARD)
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(16));
        card.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new(&host.name).size(19.0).strong());
                    let state = match (host.compatible, known) {
                        (false, _) => "Another version: update both programs",
                        (true, true) => "Paired",
                        (true, false) => "New",
                    };
                    ui.label(RichText::new(state).color(FAINT));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if connecting {
                        ui.add(Spinner::new().color(ACCENT).size(24.0));
                        ui.label("Connecting…");
                    } else if host.compatible
                        && !matches!(&self.pairing, Some((key, _)) if *key == host.key)
                        && ui.add_enabled(!busy, primary("Connect")).clicked()
                    {
                        action = Some(if known {
                            Action::Connect(host.clone(), Access::Known(host.key))
                        } else {
                            Action::AskCode(host.key)
                        });
                    }
                });
            });
            if let Some((key, code)) = &mut self.pairing
                && *key == host.key
                && !connecting
            {
                ui.label(RichText::new("Type the 6 numbers that the Mac shows").color(FAINT));
                ui.horizontal(|ui| {
                    let field = TextEdit::singleline(code)
                        // Leaves room for spaces in a pasted code.
                        .char_limit(CODE_LENGTH * 2)
                        .font(egui::FontId::monospace(24.0))
                        .desired_width(130.0);
                    let field = ui.add(field);
                    code.retain(|c| c.is_ascii_digit());
                    code.truncate(CODE_LENGTH);
                    if code.is_empty() && ui.memory(|m| m.focused().is_none()) {
                        field.request_focus();
                    }
                    let complete = code.len() == CODE_LENGTH;
                    let enter =
                        field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                    let clicked = ui.add_enabled(complete && !busy, primary("Pair")).clicked();
                    if complete && !busy && (clicked || enter) {
                        action = Some(Action::Connect(host.clone(), Access::Code(code.clone())));
                    } else if ui.add(secondary("Cancel")).clicked() {
                        action = Some(Action::Cancel);
                    }
                });
            }
        });
        action
    }

    /// For networks that block the search.
    fn manual_address(&mut self, ui: &mut Ui) {
        let Some(address) = &mut self.address else {
            if ui.add(secondary("My Mac is not listed")).clicked() {
                self.address = Some(String::new());
            }
            return;
        };
        ui.label(RichText::new("Type the address that the Mac shows").color(FAINT));
        let mut search = None;
        ui.horizontal(|ui| {
            let field = TextEdit::singleline(address)
                .hint_text("192.168.1.20")
                .desired_width(200.0);
            ui.add(field);
            let target = address.trim().parse::<IpAddr>().ok();
            if ui
                .add_enabled(target.is_some(), secondary("Search"))
                .clicked()
            {
                search = target;
            }
        });
        if let Some(target) = search {
            match Search::only(SocketAddr::new(target, DEFAULT_PORT)) {
                Ok(search) => {
                    self.searches.push(search);
                    self.asked = None;
                    self.address = None;
                    self.message = None;
                    self.awaited = Some((target, Instant::now()));
                }
                Err(e) => self.message = Some(format!("Could not search: {e}")),
            }
        }
    }

    fn search(&mut self) {
        let now = Instant::now();
        if self.asked.is_none_or(|asked| now - asked >= ASK_INTERVAL) {
            self.searches.iter().for_each(Search::ask);
            self.asked = Some(now);
        }
        let answers: Vec<Host> = self.searches.iter().flat_map(Search::answers).collect();
        if let Some((address, since)) = self.awaited {
            if answers.iter().any(|host| host.address.ip() == address) {
                self.awaited = None;
            } else if now - since >= ANSWER_LIMIT {
                self.awaited = None;
                self.message = Some(format!("No Mac answered at {address}."));
            }
        }
        self.found.update(answers, now);
    }

    fn connect(&mut self, host: &Host, access: Access) {
        let (sender, result) = mpsc::channel();
        let (address, identity) = (host.address, Arc::clone(&self.store.identity));
        std::thread::spawn(move || {
            // Fails only if the window was closed.
            let _ = sender.send(connection::connect(address, &identity, access));
        });
        self.message = None;
        self.connecting = Some((host.key, result));
    }

    /// Returns true when there is a connection to show.
    fn receive_connection(&mut self) -> bool {
        let Some((key, result)) = &self.connecting else {
            return false;
        };
        let key = *key;
        let result = match result.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => Err(Problem::Other("unexpected error".into())),
        };
        self.connecting = None;
        match result {
            Ok(connection) => {
                self.pairing = None;
                self.forgotten.retain(|host| *host != key);
                if connection.host != key {
                    self.message = Some("Another Mac answered. Try again.".into());
                    return false;
                }
                if let Err(e) = self.store.trust(key) {
                    self.message = Some(format!("Could not remember the Mac: {e}"));
                    return false;
                }
                *self.outcome.lock().unwrap() = Some(connection);
                return true;
            }
            Err(Problem::WrongCode) => {
                self.message = Some("Wrong code. Check the numbers on the Mac.".into());
                self.pairing = Some((key, String::new()));
            }
            Err(Problem::Forgotten) => {
                self.message = Some("The Mac does not remember this computer. Pair again.".into());
                self.forgotten.push(key);
                self.pairing = Some((key, String::new()));
            }
            Err(Problem::Other(reason)) => {
                self.found.forget(&key);
                self.message = Some(format!("Could not connect: {reason}"));
            }
        }
        false
    }
}

impl eframe::App for Home {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        self.show(ui);
    }
}

fn primary(text: &str) -> Button<'_> {
    Button::new(RichText::new(text).color(Color32::BLACK).strong())
        .fill(ACCENT)
        .min_size(Vec2::new(110.0, TOUCH))
}

fn secondary(text: &str) -> Button<'_> {
    Button::new(text)
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::new(1.0, FAINT))
        .min_size(Vec2::new(0.0, TOUCH))
}

#[cfg(test)]
mod tests {
    use std::net::{TcpListener, UdpSocket};
    use std::path::PathBuf;
    use std::time::Duration;

    use eframe::egui::accesskit::Role;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use protocol::HostMessage;
    use protocol::discovery::answer_one;
    use protocol::secure::{Accepted, Gatekeeper, Identity, accept};

    use super::*;

    struct Door(Vec<PublicKey>);

    impl Gatekeeper for Door {
        fn pairing_code(&mut self) -> Option<String> {
            Some("123456".into())
        }

        fn trusts(&self, viewer: &PublicKey) -> bool {
            self.0.contains(viewer)
        }
    }

    /// A Mac on the loopback network, without a display.
    fn start_host(identity: Identity, trusted: Vec<PublicKey>) -> Search {
        let key = *identity.public();
        start_host_announcing(key, identity, trusted)
    }

    fn start_host_announcing(
        key: PublicKey,
        identity: Identity,
        trusted: Vec<PublicKey>,
    ) -> Search {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let search = Search::only(socket.local_addr().unwrap()).unwrap();
        std::thread::spawn(move || while answer_one(&socket, "Studio", &key, port).is_ok() {});
        std::thread::spawn(move || {
            let mut door = Door(trusted);
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let Ok((session, accepted)) = accept(&mut stream, &identity, &mut door) else {
                    continue;
                };
                if let Accepted::Paired(viewer) = accepted {
                    door.0.push(viewer);
                }
                let (_, mut writer) = session.split(std::io::empty(), stream);
                let (width, height) = (1920, 1080);
                HostMessage::Welcome { width, height }
                    .write(&mut writer)
                    .unwrap();
            }
        });
        search
    }

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let name = format!("extendisplay-viewer-{name}-{}", std::process::id());
            Self(std::env::temp_dir().join(name))
        }

        fn store(&self) -> Store {
            Store::open(&self.0).unwrap()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn open(store: Store, search: Search) -> (Harness<'static, Home>, Outcome) {
        let outcome = Outcome::default();
        let home = Home::new(store, vec![search], Outcome::clone(&outcome), None);
        let harness = Harness::builder()
            .with_size(Vec2::new(560.0, 480.0))
            .build_ui_state(|ui, home: &mut Home| home.show(ui), home);
        (harness, outcome)
    }

    fn wait_for(harness: &mut Harness<'_, Home>, ready: impl Fn(&Harness<'_, Home>) -> bool) {
        for _ in 0..200 {
            harness.step();
            if ready(harness) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the window never got there");
    }

    fn shows(text: &'static str) -> impl Fn(&Harness<'_, Home>) -> bool {
        move |harness| harness.query_by_label(text).is_some()
    }

    fn type_code(harness: &mut Harness<'_, Home>, code: &str) {
        harness.get_by_role(Role::TextInput).focus();
        harness.step();
        harness.get_by_role(Role::TextInput).type_text(code);
        harness.step();
        harness.get_by_label("Pair").click();
    }

    #[test]
    fn pairs_with_the_code_and_then_connects_with_one_click() {
        let folder = Folder::new("pairs");
        let host = Identity::generate().unwrap();
        let key = *host.public();
        let search = start_host(host, vec![]);
        let (mut harness, outcome) = open(folder.store(), search);

        wait_for(&mut harness, shows("New"));
        harness.get_by_label("Connect").click();
        wait_for(&mut harness, shows("Pair"));
        type_code(&mut harness, "000000");
        wait_for(
            &mut harness,
            shows("Wrong code. Check the numbers on the Mac."),
        );
        assert!(outcome.lock().unwrap().is_none());
        type_code(&mut harness, "123 456");
        wait_for(&mut harness, |_| outcome.lock().unwrap().is_some());
        let connection = outcome.lock().unwrap().take().unwrap();
        assert_eq!((connection.host, connection.size), (key, (1920, 1080)));
        assert_eq!(folder.store().trusted(), [key]);

        harness.get_by_label("Paired");
        harness.get_by_label("Connect").click();
        wait_for(&mut harness, |_| outcome.lock().unwrap().is_some());
    }

    #[test]
    fn says_when_a_typed_address_does_not_answer() {
        let folder = Folder::new("silent");
        let silent = UdpSocket::bind("127.0.0.1:0").unwrap();
        let search = Search::only(silent.local_addr().unwrap()).unwrap();
        let (mut harness, _) = open(folder.store(), search);
        let long_ago = Instant::now() - ANSWER_LIMIT;
        harness.state_mut().awaited = Some(("127.0.0.1".parse().unwrap(), long_ago));
        wait_for(&mut harness, shows("No Mac answered at 127.0.0.1."));
    }

    #[test]
    fn does_not_trust_a_mac_that_is_not_the_chosen_one() {
        let folder = Folder::new("other");
        let chosen = *Identity::generate().unwrap().public();
        let search = start_host_announcing(chosen, Identity::generate().unwrap(), vec![]);
        let (mut harness, outcome) = open(folder.store(), search);

        wait_for(&mut harness, shows("New"));
        harness.get_by_label("Connect").click();
        wait_for(&mut harness, shows("Pair"));
        type_code(&mut harness, "123456");
        wait_for(&mut harness, shows("Another Mac answered. Try again."));
        assert!(outcome.lock().unwrap().is_none());
        assert!(folder.store().trusted().is_empty());
    }

    #[test]
    fn asks_for_the_code_again_when_the_mac_forgot_this_computer() {
        let folder = Folder::new("forgotten");
        let host = Identity::generate().unwrap();
        let mut store = folder.store();
        store.trust(*host.public()).unwrap();
        let (mut harness, outcome) = open(store, start_host(host, vec![]));

        wait_for(&mut harness, shows("Paired"));
        harness.get_by_label("Connect").click();
        wait_for(
            &mut harness,
            shows("The Mac does not remember this computer. Pair again."),
        );
        harness.step();
        type_code(&mut harness, "123456");
        wait_for(&mut harness, |_| outcome.lock().unwrap().is_some());
    }
}
