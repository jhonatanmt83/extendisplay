//! Turns the pen of the viewer into a pen of this Mac.

use std::time::Instant;

use objc2_core_foundation::{CFRetained, CGPoint, CGRect};
use objc2_core_graphics::{
    CGDisplayBounds, CGEvent, CGEventField, CGEventType, CGMouseButton, CGPreflightPostEventAccess,
    CGRequestPostEventAccess, CGScrollEventUnit,
};
use pen_injection_poc::pen::{
    Phase, Sample, point_event, post, proximity_event, proximity_move_event,
};
use protocol::Pen;

use crate::finger;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Enter(CGPoint),
    Point(Phase, Sample),
    Button(ButtonPhase, CGPoint),
    Leave(CGPoint),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum ButtonPhase {
    Down,
    Drag,
    Up,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Contact {
    #[default]
    None,
    Tip,
    Button,
    /// A stroke or a right click ended, but the pen or its button is still pressed.
    Spent,
}

/// Remembers what the apps believe about the pen, so they never miss a step.
#[derive(Default)]
struct Tracker {
    /// The last sample, while the pen is near.
    last: Option<Sample>,
    contact: Contact,
}

impl Tracker {
    fn moved(&mut self, pen: Pen, display: CGRect) -> Vec<Step> {
        // macOS gives an empty rectangle for a display that no longer exists.
        if is_empty(display) {
            return self.away();
        }
        let sample = sample(pen, display);
        let hover = Sample {
            pressure: 0.0,
            ..sample
        };
        let mut steps = Vec::new();
        if self.last.is_none() {
            steps.push(Step::Enter(sample.position));
            // Apps expect to see the pen hovering before it touches.
            if pen.touching && !pen.button {
                steps.push(Step::Point(Phase::Hover, hover));
            }
        }
        let ended = if pen.touching || pen.button {
            Contact::Spent
        } else {
            Contact::None
        };
        let right = |phase| Step::Button(phase, sample.position);
        let (step, contact) = match self.contact {
            Contact::None if pen.button => (right(ButtonPhase::Down), Contact::Button),
            Contact::None if pen.touching => (Step::Point(Phase::Down, sample), Contact::Tip),
            Contact::Tip if pen.touching => (Step::Point(Phase::Drag, sample), Contact::Tip),
            Contact::Tip => (Step::Point(Phase::Up, hover), ended),
            Contact::Button if pen.button => (right(ButtonPhase::Drag), Contact::Button),
            Contact::Button => (right(ButtonPhase::Up), ended),
            Contact::None | Contact::Spent => (Step::Point(Phase::Hover, hover), ended),
        };
        steps.push(step);
        self.contact = contact;
        self.last = Some(hover);
        steps
    }

    fn away(&mut self) -> Vec<Step> {
        let Some(last) = self.last.take() else {
            return Vec::new();
        };
        let mut steps = match std::mem::take(&mut self.contact) {
            Contact::Tip => vec![Step::Point(Phase::Up, last)],
            Contact::Button => vec![Step::Button(ButtonPhase::Up, last.position)],
            Contact::None | Contact::Spent => vec![],
        };
        steps.push(Step::Leave(last.position));
        steps
    }
}

fn is_empty(display: CGRect) -> bool {
    display.size.width < 1.0 || display.size.height < 1.0
}

/// Where a position of the viewer falls on this display.
fn place(x: u16, y: u16, display: CGRect) -> CGPoint {
    // The far edges already belong to the next display.
    let scale = |value: u16, start: f64, length: f64| {
        start + f64::from(value) / f64::from(u16::MAX) * (length - 0.01)
    };
    CGPoint::new(
        scale(x, display.origin.x, display.size.width),
        scale(y, display.origin.y, display.size.height),
    )
}

fn sample(pen: Pen, display: CGRect) -> Sample {
    let tilt = |degrees: i8| (f64::from(degrees) / 90.0).clamp(-1.0, 1.0);
    Sample {
        position: place(pen.x, pen.y, display),
        pressure: f64::from(pen.pressure) / f64::from(u16::MAX),
        // On the Mac, a positive vertical tilt points away from the user.
        tilt: (tilt(pen.tilt_x), -tilt(pen.tilt_y)),
    }
}

/// The pen and the fingers of the viewer. Lifts them when dropped, so a lost
/// connection cannot leave anything pressed.
pub struct Tablet {
    display: u32,
    tracker: Tracker,
    fingers: finger::Tracker,
}

/// Whether the user lets this app control the Mac. Without it, macOS ignores the pen.
pub fn allowed() -> bool {
    CGPreflightPostEventAccess()
}

/// Makes macOS ask the user, the first time.
pub fn request() {
    CGRequestPostEventAccess();
}

impl Tablet {
    pub fn new(display: u32) -> Self {
        Self {
            display,
            tracker: Tracker::default(),
            fingers: finger::Tracker::default(),
        }
    }

    pub fn moved(&mut self, pen: Pen) {
        // The user can rearrange the displays at any moment.
        perform(&self.tracker.moved(pen, CGDisplayBounds(self.display)));
    }

    pub fn away(&mut self) {
        perform(&self.tracker.away());
    }

    pub fn finger(&mut self, x: u16, y: u16, touching: bool) {
        let steps = match self.place(x, y) {
            Some(at) => self.fingers.finger(at, touching, Instant::now()),
            None => self.fingers.end(),
        };
        perform_fingers(&steps);
    }

    pub fn scroll(&mut self, x: u16, y: u16) {
        let steps = match self.place(x, y) {
            Some(at) => self.fingers.scroll(at),
            None => self.fingers.end(),
        };
        perform_fingers(&steps);
    }

    pub fn end_scroll(&mut self) {
        perform_fingers(&self.fingers.end());
    }

    fn place(&self, x: u16, y: u16) -> Option<CGPoint> {
        let display = CGDisplayBounds(self.display);
        (!is_empty(display)).then(|| place(x, y, display))
    }
}

impl Drop for Tablet {
    fn drop(&mut self) {
        self.away();
        self.end_scroll();
    }
}

fn perform(steps: &[Step]) {
    for step in steps {
        let events = match *step {
            Step::Enter(at) => [proximity_event(at, true), proximity_move_event(at, true)],
            Step::Point(phase, sample) => [point_event(phase, sample), None],
            Step::Button(phase, at) => [right_button_event(phase, at), None],
            Step::Leave(at) => [proximity_event(at, false), proximity_move_event(at, false)],
        };
        events.iter().flatten().for_each(|event| post(event));
    }
}

fn right_button_event(phase: ButtonPhase, at: CGPoint) -> Option<CFRetained<CGEvent>> {
    let kind = match phase {
        ButtonPhase::Down => CGEventType::RightMouseDown,
        ButtonPhase::Drag => CGEventType::RightMouseDragged,
        ButtonPhase::Up => CGEventType::RightMouseUp,
    };
    mouse_event(kind, at, CGMouseButton::Right, 1)
}

fn perform_fingers(steps: &[finger::Step]) {
    use finger::Step;
    let left = CGMouseButton::Left;
    for step in steps {
        let event = match *step {
            Step::Move(at) => mouse_event(CGEventType::MouseMoved, at, left, 0),
            Step::Press(at, clicks) => mouse_event(CGEventType::LeftMouseDown, at, left, clicks),
            Step::Drag(at, clicks) => mouse_event(CGEventType::LeftMouseDragged, at, left, clicks),
            Step::Release(at, clicks) => mouse_event(CGEventType::LeftMouseUp, at, left, clicks),
            Step::Scroll(x, y) => {
                CGEvent::new_scroll_wheel_event2(None, CGScrollEventUnit::Pixel, 2, y, x, 0)
            }
        };
        if let Some(event) = event {
            post(&event);
        }
    }
}

fn mouse_event(
    kind: CGEventType,
    at: CGPoint,
    button: CGMouseButton,
    clicks: i64,
) -> Option<CFRetained<CGEvent>> {
    let event = CGEvent::new_mouse_event(None, kind, at, button)?;
    CGEvent::set_integer_value_field(Some(&event), CGEventField::MouseEventClickState, clicks);
    Some(event)
}

#[cfg(test)]
mod tests {
    use objc2_core_foundation::CGSize;

    use super::*;

    const DISPLAY: CGRect = CGRect {
        origin: CGPoint {
            x: -1920.0,
            y: 100.0,
        },
        size: CGSize {
            width: 1920.0,
            height: 1080.0,
        },
    };

    fn pen(touching: bool) -> Pen {
        Pen {
            touching,
            ..Pen::default()
        }
    }

    fn phases(steps: &[Step]) -> Vec<&'static str> {
        let name = |step: &Step| match step {
            Step::Enter(_) => "enter",
            Step::Leave(_) => "leave",
            Step::Point(Phase::Hover, _) => "hover",
            Step::Point(Phase::Down, _) => "down",
            Step::Point(Phase::Drag, _) => "drag",
            Step::Point(Phase::Up, _) => "up",
            Step::Button(ButtonPhase::Down, _) => "right down",
            Step::Button(ButtonPhase::Drag, _) => "right drag",
            Step::Button(ButtonPhase::Up, _) => "right up",
        };
        steps.iter().map(name).collect()
    }

    #[test]
    fn a_stroke_has_every_step_in_order() {
        let mut tracker = Tracker::default();
        let mut moved = |touching| phases(&tracker.moved(pen(touching), DISPLAY));
        assert_eq!(moved(false), ["enter", "hover"]);
        assert_eq!(moved(true), ["down"]);
        assert_eq!(moved(true), ["drag"]);
        assert_eq!(moved(false), ["up"]);
        assert_eq!(moved(false), ["hover"]);
        assert_eq!(phases(&tracker.away()), ["leave"]);
        assert_eq!(phases(&tracker.away()), [""; 0]);
    }

    #[test]
    fn a_pen_that_vanishes_while_touching_is_lifted() {
        let mut tracker = Tracker::default();
        let steps = tracker.moved(pen(true), DISPLAY);
        assert_eq!(phases(&steps), ["enter", "hover", "down"]);
        let steps = tracker.away();
        assert_eq!(phases(&steps), ["up", "leave"]);
        let Step::Point(_, lifted) = steps[0] else {
            panic!("not a point");
        };
        assert_eq!(lifted.pressure, 0.0);
        assert_eq!(phases(&tracker.away()), [""; 0]);
    }

    #[test]
    fn the_side_button_is_a_right_click() {
        let mut tracker = Tracker::default();
        let mut moved = |touching, button| {
            let pen = Pen {
                touching,
                button,
                ..Pen::default()
            };
            phases(&tracker.moved(pen, DISPLAY))
        };
        moved(false, false);
        assert_eq!(moved(false, true), ["right down"]);
        assert_eq!(moved(true, true), ["right drag"]);
        // Releasing the button first does not start a stroke.
        assert_eq!(moved(true, false), ["right up"]);
        assert_eq!(moved(true, false), ["hover"]);
        assert_eq!(moved(false, false), ["hover"]);
        // In the middle of a stroke it does nothing.
        assert_eq!(moved(true, false), ["down"]);
        assert_eq!(moved(true, true), ["drag"]);
        assert_eq!(moved(false, true), ["up"]);
        assert_eq!(moved(false, true), ["hover"]);
        assert_eq!(moved(false, false), ["hover"]);
        assert_eq!(moved(true, true), ["right down"]);
        assert_eq!(phases(&tracker.away()), ["right up", "leave"]);
    }

    #[test]
    fn positions_stay_inside_the_display() {
        let at = |x, y| {
            let pen = Pen { x, y, ..pen(true) };
            match Tracker::default().moved(pen, DISPLAY).pop() {
                Some(Step::Point(_, sample)) => sample.position,
                other => panic!("not a point: {other:?}"),
            }
        };
        assert_eq!(at(0, 0), DISPLAY.origin);
        // The right and bottom edges already belong to the next display.
        let corner = at(u16::MAX, u16::MAX);
        assert!((-1.0..0.0).contains(&corner.x) && (1179.0..1180.0).contains(&corner.y));
    }

    #[test]
    fn pressure_and_tilt_use_the_ranges_of_the_mac() {
        let pen = Pen {
            pressure: u16::MAX,
            tilt_x: 45,
            tilt_y: 90,
            ..pen(true)
        };
        let Some(Step::Point(_, sample)) = Tracker::default().moved(pen, DISPLAY).pop() else {
            panic!("not a point");
        };
        assert_eq!((sample.pressure, sample.tilt), (1.0, (0.5, -1.0)));
    }

    #[test]
    fn a_display_that_disappears_lifts_the_pen() {
        let mut tracker = Tracker::default();
        tracker.moved(pen(true), DISPLAY);
        let gone = CGRect::default();
        assert_eq!(phases(&tracker.moved(pen(true), gone)), ["up", "leave"]);
        assert_eq!(phases(&tracker.moved(pen(true), gone)), [""; 0]);
    }

    #[test]
    fn any_sequence_ends_with_the_pen_lifted() {
        let mut seed = 0x1234_5678_9abc_def1_u64;
        let mut random = |limit| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % limit
        };
        for _ in 0..2000 {
            let mut tracker = Tracker::default();
            let (mut near, mut down) = (false, false);
            let length = random(12);
            for i in 0..=length {
                let steps = if i == length || random(4) == 0 {
                    tracker.away()
                } else {
                    tracker.moved(pen(random(2) == 0), DISPLAY)
                };
                for step in phases(&steps) {
                    let valid = match step {
                        "enter" => !near,
                        "drag" | "up" => near && down,
                        _ => near && !down,
                    };
                    assert!(valid, "{step} with near {near} and down {down}");
                    match step {
                        "enter" => near = true,
                        "leave" => near = false,
                        "down" => down = true,
                        "up" => down = false,
                        _ => {}
                    }
                }
            }
            assert!(!near && !down);
        }
    }
}
