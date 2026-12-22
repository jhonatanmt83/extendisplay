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

/// Where a point of the screen falls in the image, over the whole range of `u16`.
/// Points in the black borders count as the nearest edge.
pub fn locate(image: Rect, point: (i32, i32)) -> (u16, u16) {
    let scale = |value: i32, start: i32, end: i32| {
        let last = i64::from((end - start - 1).max(1));
        let offset = i64::from(value - start).clamp(0, last);
        (offset * i64::from(u16::MAX) / last) as u16
    };
    (
        scale(point.0, image.left, image.right),
        scale(point.1, image.top, image.bottom),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_the_pen_in_the_image() {
        let image = fit((1920, 1080), (2880, 1800));
        assert_eq!(locate(image, (0, 90)), (0, 0));
        assert_eq!(locate(image, (2879, 1709)), (u16::MAX, u16::MAX));
        assert_eq!(locate(image, (-5, 0)), (0, 0));
        assert_eq!(locate(image, (3000, 1799)), (u16::MAX, u16::MAX));
        let (x, y) = locate(image, (1440, 900));
        assert!(x.abs_diff(32_768) < 20 && y.abs_diff(32_768) < 25);
    }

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
