//! Turns the fingers on the viewer into the mouse of this Mac.

use std::time::{Duration, Instant};

use objc2_core_foundation::CGPoint;

/// Two taps this close count as a double click.
const DOUBLE_CLICK_TIME: Duration = Duration::from_millis(500);
const DOUBLE_CLICK_DISTANCE: f64 = 20.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    /// Places the cursor.
    Move(CGPoint),
    Press(CGPoint, i64),
    Drag(CGPoint, i64),
    Release(CGPoint, i64),
    /// Whole pixels, positive when the content moves right and down.
    Scroll(i32, i32),
}

#[derive(Default)]
pub struct Tracker {
    /// While the button is pressed.
    pressed: Option<CGPoint>,
    /// The last click: when, where and its place in a double click.
    click: Option<(Instant, CGPoint, i64)>,
    /// The last position of a scroll, with the fraction of a pixel still to move.
    scroll: Option<(CGPoint, (f64, f64))>,
}

impl Tracker {
    pub fn finger(&mut self, at: CGPoint, touching: bool, now: Instant) -> Vec<Step> {
        let clicks = self.click.map_or(1, |(_, _, clicks)| clicks);
        match (self.pressed, touching) {
            (None, false) => vec![],
            (None, true) => {
                self.scroll = None;
                let clicks = match self.click {
                    Some((when, place, 1))
                        if now.duration_since(when) < DOUBLE_CLICK_TIME
                            && (at.x - place.x).hypot(at.y - place.y) < DOUBLE_CLICK_DISTANCE =>
                    {
                        2
                    }
                    _ => 1,
                };
                self.click = Some((now, at, clicks));
                self.pressed = Some(at);
                vec![Step::Move(at), Step::Press(at, clicks)]
            }
            (Some(_), true) => {
                self.pressed = Some(at);
                vec![Step::Drag(at, clicks)]
            }
            (Some(_), false) => {
                self.pressed = None;
                vec![Step::Release(at, clicks)]
            }
        }
    }

    pub fn scroll(&mut self, at: CGPoint) -> Vec<Step> {
        let Some((last, left)) = self.scroll else {
            let mut steps = self.end();
            self.click = None;
            self.scroll = Some((at, (0.0, 0.0)));
            steps.push(Step::Move(at));
            return steps;
        };
        let (x, y) = (left.0 + at.x - last.x, left.1 + at.y - last.y);
        // Avoids losing a pixel to a sum such as 0.9999999.
        let whole = |distance: f64| (distance + distance.signum() * 1e-6).trunc();
        self.scroll = Some((at, (x - whole(x), y - whole(y))));
        if whole(x) == 0.0 && whole(y) == 0.0 {
            return Vec::new();
        }
        vec![Step::Scroll(whole(x) as i32, whole(y) as i32)]
    }

    /// Ends whatever the fingers were doing.
    pub fn end(&mut self) -> Vec<Step> {
        self.scroll = None;
        let clicks = self.click.map_or(1, |(_, _, clicks)| clicks);
        let pressed = self.pressed.take();
        pressed
            .map(|at| Step::Release(at, clicks))
            .into_iter()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::Step::*;
    use super::*;

    fn at(x: f64, y: f64) -> CGPoint {
        CGPoint::new(x, y)
    }

    #[test]
    fn a_finger_clicks_and_drags() {
        let (mut tracker, now) = (Tracker::default(), Instant::now());
        let (a, b) = (at(1.0, 1.0), at(50.0, 1.0));
        assert_eq!(tracker.finger(a, true, now), [Move(a), Press(a, 1)]);
        assert_eq!(tracker.finger(b, true, now), [Drag(b, 1)]);
        assert_eq!(tracker.finger(b, false, now), [Release(b, 1)]);
        assert_eq!(tracker.finger(b, false, now), []);
        assert_eq!(tracker.end(), []);
    }

    #[test]
    fn two_quick_taps_in_the_same_place_are_a_double_click() {
        let start = Instant::now();
        for (seconds, x, expected) in [(0.3, 5.0, 2), (0.9, 5.0, 1), (0.3, 90.0, 1)] {
            let mut tracker = Tracker::default();
            tracker.finger(at(1.0, 1.0), true, start);
            tracker.finger(at(1.0, 1.0), false, start);
            let (later, second) = (start + Duration::from_secs_f64(seconds), at(x, 1.0));
            assert_eq!(
                tracker.finger(second, true, later),
                [Move(second), Press(second, expected)]
            );
            assert_eq!(
                tracker.finger(second, false, later),
                [Release(second, expected)]
            );
        }
    }

    #[test]
    fn a_slow_scroll_loses_no_distance() {
        let mut tracker = Tracker::default();
        assert_eq!(tracker.scroll(at(10.0, 10.0)), [Move(at(10.0, 10.0))]);
        assert_eq!(tracker.scroll(at(10.0, 10.4)), []);
        assert_eq!(tracker.scroll(at(10.0, 11.2)), [Scroll(0, 1)]);
        assert_eq!(tracker.scroll(at(7.0, 11.2)), [Scroll(-3, 0)]);
        assert_eq!(tracker.end(), []);
        assert_eq!(tracker.scroll(at(90.0, 90.0)), [Move(at(90.0, 90.0))]);
    }

    #[test]
    fn nothing_stays_pressed() {
        let (mut tracker, now) = (Tracker::default(), Instant::now());
        let a = at(1.0, 1.0);
        tracker.finger(a, true, now);
        assert_eq!(tracker.end(), [Release(a, 1)]);
        assert_eq!(tracker.end(), []);
        // A scroll never starts with the button pressed.
        tracker.finger(a, true, now);
        let steps = tracker.scroll(at(5.0, 5.0));
        assert!(matches!(steps[..], [Release(..), Move(_)]), "{steps:?}");
    }

    #[test]
    fn a_scroll_between_two_taps_prevents_the_double_click() {
        let (mut tracker, now) = (Tracker::default(), Instant::now());
        let a = at(1.0, 1.0);
        tracker.finger(a, true, now);
        tracker.finger(a, false, now);
        tracker.scroll(a);
        tracker.end();
        assert_eq!(tracker.finger(a, true, now), [Move(a), Press(a, 1)]);
    }
}
