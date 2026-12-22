//! Builds the tablet events that macOS apps read as pen input.

use objc2_core_foundation::{CFRetained, CGPoint};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventMouseSubtype, CGEventTapLocation, CGEventType, CGMouseButton,
};

const DEVICE_ID: i64 = 1;
/// `NSPointingDeviceTypePen`.
const POINTER_TYPE_PEN: i64 = 1;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub position: CGPoint,
    /// 0.0 to 1.0.
    pub pressure: f64,
    /// -1.0 to 1.0 on each axis.
    pub tilt: (f64, f64),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    Hover,
    Down,
    Drag,
    Up,
}

/// Tells apps that a pen came near the surface or left it. Chromium needs this
/// to report the pointer as a pen instead of a mouse.
pub fn proximity_event(position: CGPoint, entering: bool) -> Option<CFRetained<CGEvent>> {
    let event = CGEvent::new(None)?;
    let e = Some(&*event);
    CGEvent::set_type(e, CGEventType::TabletProximity);
    CGEvent::set_location(e, position);
    set_proximity_fields(e, entering);
    Some(event)
}

/// A mouse move that carries the same proximity data.
pub fn proximity_move_event(position: CGPoint, entering: bool) -> Option<CFRetained<CGEvent>> {
    let event = mouse_event(CGEventType::MouseMoved, position)?;
    let e = Some(&*event);
    set_subtype(e, CGEventMouseSubtype::TabletProximity);
    set_proximity_fields(e, entering);
    Some(event)
}

pub fn point_event(phase: Phase, sample: Sample) -> Option<CFRetained<CGEvent>> {
    let event = mouse_event(
        match phase {
            Phase::Hover => CGEventType::MouseMoved,
            Phase::Down => CGEventType::LeftMouseDown,
            Phase::Drag => CGEventType::LeftMouseDragged,
            Phase::Up => CGEventType::LeftMouseUp,
        },
        sample.position,
    )?;
    let e = Some(&*event);
    set_subtype(e, CGEventMouseSubtype::TabletPoint);
    if phase != Phase::Hover {
        CGEvent::set_integer_value_field(e, CGEventField::MouseEventClickState, 1);
    }
    let touching = matches!(phase, Phase::Down | Phase::Drag);
    CGEvent::set_integer_value_field(e, CGEventField::TabletEventPointButtons, touching.into());
    CGEvent::set_integer_value_field(e, CGEventField::TabletEventDeviceID, DEVICE_ID);
    for (field, value) in [
        (CGEventField::MouseEventPressure, sample.pressure),
        (CGEventField::TabletEventPointPressure, sample.pressure),
        (CGEventField::TabletEventTiltX, sample.tilt.0),
        (CGEventField::TabletEventTiltY, sample.tilt.1),
    ] {
        CGEvent::set_double_value_field(e, field, value);
    }
    Some(event)
}

pub fn post(event: &CGEvent) {
    CGEvent::post(CGEventTapLocation::HIDEventTap, Some(event));
}

fn mouse_event(kind: CGEventType, position: CGPoint) -> Option<CFRetained<CGEvent>> {
    CGEvent::new_mouse_event(None, kind, position, CGMouseButton::Left)
}

fn set_subtype(event: Option<&CGEvent>, subtype: CGEventMouseSubtype) {
    CGEvent::set_integer_value_field(event, CGEventField::MouseEventSubtype, subtype.0.into());
}

fn set_proximity_fields(event: Option<&CGEvent>, entering: bool) {
    for (field, value) in [
        (CGEventField::TabletProximityEventDeviceID, DEVICE_ID),
        (CGEventField::TabletProximityEventPointerID, 1),
        (
            CGEventField::TabletProximityEventPointerType,
            POINTER_TYPE_PEN,
        ),
        (
            CGEventField::TabletProximityEventEnterProximity,
            entering.into(),
        ),
    ] {
        CGEvent::set_integer_value_field(event, field, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: Sample = Sample {
        position: CGPoint { x: 120.0, y: 80.0 },
        pressure: 0.3,
        tilt: (0.25, -0.5),
    };

    #[test]
    fn point_event_carries_tablet_data() {
        for (phase, kind) in [
            (Phase::Hover, CGEventType::MouseMoved),
            (Phase::Down, CGEventType::LeftMouseDown),
            (Phase::Drag, CGEventType::LeftMouseDragged),
            (Phase::Up, CGEventType::LeftMouseUp),
        ] {
            let event = point_event(phase, SAMPLE).unwrap();
            let e = Some(&*event);
            assert_eq!(CGEvent::r#type(e), kind);
            assert_eq!(CGEvent::location(e), SAMPLE.position);
            assert_eq!(
                CGEvent::integer_value_field(e, CGEventField::MouseEventSubtype),
                i64::from(CGEventMouseSubtype::TabletPoint.0)
            );
            for (field, expected) in [
                (CGEventField::TabletEventPointPressure, SAMPLE.pressure),
                (CGEventField::TabletEventTiltX, SAMPLE.tilt.0),
                (CGEventField::TabletEventTiltY, SAMPLE.tilt.1),
            ] {
                let actual = CGEvent::double_value_field(e, field);
                assert!(
                    (actual - expected).abs() < 1e-3,
                    "{phase:?} {field:?}: {actual} != {expected}"
                );
            }
        }
    }

    #[test]
    fn proximity_events_identify_a_pen() {
        for entering in [true, false] {
            for event in [
                proximity_event(SAMPLE.position, entering).unwrap(),
                proximity_move_event(SAMPLE.position, entering).unwrap(),
            ] {
                let get = |field| CGEvent::integer_value_field(Some(&event), field);
                assert_eq!(
                    get(CGEventField::TabletProximityEventPointerType),
                    POINTER_TYPE_PEN
                );
                assert_eq!(
                    get(CGEventField::TabletProximityEventEnterProximity),
                    i64::from(entering)
                );
            }
        }
    }
}
