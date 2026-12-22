//! Translates the pen of the laptop into the one of the protocol.

use protocol::Pen;

use crate::layout::{Rect, locate};

const WINDOWS_FULL_PRESSURE: u32 = 1024;

/// A pen sample as Windows reports it. Linux converts its own to this.
#[derive(Clone, Copy, Debug)]
pub struct Reading {
    /// Pixels of the screen.
    pub point: (i32, i32),
    /// `None` if the pen does not measure it.
    pub pressure: Option<u32>,
    /// Degrees.
    pub tilt: (i32, i32),
    pub touching: bool,
    pub button: bool,
}

pub fn translate(reading: &Reading, image: Rect) -> Pen {
    let (x, y) = locate(image, reading.point);
    let pressure = match reading.pressure {
        _ if !reading.touching => 0,
        Some(pressure) => pressure.min(WINDOWS_FULL_PRESSURE),
        None => WINDOWS_FULL_PRESSURE / 2,
    };
    let degrees = |tilt: i32| tilt.clamp(-90, 90) as i8;
    Pen {
        x,
        y,
        pressure: (pressure * u32::from(u16::MAX) / WINDOWS_FULL_PRESSURE) as u16,
        tilt_x: degrees(reading.tilt.0),
        tilt_y: degrees(reading.tilt.1),
        touching: reading.touching,
        button: reading.button,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::fit;

    #[test]
    fn keeps_the_whole_range_of_the_pressure() {
        let image = fit((1920, 1080), (1920, 1080));
        let pressure = |pressure, touching| {
            let reading = Reading {
                point: (0, 0),
                pressure,
                tilt: (0, 0),
                touching,
                button: false,
            };
            translate(&reading, image).pressure
        };
        assert_eq!(pressure(Some(1024), true), u16::MAX);
        assert_eq!(pressure(Some(0), true), 0);
        assert!(pressure(Some(1), true) > 0);
        assert_eq!(pressure(None, true), u16::MAX / 2);
        assert_eq!(pressure(Some(500), false), 0);
    }
}
