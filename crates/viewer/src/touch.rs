//! Turns fingers into clicks, drags and scrolls.

type Point = (i32, i32);

/// Pixels that a finger can shake without dragging, about 1.5 mm.
const SLOP: i32 = 10;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Gesture {
    Press(Point),
    Drag(Point),
    Lift(Point),
    Scroll(Point),
    ScrollEnd,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum State {
    #[default]
    Idle,
    /// One finger that has not moved: a click, a drag or the start of a scroll.
    Undecided(Point),
    Dragging,
    Scrolling,
    /// Ignores the fingers until all of them are lifted.
    Done,
}

#[derive(Default)]
pub struct Touch {
    fingers: Vec<(u32, Point)>,
    state: State,
    pen_near: bool,
}

impl Touch {
    pub fn finger(&mut self, id: u32, point: Point, touching: bool) -> Vec<Gesture> {
        let known = self.fingers.iter().position(|(finger, _)| *finger == id);
        match (known, touching) {
            (Some(index), true) => self.fingers[index].1 = point,
            (Some(index), false) => {
                self.fingers.remove(index);
            }
            (None, true) => self.fingers.push((id, point)),
            (None, false) => return Vec::new(),
        }
        let gestures = match self.state {
            State::Idle if self.pen_near => {
                self.state = State::Done;
                vec![]
            }
            State::Idle => {
                self.state = State::Undecided(point);
                vec![]
            }
            State::Undecided(start) if !touching => {
                self.state = State::Done;
                vec![Gesture::Press(start), Gesture::Lift(start)]
            }
            State::Undecided(_) if self.fingers.len() == 2 => {
                self.state = State::Scrolling;
                vec![Gesture::Scroll(self.middle())]
            }
            State::Undecided(start) => {
                let moved = (point.0 - start.0).abs().max((point.1 - start.1).abs());
                if moved <= SLOP {
                    return Vec::new();
                }
                self.state = State::Dragging;
                vec![Gesture::Press(start), Gesture::Drag(point)]
            }
            State::Dragging if known != Some(0) => vec![],
            State::Dragging if touching => vec![Gesture::Drag(point)],
            State::Dragging => {
                self.state = State::Done;
                vec![Gesture::Lift(point)]
            }
            State::Scrolling if known.is_none_or(|index| index > 1) => vec![],
            State::Scrolling if touching => vec![Gesture::Scroll(self.middle())],
            State::Scrolling => {
                self.state = State::Done;
                vec![Gesture::ScrollEnd]
            }
            State::Done => vec![],
        };
        if self.fingers.is_empty() {
            self.state = State::Idle;
        }
        gestures
    }

    /// The system took the finger back, for example because it was the palm.
    pub fn cancel(&mut self, id: u32) -> Vec<Gesture> {
        let Some((_, point)) = self
            .fingers
            .iter()
            .copied()
            .find(|(finger, _)| *finger == id)
        else {
            return Vec::new();
        };
        if matches!(self.state, State::Undecided(_)) {
            self.state = State::Done;
        }
        self.finger(id, point, false)
    }

    /// While the pen is near, a hand on the screen is only resting.
    pub fn pen(&mut self, near: bool) -> Vec<Gesture> {
        self.pen_near = near;
        if !near || self.fingers.is_empty() {
            return Vec::new();
        }
        match std::mem::replace(&mut self.state, State::Done) {
            State::Dragging => vec![Gesture::Lift(self.fingers[0].1)],
            State::Scrolling => vec![Gesture::ScrollEnd],
            _ => vec![],
        }
    }

    /// Between the first two fingers.
    fn middle(&self) -> Point {
        let ((_, a), (_, b)) = (self.fingers[0], self.fingers[1]);
        ((a.0 + b.0) / 2, (a.1 + b.1) / 2)
    }
}

#[cfg(test)]
mod tests {
    use super::Gesture::*;
    use super::*;

    #[test]
    fn a_tap_is_a_click_even_if_the_finger_shakes() {
        let mut touch = Touch::default();
        assert_eq!(touch.finger(1, (100, 100), true), []);
        assert_eq!(touch.finger(1, (104, 97), true), []);
        assert_eq!(
            touch.finger(1, (104, 97), false),
            [Press((100, 100)), Lift((100, 100))]
        );
        assert_eq!(touch.finger(1, (104, 97), false), []);
    }

    #[test]
    fn one_finger_drags_from_where_it_landed() {
        let mut touch = Touch::default();
        touch.finger(1, (100, 100), true);
        assert_eq!(
            touch.finger(1, (120, 100), true),
            [Press((100, 100)), Drag((120, 100))]
        );
        assert_eq!(touch.finger(1, (121, 100), true), [Drag((121, 100))]);
        // Another finger does not disturb it.
        assert_eq!(touch.finger(2, (500, 500), true), []);
        assert_eq!(touch.finger(2, (500, 500), false), []);
        assert_eq!(touch.finger(1, (125, 100), false), [Lift((125, 100))]);
    }

    #[test]
    fn two_fingers_scroll_without_clicking() {
        let mut touch = Touch::default();
        touch.finger(1, (100, 100), true);
        assert_eq!(touch.finger(2, (200, 100), true), [Scroll((150, 100))]);
        assert_eq!(touch.finger(2, (200, 140), true), [Scroll((150, 120))]);
        assert_eq!(touch.finger(1, (100, 100), false), [ScrollEnd]);
        // The last finger does not start a drag.
        assert_eq!(touch.finger(2, (400, 400), true), []);
        assert_eq!(touch.finger(2, (400, 400), false), []);
        assert_eq!(touch.finger(3, (1, 1), true), []);
        assert_eq!(
            touch.finger(3, (1, 1), false),
            [Press((1, 1)), Lift((1, 1))]
        );
    }

    #[test]
    fn a_hand_does_nothing_while_the_pen_is_near() {
        let mut touch = Touch::default();
        assert_eq!(touch.pen(true), []);
        assert_eq!(touch.finger(1, (100, 100), true), []);
        assert_eq!(touch.finger(1, (200, 200), true), []);
        // Not even if the pen leaves before the hand.
        assert_eq!(touch.pen(false), []);
        assert_eq!(touch.finger(1, (300, 300), true), []);
        assert_eq!(touch.finger(1, (300, 300), false), []);
        touch.finger(2, (5, 5), true);
        assert_eq!(
            touch.finger(2, (5, 5), false),
            [Press((5, 5)), Lift((5, 5))]
        );
    }

    #[test]
    fn a_cancelled_finger_does_not_click() {
        let mut touch = Touch::default();
        touch.finger(1, (100, 100), true);
        assert_eq!(touch.cancel(1), []);
        assert_eq!(touch.cancel(1), []);
        touch.finger(1, (0, 0), true);
        touch.finger(1, (50, 0), true);
        assert_eq!(touch.cancel(1), [Lift((50, 0))]);
        // The next finger starts from nothing.
        assert_eq!(touch.finger(2, (7, 7), true), []);
        assert_eq!(
            touch.finger(2, (7, 7), false),
            [Press((7, 7)), Lift((7, 7))]
        );
    }

    #[test]
    fn the_pen_ends_what_the_fingers_were_doing() {
        let mut touch = Touch::default();
        touch.finger(1, (0, 0), true);
        touch.finger(1, (50, 0), true);
        assert_eq!(touch.pen(true), [Lift((50, 0))]);
        assert_eq!(touch.pen(true), []);
        touch.finger(1, (50, 0), false);
        touch.pen(false);

        touch.finger(1, (0, 0), true);
        touch.finger(2, (10, 0), true);
        assert_eq!(touch.pen(true), [ScrollEnd]);
        touch.finger(1, (0, 0), false);
        touch.finger(2, (10, 0), false);
        touch.pen(false);

        touch.finger(1, (0, 0), true);
        assert_eq!(touch.pen(true), []);
        assert_eq!(touch.finger(1, (0, 0), false), []);
    }

    #[test]
    fn any_sequence_releases_everything() {
        let mut seed = 0x1234_5678_9abc_def1_u64;
        let mut random = |limit| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % limit
        };
        for _ in 0..2000 {
            let mut touch = Touch::default();
            let (mut pressed, mut scrolling, mut near) = (false, false, false);
            for i in 0..34 {
                let id = random(4) as u32;
                let point = (random(60) as i32, random(60) as i32);
                let gestures = match random(6) {
                    // In the end, lifts every finger.
                    _ if i >= 30 => touch.finger(i - 30, point, false),
                    0 => {
                        near = random(2) == 0;
                        touch.pen(near)
                    }
                    1 => touch.cancel(id),
                    2 => touch.finger(id, point, false),
                    _ => touch.finger(id, point, true),
                };
                for gesture in gestures {
                    match gesture {
                        Press(_) => {
                            assert!(!near && !pressed && !scrolling);
                            pressed = true;
                        }
                        Drag(_) => assert!(!near && pressed),
                        Lift(_) => assert!(std::mem::take(&mut pressed)),
                        Scroll(_) => {
                            assert!(!near && !pressed);
                            scrolling = true;
                        }
                        ScrollEnd => assert!(std::mem::take(&mut scrolling)),
                    }
                }
            }
            assert!(!pressed && !scrolling && touch.state == State::Idle);
        }
    }
}
