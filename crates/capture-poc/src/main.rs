//! Records the virtual display to an H.264 file and reports the timings.
//!
//! Usage: `capture-poc OUTPUT.h264 [SECONDS] [MAX_CAPTURE_FPS]`, where 0, the
//! default, captures every frame. Run it through `bundle.sh`, so macOS grants screen recording to
//! this app only and not to the terminal.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use capture_poc::capture::{self, Capture, Event};
use capture_poc::encoder::{self, Encoder};
use capture_poc::stats::Stats;
use capture_poc::test_pattern;
use objc2::MainThreadMarker;
use objc2_core_foundation::CGSize;
use objc2_core_graphics::{CGPreflightScreenCaptureAccess, CGRequestScreenCaptureAccess};
use objc2_core_media::CMClock;
use virtual_display_poc::displays::{active_displays, pump, wait_until};
use virtual_display_poc::virtual_display::{self, VirtualDisplay};

const WIDTH: u32 = 1920;
const HEIGHT: u32 = 1080;
const FPS: i32 = 60;
const BITS_PER_SECOND: i32 = 20_000_000;
const DEFAULT_SECONDS: u64 = 10;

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
    let usage = || "usage: capture-poc OUTPUT.h264 [SECONDS] [MAX_CAPTURE_FPS]".to_string();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (path, options) = match args.as_slice() {
        [path, options @ ..] if options.len() <= 2 => (path, options),
        _ => return Err(usage()),
    };
    let seconds = match options.first() {
        Some(seconds) => seconds.parse::<u32>().map_err(|_| usage())?.into(),
        None => DEFAULT_SECONDS,
    };
    let max_fps = match options.get(1) {
        Some(max_fps) => max_fps.parse::<u16>().map_err(|_| usage())?.into(),
        // A limit equal to the refresh rate delays each frame by about 7 ms.
        None => 0,
    };

    if !CGPreflightScreenCaptureAccess() {
        CGRequestScreenCaptureAccess();
        return Err(
            "permission missing: enable this app in System Settings > Privacy & Security > \
             Screen & System Audio Recording, then run it again"
                .into(),
        );
    }

    let main = MainThreadMarker::new().ok_or("not on the main thread")?;
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    ctrlc::set_handler(move || flag.store(true, Ordering::SeqCst)).map_err(|e| e.to_string())?;

    let display = VirtualDisplay::create(&virtual_display::Config {
        name: "Extendisplay",
        width: WIDTH,
        height: HEIGHT,
        refresh_rate: FPS.into(),
        size_mm: CGSize::new(344.0, 194.0),
        vendor_id: 0x4558,
        product_id: 0x0001,
        serial: 1,
    })
    .map_err(|e| e.to_string())?;
    let id = display.id();
    if !wait_until(|| Ok(active_displays()?.contains(&id)))? {
        return Err(format!("display {id} never became active"));
    }

    let mut window = None;
    wait_until(|| {
        window = test_pattern::show(main, id);
        Ok(window.is_some())
    })?;
    let window = window.ok_or("AppKit never listed the display")?;
    let mut source = None;
    wait_until(|| {
        source = capture::find_display(id)?;
        Ok(source.is_some())
    })?;
    let source = source.ok_or("ScreenCaptureKit never listed the display")?;

    let stats = Arc::new(Mutex::new(Stats::default()));
    let file = File::create(path).map_err(|e| format!("could not create {path}: {e}"))?;
    let file = Arc::new(Mutex::new(BufWriter::new(file)));

    let encoder = {
        let (stats, file) = (Arc::clone(&stats), Arc::clone(&file));
        let config = encoder::Config {
            width: WIDTH as i32,
            height: HEIGHT as i32,
            fps: FPS,
            bits_per_second: BITS_PER_SECOND,
        };
        Arc::new(Encoder::new(&config, move |frame| {
            let written = frame.and_then(|frame| {
                file.lock()
                    .unwrap()
                    .write_all(&frame.data)
                    .map_err(|e| format!("could not write: {e}"))?;
                Ok(frame)
            });
            let mut stats = stats.lock().unwrap();
            match written {
                Ok(frame) => {
                    stats.encode.push(frame.encode_time.as_secs_f64() * 1000.0);
                    stats.bytes += frame.data.len();
                    stats.keyframes += usize::from(frame.keyframe);
                }
                Err(error) => stats.errors.push(error),
            }
        })?)
    };

    let capture = {
        let (stats, encoder) = (Arc::clone(&stats), Arc::clone(&encoder));
        Capture::start(
            &source,
            (WIDTH as usize, HEIGHT as usize),
            max_fps,
            move |event| {
                let result = match event {
                    Event::Frame(image, timestamp) => {
                        let (now, shown) = unsafe {
                            (
                                CMClock::host_time_clock().time().seconds(),
                                timestamp.seconds(),
                            )
                        };
                        {
                            let mut stats = stats.lock().unwrap();
                            stats.timestamps.push(shown);
                            stats.capture.push((now - shown) * 1000.0);
                        }
                        encoder.encode(image, timestamp)
                    }
                    Event::Unchanged => {
                        stats.lock().unwrap().unchanged += 1;
                        Ok(())
                    }
                    Event::Stopped(reason) => Err(reason),
                };
                if let Err(error) = result {
                    stats.lock().unwrap().errors.push(error);
                }
            },
        )?
    };

    println!("recording {seconds} s, Ctrl+C stops earlier");
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < deadline && !stop.load(Ordering::SeqCst) {
        pump();
    }

    let stopped = capture.stop();
    encoder.finish()?;
    window.close();
    file.lock()
        .unwrap()
        .flush()
        .map_err(|e| format!("could not write {path}: {e}"))?;
    let stats = stats.lock().unwrap();
    print!("{stats}");
    stopped?;
    if stats.encode.is_empty() {
        return Err("no frames were encoded".into());
    }
    if !stats.errors.is_empty() {
        return Err("the recording is incomplete".into());
    }
    Ok(())
}
