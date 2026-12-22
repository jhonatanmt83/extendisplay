//! Decides which decoded frames reach the screen.

/// Keeps the image moving, slower, when the computer cannot decode every frame in time.
const MAX_SKIPPED_IN_A_ROW: u32 = 3;

/// Every frame must be decoded, but only the newest is worth showing: the screen
/// is as fast as the stream, so a queue would never empty by itself.
pub fn must_show(newer_waiting: bool, skipped_in_a_row: u32) -> bool {
    !newer_waiting || skipped_in_a_row >= MAX_SKIPPED_IN_A_ROW
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_stale_frames_but_never_freezes() {
        assert!(must_show(false, 0));
        assert!(!must_show(true, 0));
        assert!(!must_show(true, MAX_SKIPPED_IN_A_ROW - 1));
        assert!(must_show(true, MAX_SKIPPED_IN_A_ROW));
    }
}
