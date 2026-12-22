//! Simulates one pen stroke with rising pressure at the cursor position.
//!
//! Usage: `pen-injection-poc [X Y]`, in global screen points.
//!
//! Run it through `bundle.sh`, so macOS grants the permission to this app only
//! and not to the whole terminal.

use std::process::ExitCode;
use std::thread::sleep;
use std::time::Duration;

use objc2_core_foundation::CGPoint;
use objc2_core_graphics::{CGEvent, CGPreflightPostEventAccess, CGRequestPostEventAccess};
use pen_injection_poc::pen::{
    Phase, Sample, point_event, post, proximity_event, proximity_move_event,
};

const COUNTDOWN_SECONDS: u32 = 5;
const SAMPLES: usize = 240;
const INTERVAL: Duration = Duration::from_millis(8);
const WIDTH: f64 = 400.0;
const AMPLITUDE: f64 = 40.0;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let start = parse_start(&args)?;

    if !CGPreflightPostEventAccess() {
        CGRequestPostEventAccess();
        return Err(
            "permission missing: enable this app in System Settings > Privacy & Security > \
             Device Control and Data Access (Accessibility before macOS 27), then run it again"
                .into(),
        );
    }

    let start = match start {
        Some(point) => point,
        None => {
            println!("place the cursor on the canvas, the stroke goes right from there");
            for left in (1..=COUNTDOWN_SECONDS).rev() {
                println!("{left}...");
                sleep(Duration::from_secs(1));
            }
            let event = CGEvent::new(None).ok_or("could not read the cursor position")?;
            CGEvent::location(Some(&event))
        }
    };

    draw(start).ok_or("could not create a pen event")?;
    println!(
        "stroke sent: {SAMPLES} samples from ({}, {})",
        start.x, start.y
    );
    Ok(())
}

fn parse_start(args: &[String]) -> Result<Option<CGPoint>, String> {
    let usage = || "usage: pen-injection-poc [X Y]".to_string();
    match args {
        [] => Ok(None),
        [x, y] => {
            let x: f64 = x.parse().map_err(|_| usage())?;
            let y: f64 = y.parse().map_err(|_| usage())?;
            Ok(Some(CGPoint::new(x, y)))
        }
        _ => Err(usage()),
    }
}

/// All events are built before posting any, so a failure cannot leave the
/// button pressed.
fn draw(start: CGPoint) -> Option<()> {
    let samples: Vec<Sample> = (0..SAMPLES).map(|i| sample(start, i)).collect();
    let (first, last) = (*samples.first()?, *samples.last()?);
    let released = Sample {
        pressure: 0.0,
        ..last
    };

    let mut events = vec![
        proximity_event(start, true)?,
        proximity_move_event(start, true)?,
        point_event(
            Phase::Hover,
            Sample {
                pressure: 0.0,
                ..first
            },
        )?,
        point_event(Phase::Down, first)?,
    ];
    for sample in &samples[1..] {
        events.push(point_event(Phase::Drag, *sample)?);
    }
    events.push(point_event(Phase::Up, released)?);
    events.push(proximity_event(last.position, false)?);
    events.push(proximity_move_event(last.position, false)?);

    for event in &events {
        post(event);
        sleep(INTERVAL);
    }
    Some(())
}

fn sample(start: CGPoint, index: usize) -> Sample {
    let t = index as f64 / (SAMPLES - 1) as f64;
    Sample {
        position: CGPoint::new(
            start.x + WIDTH * t,
            start.y + AMPLITUDE * (t * std::f64::consts::TAU).sin(),
        ),
        pressure: 0.05 + 0.95 * t,
        tilt: (0.3, -0.2),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stroke_pressure_rises_from_light_to_full() {
        let start = CGPoint::new(10.0, 20.0);
        let samples: Vec<Sample> = (0..SAMPLES).map(|i| sample(start, i)).collect();
        assert_eq!(samples[0].position, start);
        assert!((samples[0].pressure - 0.05).abs() < 1e-9);
        assert!((samples[SAMPLES - 1].pressure - 1.0).abs() < 1e-9);
        assert!(samples.windows(2).all(|w| w[0].pressure < w[1].pressure));
    }

    #[test]
    fn rejects_invalid_coordinates() {
        let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(parse_start(&[]), Ok(None));
        assert_eq!(
            parse_start(&args(&["3", "4.5"])),
            Ok(Some(CGPoint::new(3.0, 4.5)))
        );
        assert!(parse_start(&args(&["3"])).is_err());
        assert!(parse_start(&args(&["a", "4"])).is_err());
    }
}
