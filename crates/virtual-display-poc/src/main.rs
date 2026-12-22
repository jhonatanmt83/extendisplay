//! Creates a virtual display and keeps it alive until Ctrl+C.

use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use objc2_core_foundation::CGSize;
use objc2_core_graphics::{CGDisplayBounds, CGDisplayIsInMirrorSet};
use virtual_display_poc::displays::{active_displays, pump, wait_until};
use virtual_display_poc::virtual_display::{Config, VirtualDisplay};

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
