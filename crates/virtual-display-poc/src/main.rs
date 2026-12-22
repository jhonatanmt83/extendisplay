//! Creates a virtual display and keeps it alive until Ctrl+C.

mod virtual_display;

use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use objc2_core_foundation::{CFRunLoop, CGSize, kCFRunLoopDefaultMode};
use objc2_core_graphics::{
    CGDisplayBounds, CGDisplayIsInMirrorSet, CGError, CGGetActiveDisplayList,
};
use virtual_display::{Config, VirtualDisplay};

const TIMEOUT: Duration = Duration::from_secs(5);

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
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    ctrlc::set_handler(move || flag.store(true, Ordering::SeqCst)).map_err(|e| e.to_string())?;

    let before = active_displays()?;
    println!("active displays before: {}", before.len());

    let display = VirtualDisplay::create(&Config {
        name: "Extendisplay",
        width: 1920,
        height: 1080,
        refresh_rate: 60.0,
        size_mm: CGSize::new(344.0, 194.0),
        vendor_id: 0x4558,
        product_id: 0x0001,
        serial: 1,
    })
    .map_err(|e| e.to_string())?;
    let id = display.id();

    if !wait_until(|| Ok(active_displays()?.contains(&id)))? {
        return Err(format!("display {id} was created but never became active"));
    }
    println!("active displays now: {}", active_displays()?.len());
    let bounds = CGDisplayBounds(id);
    println!(
        "display {id}: {}x{} at ({}, {}), mirrored: {}",
        bounds.size.width,
        bounds.size.height,
        bounds.origin.x,
        bounds.origin.y,
        CGDisplayIsInMirrorSet(id)
    );
    println!("press Ctrl+C to remove it");

    while !stop.load(Ordering::SeqCst) {
        pump();
    }

    drop(display);
    if !wait_until(|| Ok(!active_displays()?.contains(&id)))? {
        return Err(format!("display {id} is still active after release"));
    }
    println!("removed, active displays: {}", active_displays()?.len());
    Ok(())
}

fn active_displays() -> Result<Vec<u32>, String> {
    let mut ids = [0u32; 32];
    let mut count = 0u32;
    let status = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
    if status != CGError::Success {
        return Err(format!("could not list displays: {status:?}"));
    }
    Ok(ids[..count as usize].to_vec())
}

fn wait_until(mut done: impl FnMut() -> Result<bool, String>) -> Result<bool, String> {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if done()? {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        pump();
    }
}

/// Services the main queue. The sleep avoids spinning when the run loop has no sources.
fn pump() {
    CFRunLoop::run_in_mode(unsafe { kCFRunLoopDefaultMode }, 0.05, false);
    std::thread::sleep(Duration::from_millis(20));
}
