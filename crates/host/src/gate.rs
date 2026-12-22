//! Limits how many frames are on their way to the viewer.
//!
//! When the viewer falls behind, new frames replace each other here instead of
//! queueing, so the delay stays bounded and the last frame always arrives.

pub struct Gate<T> {
    limit: usize,
    in_flight: usize,
    waiting: Option<T>,
}

impl<T> Gate<T> {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            in_flight: 0,
            waiting: None,
        }
    }

    /// Returns the frame if it must be sent now.
    pub fn offer(&mut self, frame: T) -> Option<T> {
        if self.in_flight < self.limit {
            self.in_flight += 1;
            Some(frame)
        } else {
            self.waiting = Some(frame);
            None
        }
    }

    /// Call it when a frame finished its trip. Returns the next one to send.
    pub fn release(&mut self) -> Option<T> {
        let next = self.waiting.take();
        if next.is_none() {
            self.in_flight = self.in_flight.saturating_sub(1);
        }
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_the_newest_frame_while_full() {
        let mut gate = Gate::new(2);
        assert_eq!(gate.offer(1), Some(1));
        assert_eq!(gate.offer(2), Some(2));
        assert_eq!(gate.offer(3), None);
        assert_eq!(gate.offer(4), None);
        assert_eq!(gate.release(), Some(4));
        // Frame 4 took the place of the finished one, so the gate is still full.
        assert_eq!(gate.offer(5), None);
        assert_eq!(gate.release(), Some(5));
        assert_eq!(gate.release(), None);
        assert_eq!(gate.release(), None);
        assert_eq!(gate.offer(6), Some(6));
        assert_eq!(gate.offer(7), Some(7));
        assert_eq!(gate.offer(8), None);
    }
}
