//! Translates the pen and touch events of GTK.

use gtk4::gdk::{AxisUse, ButtonEvent, Event, EventType};
use gtk4::glib::translate::ToGlibPtr;

use crate::input::Input;
use crate::pen::Reading;

const FULL_PRESSURE: f64 = 1024.0;

/// GTK tells when the tip and the side button change, not how they are.
#[derive(Default)]
pub struct Reader {
    touching: bool,
    button: bool,
}

/// Where the pen is and how it is held.
struct Pose {
    point: (f64, f64),
    /// From 0 to 1.
    pressure: Option<f64>,
    /// From -1 to 1, a right angle to each side.
    tilt: (Option<f64>, Option<f64>),
}

impl Reader {
    /// Everything that the pen or a finger did, oldest first. The mouse does nothing.
    /// `scale` is how many pixels of the screen has each unit of GTK.
    pub fn read(&mut self, event: &Event, scale: f64) -> Vec<Input> {
        let kind = event.event_type();
        match kind {
            EventType::TouchBegin
            | EventType::TouchUpdate
            | EventType::TouchEnd
            | EventType::TouchCancel => finger(event, kind, scale).into_iter().collect(),
            _ if event.device_tool().is_none() => Vec::new(),
            EventType::ProximityOut => {
                *self = Self::default();
                vec![Input::PenAway]
            }
            EventType::ButtonPress | EventType::ButtonRelease => {
                let button = event.downcast_ref::<ButtonEvent>().map(ButtonEvent::button);
                self.change(button, kind == EventType::ButtonPress);
                self.now(event, scale)
            }
            EventType::MotionNotify => {
                // Movements that GTK joined into this one.
                let earlier = event.history().into_iter().map(|moment| {
                    let (axes, flags) = (*moment.axes(), moment.flags());
                    let axis =
                        |use_: AxisUse, flag| flags.contains(flag).then(|| axes[index(use_)]);
                    use gtk4::gdk::AxisFlags as Has;
                    Pose {
                        point: (axes[index(AxisUse::X)], axes[index(AxisUse::Y)]),
                        pressure: axis(AxisUse::Pressure, Has::PRESSURE),
                        tilt: (
                            axis(AxisUse::Xtilt, Has::XTILT),
                            axis(AxisUse::Ytilt, Has::YTILT),
                        ),
                    }
                });
                let mut inputs: Vec<_> = earlier.map(|pose| self.pen(&pose, scale)).collect();
                inputs.extend(self.now(event, scale));
                inputs
            }
            _ => Vec::new(),
        }
    }

    fn change(&mut self, button: Option<u32>, pressed: bool) {
        // The number of the side button depends on the version of GTK.
        match button {
            Some(1) => self.touching = pressed,
            _ => self.button = pressed,
        }
    }

    fn now(&self, event: &Event, scale: f64) -> Vec<Input> {
        let pose = event.position().map(|point| Pose {
            point,
            pressure: event.axis(AxisUse::Pressure),
            tilt: (event.axis(AxisUse::Xtilt), event.axis(AxisUse::Ytilt)),
        });
        pose.iter().map(|pose| self.pen(pose, scale)).collect()
    }

    fn pen(&self, pose: &Pose, scale: f64) -> Input {
        let degrees = |tilt: Option<f64>| (tilt.unwrap_or(0.0) * 90.0).round() as i32;
        Input::Pen(Reading {
            point: pixels(pose.point, scale),
            pressure: pose
                .pressure
                .map(|pressure| (pressure.clamp(0.0, 1.0) * FULL_PRESSURE).round() as u32),
            tilt: (degrees(pose.tilt.0), degrees(pose.tilt.1)),
            touching: self.touching,
            button: self.button,
        })
    }
}

fn index(axis: AxisUse) -> usize {
    use gtk4::glib::translate::IntoGlib;
    axis.into_glib() as usize
}

fn finger(event: &Event, kind: EventType, scale: f64) -> Option<Input> {
    let sequence = event.event_sequence();
    // GTK uses the address only as a number that is different for each finger.
    let id = ToGlibPtr::<*const gtk4::gdk::ffi::GdkEventSequence>::to_glib_none(&sequence).0
        as usize as u32;
    if kind == EventType::TouchCancel {
        return Some(Input::FingerCancelled(id));
    }
    Some(Input::Finger {
        id,
        point: pixels(event.position()?, scale),
        touching: kind != EventType::TouchEnd,
    })
}

fn pixels((x, y): (f64, f64), scale: f64) -> (i32, i32) {
    ((x * scale) as i32, (y * scale) as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(reader: &Reader, pose: Pose, scale: f64) -> Reading {
        match reader.pen(&pose, scale) {
            Input::Pen(reading) => reading,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn keeps_the_pressure_and_the_tilt() {
        let pose = Pose {
            point: (100.5, 20.0),
            pressure: Some(0.5),
            tilt: (Some(-40.0 / 90.0), Some(15.0 / 90.0)),
        };
        let reading = read(&Reader::default(), pose, 2.0);
        assert_eq!(reading.point, (201, 40));
        assert_eq!(reading.pressure, Some(512));
        assert_eq!(reading.tilt, (-40, 15));
        assert!(!reading.touching && !reading.button);
    }

    #[test]
    fn tells_the_tip_from_the_side_button() {
        let mut reader = Reader::default();
        let pose = || Pose {
            point: (0.0, 0.0),
            pressure: None,
            tilt: (None, None),
        };
        reader.change(Some(1), true);
        let reading = read(&reader, pose(), 1.0);
        assert!(reading.touching && !reading.button);
        assert_eq!(reading.pressure, None);
        // GTK 4.14 calls it 2, other versions 3.
        for side in [2, 3] {
            reader.change(Some(side), true);
            assert!(read(&reader, pose(), 1.0).button);
            reader.change(Some(side), false);
            let reading = read(&reader, pose(), 1.0);
            assert!(reading.touching && !reading.button);
        }
    }
}
