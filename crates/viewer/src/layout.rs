//! Where the image goes on the screen.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// Largest centered rectangle that keeps the proportions of the source.
pub fn fit(source: (u32, u32), screen: (u32, u32)) -> Rect {
    let (source_w, source_h) = (u64::from(source.0.max(1)), u64::from(source.1.max(1)));
    let (screen_w, screen_h) = (u64::from(screen.0), u64::from(screen.1));
    let (width, height) = if screen_w * source_h <= screen_h * source_w {
        (screen_w, screen_w * source_h / source_w)
    } else {
        (screen_h * source_w / source_h, screen_h)
    };
    let (left, top) = ((screen_w - width) / 2, (screen_h - height) / 2);
    Rect {
        left: left as i32,
        top: top as i32,
        right: (left + width) as i32,
        bottom: (top + height) as i32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_proportions_and_centers() {
        for (screen, expected) in [
            ((1920, 1080), (0, 0, 1920, 1080)),
            ((2880, 1800), (0, 90, 2880, 1710)),
            ((2560, 1080), (320, 0, 2240, 1080)),
        ] {
            let (left, top, right, bottom) = expected;
            assert_eq!(
                fit((1920, 1080), screen),
                Rect {
                    left,
                    top,
                    right,
                    bottom
                }
            );
        }
    }
}
