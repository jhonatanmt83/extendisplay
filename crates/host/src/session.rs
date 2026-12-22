//! Streams the display to one viewer until it disconnects.

use std::collections::HashMap;
use std::fmt;
use std::io::{self, BufReader};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use capture_poc::capture::{self, Capture};
use capture_poc::encoder::{self, EncodedFrame, Encoder};
use capture_poc::stats::percentile;
use objc2_core_foundation::CFRetained;
use objc2_core_media::CMTime;
use objc2_core_video::CVImageBuffer;
use protocol::{HostMessage, Rejection, VERSION, ViewerMessage};

use crate::gate::Gate;
use crate::pairing::Pairing;

const MAX_FRAMES_IN_FLIGHT: usize = 4;
const BITS_PER_SECOND: i32 = 20_000_000;
const NETWORK_TIMEOUT: Duration = Duration::from_secs(5);
const REPORT_INTERVAL: Duration = Duration::from_secs(5);

pub struct Display {
    pub id: u32,
    pub width: u32,
    pub height: u32,
    pub fps: i32,
}

struct Frame {
    image: CFRetained<CVImageBuffer>,
    timestamp: CMTime,
}
// SAFETY: a captured image is never modified, and its reference count is atomic.
unsafe impl Send for Frame {}

enum Event {
    Encoded(EncodedFrame),
    EncodeFailed(String),
    Ended(String),
}

/// Returns why the session ended.
pub fn run(
    stream: &TcpStream,
    display: &Display,
    pairing: &mut Pairing,
    stop: &AtomicBool,
) -> Result<String, String> {
    let network = |e: io::Error| format!("network error: {e}");
    stream.set_nodelay(true).map_err(network)?;
    stream
        .set_write_timeout(Some(NETWORK_TIMEOUT))
        .map_err(network)?;
    stream
        .set_read_timeout(Some(NETWORK_TIMEOUT))
        .map_err(network)?;
    let mut writer = stream;
    let mut reader = BufReader::new(stream.try_clone().map_err(network)?);

    if let Some(rejection) = greet(&mut reader, pairing)? {
        HostMessage::Rejected(rejection)
            .write(&mut writer)
            .map_err(network)?;
        return Err(match rejection {
            Rejection::Version => "the viewer has another version".into(),
            Rejection::Code => "wrong code".into(),
        });
    }
    // A still screen sends no frames, so silence is normal from here on.
    stream.set_read_timeout(None).map_err(network)?;
    HostMessage::Welcome {
        width: display.width,
        height: display.height,
    }
    .write(&mut writer)
    .map_err(network)?;
    println!("viewer connected");

    let source =
        capture::find_display(display.id)?.ok_or("ScreenCaptureKit does not list the display")?;
    let gate = Arc::new(Mutex::new(Gate::<Frame>::new(MAX_FRAMES_IN_FLIGHT)));
    let (events, inbox) = mpsc::channel();
    let encoder = {
        let events = events.clone();
        let config = encoder::Config {
            width: display.width as i32,
            height: display.height as i32,
            fps: display.fps,
            bits_per_second: BITS_PER_SECOND,
        };
        Arc::new(Encoder::new(&config, move |result| {
            let _ = events.send(match result {
                Ok(frame) => Event::Encoded(frame),
                Err(reason) => Event::EncodeFailed(reason),
            });
        })?)
    };
    let capture = {
        let (events, gate, encoder) = (events.clone(), Arc::clone(&gate), Arc::clone(&encoder));
        Capture::start(
            &source,
            (display.width as usize, display.height as usize),
            0,
            move |event| match event {
                capture::Event::Frame(image, timestamp) => {
                    let frame = Frame {
                        image: image.into(),
                        timestamp,
                    };
                    let next = gate.lock().unwrap().offer(frame);
                    if let Err(reason) = encode(&encoder, next) {
                        let _ = events.send(Event::EncodeFailed(reason));
                    }
                }
                capture::Event::Unchanged => {}
                capture::Event::Stopped(reason) => {
                    let _ = events.send(Event::Ended(reason));
                }
            },
        )?
    };

    let report = Arc::new(Mutex::new(Report::default()));
    let confirmations = {
        let (gate, encoder, report) =
            (Arc::clone(&gate), Arc::clone(&encoder), Arc::clone(&report));
        std::thread::spawn(move || {
            let reason = loop {
                match ViewerMessage::read(&mut reader) {
                    Ok(ViewerMessage::Presented { frame }) => {
                        if !report.lock().unwrap().presented(frame) {
                            break "the viewer confirmed an unknown frame".to_string();
                        }
                    }
                    Ok(ViewerMessage::Skipped { frame }) => {
                        if !report.lock().unwrap().skipped(frame) {
                            break "the viewer skipped an unknown frame".to_string();
                        }
                    }
                    Ok(ViewerMessage::Hello { .. }) => {
                        break "the viewer sent an unexpected message".to_string();
                    }
                    Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                        break "the viewer disconnected".to_string();
                    }
                    Err(e) => break format!("network error: {e}"),
                }
                let next = gate.lock().unwrap().release();
                if let Err(reason) = encode(&encoder, next) {
                    break reason;
                }
            };
            let _ = events.send(Event::Ended(reason));
        })
    };

    let mut next_id = 0u32;
    let mut next_report = Instant::now() + REPORT_INTERVAL;
    let reason = loop {
        if stop.load(Ordering::SeqCst) {
            break "stopped".to_string();
        }
        if Instant::now() >= next_report {
            print!("{}", report.lock().unwrap().take());
            next_report += REPORT_INTERVAL;
        }
        match inbox.recv_timeout(Duration::from_millis(100)) {
            Ok(Event::Encoded(frame)) => {
                let id = next_id;
                next_id = next_id.wrapping_add(1);
                report.lock().unwrap().sent(id, &frame);
                let message = HostMessage::Frame {
                    id,
                    data: frame.data,
                };
                if let Err(e) = message.write(&mut writer) {
                    break format!("network error: {e}");
                }
            }
            Ok(Event::EncodeFailed(reason)) => {
                eprintln!("frame skipped: {reason}");
                let next = gate.lock().unwrap().release();
                if let Err(reason) = encode(&encoder, next) {
                    break reason;
                }
            }
            Ok(Event::Ended(reason)) => break reason,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break "the capture ended".to_string(),
        }
    };
    print!("{}", report.lock().unwrap().take());

    // Closing the socket ends the confirmations thread.
    let _ = stream.shutdown(Shutdown::Both);
    let _ = confirmations.join();
    if let Err(error) = capture.stop() {
        eprintln!("{error}");
    }
    Ok(reason)
}

fn greet(
    reader: &mut BufReader<TcpStream>,
    pairing: &mut Pairing,
) -> Result<Option<Rejection>, String> {
    match ViewerMessage::read(reader) {
        Ok(ViewerMessage::Hello { version, .. }) if version != VERSION => {
            Ok(Some(Rejection::Version))
        }
        Ok(ViewerMessage::Hello { code, .. }) => {
            Ok((!pairing.accepts(&code)).then_some(Rejection::Code))
        }
        Ok(_) => Err("the viewer did not introduce itself".into()),
        Err(e) => Err(format!("the viewer did not introduce itself: {e}")),
    }
}

fn encode(encoder: &Encoder, frame: Option<Frame>) -> Result<(), String> {
    match frame {
        Some(frame) => encoder.encode(&frame.image, frame.timestamp),
        None => Ok(()),
    }
}

/// Timings since the last report, all on this computer's clock.
#[derive(Default)]
struct Report {
    captured_at: HashMap<u32, Instant>,
    since: Option<Instant>,
    /// Milliseconds from the capture until the viewer confirmed the frame.
    delays: Vec<f64>,
    skipped: usize,
    bytes: usize,
}

impl Report {
    fn sent(&mut self, id: u32, frame: &EncodedFrame) {
        let now = Instant::now();
        self.since.get_or_insert(now);
        self.bytes += frame.data.len();
        self.captured_at.insert(id, now - frame.encode_time);
    }

    /// Returns false if the frame was not waiting for a confirmation.
    fn presented(&mut self, id: u32) -> bool {
        let Some(captured_at) = self.captured_at.remove(&id) else {
            return false;
        };
        self.delays
            .push(captured_at.elapsed().as_secs_f64() * 1000.0);
        true
    }

    /// Returns false if the frame was not waiting for a confirmation.
    fn skipped(&mut self, id: u32) -> bool {
        let known = self.captured_at.remove(&id).is_some();
        self.skipped += usize::from(known);
        known
    }

    /// Keeps the frames that still wait for their confirmation.
    fn take(&mut self) -> Report {
        Report {
            captured_at: HashMap::new(),
            since: self.since.replace(Instant::now()),
            delays: std::mem::take(&mut self.delays),
            skipped: std::mem::take(&mut self.skipped),
            bytes: std::mem::take(&mut self.bytes),
        }
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (Some(since), Some(median), Some(p95)) = (
            self.since,
            percentile(&self.delays, 50),
            percentile(&self.delays, 95),
        ) else {
            return writeln!(f, "no new frames");
        };
        let seconds = since.elapsed().as_secs_f64();
        writeln!(
            f,
            "{:.1} fps, {} skipped, {:.1} Mbps, capture to confirmation: median {median:.1} ms, 95% under {p95:.1} ms",
            self.delays.len() as f64 / seconds,
            self.skipped,
            self.bytes as f64 * 8.0 / seconds / 1e6,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_is_confirmed_once_even_across_reports() {
        let mut report = Report::default();
        report.sent(
            3,
            &EncodedFrame {
                data: vec![0; 10],
                keyframe: true,
                encode_time: Duration::from_millis(5),
            },
        );
        assert_eq!(report.take().bytes, 10);
        assert!(report.presented(3));
        assert!(report.delays[0] >= 5.0);
        assert!(!report.presented(3));
        assert!(!report.presented(4));
    }

    #[test]
    fn a_skipped_frame_does_not_count_as_shown() {
        let mut report = Report::default();
        report.sent(
            1,
            &EncodedFrame {
                data: vec![0; 10],
                keyframe: false,
                encode_time: Duration::from_millis(5),
            },
        );
        assert!(report.skipped(1));
        assert!(!report.skipped(1));
        assert!(!report.presented(1));
        assert!(report.delays.is_empty());
        assert_eq!(report.take().skipped, 1);
        assert_eq!(report.skipped, 0);
    }
}
