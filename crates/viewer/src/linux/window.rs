//! A full-screen window that paints the pictures and listens to the pen and the fingers.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc::Sender;

use async_channel::Receiver;
use gtk4::prelude::*;
use gtk4::{gdk, gio, glib};
use protocol::ViewerMessage;

use super::Event;
use super::decoder::Picture;
use super::events::Reader;
use super::layer::Layer;
use crate::connection::Failure;
use crate::input::{Input, Interpreter};
use crate::layout::fit;

/// Returns when the window closes, with what went wrong if the user did not close it.
pub fn run(
    source: (u32, u32),
    events: Receiver<Event>,
    output: Sender<ViewerMessage>,
) -> Result<(), Failure> {
    let app = gtk4::Application::new(None::<&str>, gio::ApplicationFlags::NON_UNIQUE);
    let failure = Rc::new(RefCell::new(None));
    let result = Rc::clone(&failure);
    app.connect_activate(move |app| {
        open(app, source, &events, &output, &failure);
    });
    app.run_with_args::<&str>(&[]);
    result.take().map_or(Ok(()), Err)
}

fn open(
    app: &gtk4::Application,
    source: (u32, u32),
    events: &Receiver<Event>,
    output: &Sender<ViewerMessage>,
    failure: &Rc<RefCell<Option<Failure>>>,
) {
    let style = gtk4::CssProvider::new();
    style.load_from_string("window { background: black; }");
    let image = gtk4::Picture::builder()
        .content_fit(gtk4::ContentFit::Contain)
        .can_shrink(true)
        .build();
    let window = gtk4::ApplicationWindow::builder()
        .application(app)
        .title("Extendisplay")
        .decorated(false)
        .child(&image)
        .build();
    gtk4::style_context_add_provider_for_display(
        &gtk4::prelude::WidgetExt::display(&window),
        &style,
        gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    window.set_cursor_from_name(Some("none"));
    window.fullscreen();
    listen(&window, source, output.clone());
    app.inhibit(
        Some(&window),
        gtk4::ApplicationInhibitFlags::IDLE,
        Some("Showing the display of the Mac"),
    );
    window.present();
    show(&window, &image, events.clone(), output.clone(), failure);
}

/// Paints the newest picture, and confirms each one when it is painted or replaced.
fn show(
    window: &gtk4::ApplicationWindow,
    image: &gtk4::Picture,
    events: Receiver<Event>,
    output: Sender<ViewerMessage>,
    failure: &Rc<RefCell<Option<Failure>>>,
) {
    let unpainted = Rc::new(Cell::new(None));
    if let Some(clock) = window.frame_clock() {
        let (unpainted, output) = (Rc::clone(&unpainted), output.clone());
        clock.connect_after_paint(move |_| {
            if let Some(frame) = unpainted.take() {
                // Fails only if the connection ended, and the video thread reports that.
                let _ = output.send(ViewerMessage::Presented { frame });
            }
        });
    }
    let (window, image, failure) = (window.clone(), image.clone(), Rc::clone(failure));
    glib::spawn_future_local(async move {
        while let Ok(event) = events.recv().await {
            match event {
                Event::Picture(picture) => {
                    if let Some(frame) = unpainted.replace(Some(picture.frame)) {
                        let _ = output.send(ViewerMessage::Skipped { frame });
                    }
                    image.set_paintable(Some(&texture(*picture)));
                }
                Event::Failed(reason) => {
                    failure.replace(Some(reason));
                    break;
                }
            }
        }
        window.close();
    });
}

fn texture(picture: Picture) -> gdk::MemoryTexture {
    let ((width, height), stride) = (picture.size(), picture.stride());
    gdk::MemoryTexture::new(
        width as i32,
        height as i32,
        gdk::MemoryFormat::B8g8r8x8,
        &glib::Bytes::from_owned(picture),
        stride,
    )
}

/// Sends what the pen and the fingers do over the window, and closes it with Esc.
fn listen(window: &gtk4::ApplicationWindow, source: (u32, u32), output: Sender<ViewerMessage>) {
    let state = RefCell::new((Reader::default(), Interpreter::default()));
    let layer: Rc<RefCell<Option<Rc<Layer>>>> = Rc::default();
    let turns = Rc::clone(&layer);
    let target = window.downgrade();
    let send = Rc::new(move |event: &gdk::Event| {
        let Some(window) = target.upgrade() else {
            return;
        };
        let scale = window.surface().map_or(1.0, |surface| surface.scale());
        let pixels = |length: i32| (f64::from(length) * scale).round() as u32;
        let screen = (pixels(window.width()), pixels(window.height()));
        let image = fit(source, screen);
        let (reader, interpreter) = &mut *state.borrow_mut();
        for input in reader.read(event, scale) {
            if let (Input::PenAway, Some(layer)) = (input, &*turns.borrow()) {
                layer.take_turns();
            }
            for message in interpreter.messages(input, image) {
                // Fails only if the connection ended, and the video thread reports that.
                let _ = output.send(message);
            }
        }
    });

    let over_layer = Rc::clone(&send);
    window.connect_map(move |window| {
        let over_layer = Rc::clone(&over_layer);
        layer.replace(Layer::cover(window, move |event| over_layer(event)));
    });
    let controller = gtk4::EventControllerLegacy::new();
    controller.set_propagation_phase(gtk4::PropagationPhase::Capture);
    let target = window.downgrade();
    controller.connect_event(move |_, event| {
        if let Some(key) = event.downcast_ref::<gdk::KeyEvent>() {
            if event.event_type() == gdk::EventType::KeyPress
                && key.keyval() == gdk::Key::Escape
                && let Some(window) = target.upgrade()
            {
                window.close();
            }
            return glib::Propagation::Stop;
        }
        send(event);
        glib::Propagation::Proceed
    });
    window.add_controller(controller);
}
