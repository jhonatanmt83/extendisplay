//! Turns the pen of the viewer into a pen of this Mac.

use objc2_core_foundation::{CGPoint, CGRect};
use objc2_core_graphics::{CGDisplayBounds, CGPreflightPostEventAccess, CGRequestPostEventAccess};
use pen_injection_poc::pen::{
    Phase, Sample, point_event, post, proximity_event, proximity_move_event,
};
use protocol::Pen;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Enter(CGPoint),
    Point(Phase, Sample),
    Leave(CGPoint),
}

/// Remembers what the apps believe about the pen, so they never miss a step.
#[derive(Default)]
struct Tracker {
    /// The last sample, while the pen is near.
    last: Option<Sample>,
    touching: bool,
}

impl Tracker {
    fn moved(&mut self, pen: Pen, display: CGRect) -> Vec<Step> {
        // macOS gives an empty rectangle for a display that no longer exists.
        if display.size.width < 1.0 || display.size.height < 1.0 {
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
            if pen.touching {
                steps.push(Step::Point(Phase::Hover, hover));
            }
        }
        steps.push(match (self.touching, pen.touching) {
            (false, false) => Step::Point(Phase::Hover, hover),
            (false, true) => Step::Point(Phase::Down, sample),
            (true, true) => Step::Point(Phase::Drag, sample),
            (true, false) => Step::Point(Phase::Up, hover),
        });
        self.last = Some(hover);
        self.touching = pen.touching;
        steps
    }

    fn away(&mut self) -> Vec<Step> {
        let Some(last) = self.last.take() else {
            return Vec::new();
        };
        let mut steps = Vec::new();
        if std::mem::take(&mut self.touching) {
            steps.push(Step::Point(Phase::Up, last));
        }
        steps.push(Step::Leave(last.position));
        steps
    }
}

fn sample(pen: Pen, display: CGRect) -> Sample {
    // The far edges already belong to the next display.
    let scale = |value: u16, start: f64, length: f64| {
        start + f64::from(value) / f64::from(u16::MAX) * (length - 0.01)
    };
    let tilt = |degrees: i8| (f64::from(degrees) / 90.0).clamp(-1.0, 1.0);
    Sample {
        position: CGPoint::new(
            scale(pen.x, display.origin.x, display.size.width),
            scale(pen.y, display.origin.y, display.size.height),
        ),
        pressure: f64::from(pen.pressure) / f64::from(u16::MAX),
        // On the Mac, a positive vertical tilt points away from the user.
        tilt: (tilt(pen.tilt_x), -tilt(pen.tilt_y)),
    }
}

/// Lifts the pen when dropped, so a lost connection cannot leave it pressed.
pub struct Tablet {
    display: u32,
    tracker: Tracker,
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
        }
    }

    pub fn moved(&mut self, pen: Pen) {
        // The user can rearrange the displays at any moment.
        perform(&self.tracker.moved(pen, CGDisplayBounds(self.display)));
    }

    pub fn away(&mut self) {
        perform(&self.tracker.away());
    }
}

impl Drop for Tablet {
    fn drop(&mut self) {
        self.away();
    }
}

fn perform(steps: &[Step]) {
    for step in steps {
        let events = match *step {
            Step::Enter(at) => [proximity_event(at, true), proximity_move_event(at, true)],
            Step::Point(phase, sample) => [point_event(phase, sample), None],
            Step::Leave(at) => [proximity_event(at, false), proximity_move_event(at, false)],
        };
        events.iter().flatten().for_each(|event| post(event));
    }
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
