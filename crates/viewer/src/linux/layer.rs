//! A transparent surface over the window, so the pen works again after it goes away.
//!
//! When the pen leaves, GNOME 46 forgets that the window had it, but not that it was the
//! last one. If the pen comes back to the same surface, GNOME believes that nothing changed
//! and never tells it (fixed in 47: `meta_wayland_tablet_tool_update` clears the surface).
//! A full-screen window has no other surface where the pen could land, so this adds one:
//! each time the pen leaves, the other of the two takes its turn to receive it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::cairo::{self, RectangleInt, Region};
use gtk4::prelude::*;
use gtk4::{gdk, glib};

pub struct Layer {
    surface: gdk::Surface,
    size: Cell<(i32, i32)>,
    receives: Cell<bool>,
}

impl Layer {
    /// Covers `window`, which must be on the screen, and passes on what happens over it.
    /// Returns `None` where it is not needed.
    pub fn cover(
        window: &gtk4::ApplicationWindow,
        on_event: impl Fn(&gdk::Event) + 'static,
    ) -> Option<Rc<Self>> {
        let parent = window.surface()?;
        if !gdk::prelude::DisplayExtManual::backend(&parent.display()).is_wayland() {
            return None;
        }
        let surface = gdk::Surface::new_popup(&parent, false);
        surface.set_cursor(gdk::Cursor::from_name("none", None).as_ref());
        surface.connect_event(move |_, event| {
            on_event(event);
            true
        });
        let context = surface.create_cairo_context();
        surface.connect_render(move |_, region| {
            context.begin_frame(region);
            if let Some(painter) = context.cairo_create() {
                painter.set_operator(cairo::Operator::Clear);
                // Without it, the surface would only be opaque.
                let _ = painter.paint();
            }
            context.end_frame();
            true
        });
        let layer = Rc::new(Self {
            surface,
            size: Cell::default(),
            receives: Cell::default(),
        });

        let shown = Rc::clone(&layer);
        parent.connect_layout(move |_, width, height| {
            // GTK does not allow to show it while the window is still changing.
            let shown = Rc::clone(&shown);
            glib::idle_add_local_once(move || shown.resize(width, height));
        });
        let hidden = RefCell::new(Some(Rc::clone(&layer)));
        // Wayland wants it to disappear before the window.
        window.connect_close_request(move |_| {
            if let Some(layer) = hidden.take() {
                layer.surface.destroy();
            }
            glib::Propagation::Proceed
        });
        layer.resize(window.width(), window.height());
        Some(layer)
    }

    /// Call it when the pen leaves.
    pub fn take_turns(&self) {
        self.receives.set(!self.receives.get());
        self.apply();
    }

    fn resize(&self, width: i32, height: i32) {
        if width <= 0 || height <= 0 {
            return;
        }
        if self.size.replace((width, height)) != (width, height) {
            self.apply();
        }
    }

    fn apply(&self) {
        let (width, height) = self.size.get();
        if self.surface.is_destroyed() || width == 0 {
            return;
        }
        let receives = self.receives.get();
        let region = if receives {
            Region::create_rectangle(&RectangleInt::new(0, 0, width, height))
        } else {
            Region::create()
        };
        self.surface.set_input_region(Some(&region));

        // GNOME remembers what is under the pen until something changes its size, so a
        // region alone does nothing. The line that comes and goes is out of the screen.
        let height = height + i32::from(receives);
        let corner = gdk::Rectangle::new(0, 0, 1, 1);
        let layout =
            gdk::PopupLayout::new(&corner, gdk::Gravity::NorthWest, gdk::Gravity::NorthWest);
        if let Some(popup) = self.surface.downcast_ref::<gdk::Popup>() {
            popup.present(width, height, &layout);
        }
        // GTK sends the region with the next image.
        self.surface.queue_render();
    }
}
