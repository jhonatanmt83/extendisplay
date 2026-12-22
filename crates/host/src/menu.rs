//! The icon in the menu bar, the only visible part of the app.

use std::cell::Cell;

use objc2::rc::{Retained, autoreleasepool};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAlert, NSApplication, NSApplicationActivationPolicy, NSEventMask, NSImage, NSMenu,
    NSMenuItem, NSStatusBar, NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSObject, NSString, ns_string};

use crate::status::Status;

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Cell<bool>]
    struct QuitTarget;

    impl QuitTarget {
        #[unsafe(method(quit:))]
        fn quit(&self, _: Option<&NSObject>) {
            self.ivars().set(true);
        }
    }
);

pub struct MenuBar {
    main: MainThreadMarker,
    item: Retained<NSStatusItem>,
    quit: Retained<QuitTarget>,
    shown: Option<Status>,
}

impl MenuBar {
    pub fn new(main: MainThreadMarker) -> Self {
        let app = NSApplication::sharedApplication(main);
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        app.finishLaunching();
        let quit = QuitTarget::alloc(main).set_ivars(Cell::new(false));
        Self {
            main,
            item: NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength),
            quit: unsafe { msg_send![super(quit), init] },
            shown: None,
        }
    }

    pub fn show(&mut self, status: &Status) {
        if self.shown.as_ref() == Some(status) {
            return;
        }
        let symbol = if status.connected {
            ns_string!("rectangle.fill.on.rectangle.fill")
        } else {
            ns_string!("rectangle.on.rectangle")
        };
        let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            symbol,
            Some(ns_string!("Extendisplay")),
        );
        if let Some(button) = self.item.button(self.main) {
            button.setImage(image.as_deref());
        }

        let menu = NSMenu::new(self.main);
        for line in status.lines() {
            let item = NSMenuItem::new(self.main);
            item.setTitle(&NSString::from_str(&line));
            item.setEnabled(false);
            menu.addItem(&item);
        }
        menu.addItem(&NSMenuItem::separatorItem(self.main));
        let quit = NSMenuItem::new(self.main);
        quit.setTitle(ns_string!("Quit Extendisplay"));
        unsafe {
            quit.setTarget(Some(&self.quit));
            quit.setAction(Some(sel!(quit:)));
        }
        menu.addItem(&quit);
        self.item.setMenu(Some(&menu));
        self.shown = Some(status.clone());
    }

    /// Attends to the user for up to a quarter of a second.
    /// Returns false when they chose to quit.
    pub fn attend(&self) -> bool {
        // AppKit only frees its temporary objects by itself inside its own loop.
        autoreleasepool(|_| self.attend_one())
    }

    fn attend_one(&self) -> bool {
        let app = NSApplication::sharedApplication(self.main);
        let until = NSDate::dateWithTimeIntervalSinceNow(0.25);
        let event = app.nextEventMatchingMask_untilDate_inMode_dequeue(
            NSEventMask::Any,
            Some(&until),
            unsafe { NSDefaultRunLoopMode },
            true,
        );
        if let Some(event) = event {
            app.sendEvent(&event);
        }
        !self.quit.ivars().get()
    }
}

/// Without a terminal, this is the only way to learn why the app closed.
pub fn show_error(main: MainThreadMarker, message: &str) {
    let app = NSApplication::sharedApplication(main);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    #[allow(deprecated)] // The new method does not bring a menu bar app to the front.
    app.activateIgnoringOtherApps(true);
    let alert = NSAlert::new(main);
    alert.setMessageText(ns_string!("Extendisplay could not continue"));
    alert.setInformativeText(&NSString::from_str(message));
    alert.runModal();
}
