//! The only module that touches the private `CGVirtualDisplay` API.
//!
//! Classes and selectors are resolved at runtime, so a macOS release that
//! removes them produces an error instead of a crash.

use std::ffi::CStr;
use std::fmt;
use std::panic::AssertUnwindSafe;

use dispatch2::DispatchQueue;
use objc2::exception;
use objc2::rc::{Allocated, Retained, autoreleasepool};
use objc2::runtime::{AnyClass, AnyObject, Sel};
use objc2::{msg_send, sel};
use objc2_core_foundation::CGSize;
use objc2_foundation::{NSArray, NSString};

const DESCRIPTOR: &CStr = c"CGVirtualDisplayDescriptor";
const DISPLAY: &CStr = c"CGVirtualDisplay";
const MODE: &CStr = c"CGVirtualDisplayMode";
const SETTINGS: &CStr = c"CGVirtualDisplaySettings";

pub struct Config<'a> {
    pub name: &'a str,
    pub width: u32,
    pub height: u32,
    pub refresh_rate: f64,
    pub size_mm: CGSize,
    /// macOS uses vendor, product and serial to remember the arrangement.
    pub vendor_id: u32,
    pub product_id: u32,
    pub serial: u32,
}

#[derive(Debug, PartialEq)]
pub enum Error {
    MissingApi(Vec<String>),
    CreationRefused,
    SettingsRefused,
    Exception(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingApi(names) => {
                write!(f, "private API missing on this macOS: {}", names.join(", "))
            }
            Self::CreationRefused => write!(f, "macOS refused to create the virtual display"),
            Self::SettingsRefused => write!(f, "macOS rejected the virtual display settings"),
            Self::Exception(reason) => write!(f, "private API raised an exception: {reason}"),
        }
    }
}

/// The display exists for as long as this value is alive.
pub struct VirtualDisplay {
    _object: Retained<AnyObject>,
    id: u32,
}

impl VirtualDisplay {
    pub fn create(config: &Config) -> Result<Self, Error> {
        let missing = missing_api(&required_api());
        if !missing.is_empty() {
            return Err(Error::MissingApi(missing));
        }
        // The pool guarantees that no autoreleased reference outlives `Self`.
        autoreleasepool(|_| {
            exception::catch(AssertUnwindSafe(|| unsafe { create_unchecked(config) }))
                .unwrap_or_else(|e| Err(Error::Exception(format!("{e:?}"))))
        })
    }

    pub fn id(&self) -> u32 {
        self.id
    }
}

type Requirement = (&'static CStr, Vec<Sel>);

fn required_api() -> Vec<Requirement> {
    vec![
        (
            DESCRIPTOR,
            vec![
                sel!(setName:),
                sel!(setMaxPixelsWide:),
                sel!(setMaxPixelsHigh:),
                sel!(setSizeInMillimeters:),
                sel!(setVendorID:),
                sel!(setProductID:),
                sel!(setSerialNum:),
                sel!(setQueue:),
            ],
        ),
        (
            DISPLAY,
            vec![
                sel!(initWithDescriptor:),
                sel!(applySettings:),
                sel!(displayID),
            ],
        ),
        (MODE, vec![sel!(initWithWidth:height:refreshRate:)]),
        (SETTINGS, vec![sel!(setModes:), sel!(setHiDPI:)]),
    ]
}

fn missing_api(required: &[Requirement]) -> Vec<String> {
    let mut missing = Vec::new();
    for (name, selectors) in required {
        let label = name.to_string_lossy();
        let Some(class) = AnyClass::get(name) else {
            missing.push(label.into_owned());
            continue;
        };
        for selector in selectors {
            if class.instance_method(*selector).is_none() {
                missing.push(format!("-[{label} {selector}]"));
            }
        }
    }
    missing
}

fn class(name: &CStr) -> &'static AnyClass {
    AnyClass::get(name).expect("checked by missing_api")
}

/// # Safety
/// `missing_api(&required_api())` must be empty.
unsafe fn create_unchecked(config: &Config) -> Result<VirtualDisplay, Error> {
    unsafe {
        let descriptor: Retained<AnyObject> = msg_send![class(DESCRIPTOR), new];
        let name = NSString::from_str(config.name);
        let _: () = msg_send![&*descriptor, setName: &*name];
        let _: () = msg_send![&*descriptor, setMaxPixelsWide: config.width];
        let _: () = msg_send![&*descriptor, setMaxPixelsHigh: config.height];
        let _: () = msg_send![&*descriptor, setSizeInMillimeters: config.size_mm];
        let _: () = msg_send![&*descriptor, setVendorID: config.vendor_id];
        let _: () = msg_send![&*descriptor, setProductID: config.product_id];
        let _: () = msg_send![&*descriptor, setSerialNum: config.serial];
        let _: () = msg_send![&*descriptor, setQueue: DispatchQueue::main()];

        let allocated: Allocated<AnyObject> = msg_send![class(DISPLAY), alloc];
        let display: Option<Retained<AnyObject>> =
            msg_send![allocated, initWithDescriptor: &*descriptor];
        let display = display.ok_or(Error::CreationRefused)?;

        let allocated: Allocated<AnyObject> = msg_send![class(MODE), alloc];
        let mode: Option<Retained<AnyObject>> = msg_send![
            allocated,
            initWithWidth: config.width,
            height: config.height,
            refreshRate: config.refresh_rate
        ];
        let modes = NSArray::from_retained_slice(&[mode.ok_or(Error::SettingsRefused)?]);

        let settings: Retained<AnyObject> = msg_send![class(SETTINGS), new];
        let _: () = msg_send![&*settings, setHiDPI: 0u32];
        let _: () = msg_send![&*settings, setModes: &*modes];
        let applied: bool = msg_send![&*display, applySettings: &*settings];
        if !applied {
            return Err(Error::SettingsRefused);
        }

        let id: u32 = msg_send![&*display, displayID];
        if id == 0 {
            return Err(Error::CreationRefused);
        }
        Ok(VirtualDisplay {
            _object: display,
            id,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_missing_classes_and_selectors() {
        let required = vec![
            (c"ExtendisplayNoSuchClass", vec![sel!(anything)]),
            (
                c"NSObject",
                vec![sel!(init), sel!(extendisplayNoSuchMethod)],
            ),
        ];
        assert_eq!(
            missing_api(&required),
            [
                "ExtendisplayNoSuchClass",
                "-[NSObject extendisplayNoSuchMethod]"
            ]
        );
    }
}
