//! A window with constant motion, so the capture always has new frames.

use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSColor, NSScreen, NSWindow,
    NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSNumber, NSString, ns_string};
use objc2_quartz_core::{CABasicAnimation, CALayer, CAMediaTiming, CATextLayer};

const BAR_WIDTH: f64 = 120.0;

/// Covers the display. Returns `None` while AppKit does not list the display yet.
pub fn show(main: MainThreadMarker, display_id: u32) -> Option<Retained<NSWindow>> {
    let app = NSApplication::sharedApplication(main);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let screen = NSScreen::screens(main).iter().find(|screen| {
        screen
            .deviceDescription()
            .objectForKey(ns_string!("NSScreenNumber"))
            .and_then(|number| number.downcast::<NSNumber>().ok())
            .is_some_and(|number| number.unsignedIntValue() == display_id)
    })?;
    let frame = screen.frame();
    let window = unsafe {
        let window = NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(main),
            frame,
            NSWindowStyleMask::Borderless,
            NSBackingStoreType::Buffered,
            false,
        );
        window.setReleasedWhenClosed(false);
        window
    };
    window.setBackgroundColor(Some(&NSColor::darkGrayColor()));

    let view = window.contentView()?;
    view.setWantsLayer(true);
    let root = view.layer()?;
    root.addSublayer(&text(frame.size));
    root.addSublayer(&moving_bar(frame.size));
    window.setFrame_display(frame, true);
    window.orderFrontRegardless();
    Some(window)
}

fn text(size: CGSize) -> Retained<CATextLayer> {
    let layer = CATextLayer::new();
    let content = NSString::from_str("Extendisplay 0123456789 abcdefghijklmnopqrstuvwxyz");
    unsafe { layer.setString(Some(&content)) };
    layer.setFontSize(28.0);
    layer.setFrame(CGRect::new(
        CGPoint::new(60.0, size.height - 160.0),
        CGSize::new(size.width - 120.0, 40.0),
    ));
    layer
}

fn moving_bar(size: CGSize) -> Retained<CALayer> {
    let bar = CALayer::new();
    bar.setBackgroundColor(Some(&NSColor::systemOrangeColor().CGColor()));
    bar.setFrame(CGRect::new(
        CGPoint::new(0.0, size.height * 0.25),
        CGSize::new(BAR_WIDTH, size.height * 0.4),
    ));
    let animation = CABasicAnimation::animationWithKeyPath(Some(ns_string!("position.x")));
    let from = NSNumber::new_f64(BAR_WIDTH / 2.0);
    let to = NSNumber::new_f64(size.width - BAR_WIDTH / 2.0);
    unsafe {
        animation.setFromValue(Some(&from));
        animation.setToValue(Some(&to));
    }
    animation.setDuration(2.0);
    animation.setAutoreverses(true);
    animation.setRepeatCount(f32::INFINITY);
    bar.addAnimation_forKey(&animation, Some(ns_string!("move")));
    bar
}
