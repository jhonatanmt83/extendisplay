//! What the pen and the fingers do, and the messages that tell it to the host.

use protocol::ViewerMessage;

use crate::layout::{Rect, locate};
use crate::pen::{Reading, translate};
use crate::touch::{Gesture, Touch};

#[derive(Clone, Copy, Debug)]
pub enum Input {
    Pen(Reading),
    PenAway,
    Finger {
        id: u32,
        point: (i32, i32),
        touching: bool,
    },
    FingerCancelled(u32),
}

#[derive(Default)]
pub struct Interpreter(Touch);

impl Interpreter {
    /// `image` is where the display of the host is on the screen.
    pub fn messages(&mut self, input: Input, image: Rect) -> Vec<ViewerMessage> {
        let gestures = match input {
            Input::Pen(_) => self.0.pen(true),
            Input::PenAway => self.0.pen(false),
            Input::Finger {
                id,
                point,
                touching,
            } => self.0.finger(id, point, touching),
            Input::FingerCancelled(id) => self.0.cancel(id),
        };
        // First ends what the fingers were doing, then moves the pen.
        let fingers = gestures.into_iter().map(|gesture| message(gesture, image));
        let pen = match input {
            Input::Pen(reading) => Some(ViewerMessage::Pen(translate(&reading, image))),
            Input::PenAway => Some(ViewerMessage::PenAway),
            Input::Finger { .. } | Input::FingerCancelled(_) => None,
        };
        fingers.chain(pen).collect()
    }
}

fn message(gesture: Gesture, image: Rect) -> ViewerMessage {
    let finger = |point, touching| {
        let (x, y) = locate(image, point);
        ViewerMessage::Finger { x, y, touching }
    };
    match gesture {
        Gesture::Press(point) | Gesture::Drag(point) => finger(point, true),
        Gesture::Lift(point) => finger(point, false),
        Gesture::Scroll(point) => {
            let (x, y) = locate(image, point);
            ViewerMessage::Scroll { x, y }
        }
        Gesture::ScrollEnd => ViewerMessage::ScrollEnd,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::fit;

    #[test]
    fn the_pen_moves_after_the_finger_is_lifted() {
        let image = fit((1920, 1080), (1920, 1080));
        let mut interpreter = Interpreter::default();
        let finger = |x| Input::Finger {
            id: 1,
            point: (x, 0),
            touching: true,
        };
        assert!(interpreter.messages(finger(0), image).is_empty());
        assert_eq!(interpreter.messages(finger(500), image).len(), 2);

        let pen = Input::Pen(Reading {
            point: (0, 0),
            pressure: None,
            tilt: (0, 0),
            touching: false,
            button: false,
        });
        let messages = interpreter.messages(pen, image);
        assert!(matches!(
            messages[..],
            [
                ViewerMessage::Finger {
                    touching: false,
                    ..
                },
                ViewerMessage::Pen(_)
            ]
        ));
        assert_eq!(
            interpreter.messages(Input::PenAway, image),
            [ViewerMessage::PenAway]
        );
        // It was already lifted.
        let cancelled = Input::FingerCancelled(1);
        assert!(interpreter.messages(cancelled, image).is_empty());
    }
}
