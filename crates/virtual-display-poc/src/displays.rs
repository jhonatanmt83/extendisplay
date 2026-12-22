//! Helpers to wait for macOS to add or remove a display.

use std::time::{Duration, Instant};

use objc2_core_foundation::{CFRunLoop, kCFRunLoopDefaultMode};
use objc2_core_graphics::{CGError, CGGetActiveDisplayList};

const TIMEOUT: Duration = Duration::from_secs(5);

pub fn active_displays() -> Result<Vec<u32>, String> {
    let mut ids = [0u32; 32];
    let mut count = 0u32;
    let status = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
    if status != CGError::Success {
        return Err(format!("could not list displays: {status:?}"));
    }
    Ok(ids[..count as usize].to_vec())
}

/// Pumps the main run loop until `done` returns true. Returns false after 5 seconds.
pub fn wait_until(mut done: impl FnMut() -> Result<bool, String>) -> Result<bool, String> {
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
pub fn pump() {
    CFRunLoop::run_in_mode(unsafe { kCFRunLoopDefaultMode }, 0.05, false);
    std::thread::sleep(Duration::from_millis(20));
}
