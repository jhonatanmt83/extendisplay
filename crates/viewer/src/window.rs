//! A borderless window over the main screen.

use std::cell::{Cell, RefCell};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{BLACK_BRUSH, GetStockObject, HBRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::Input::Pointer::{
    GetPointerInfo, GetPointerPenInfoHistory, GetPointerType, POINTER_FLAG_CANCELED,
    POINTER_FLAG_INCONTACT, POINTER_INFO, POINTER_PEN_INFO,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Result, w};

use crate::pen::Reading;

/// Windows can group more samples than these, but never does at this rate.
const MAX_GROUPED: usize = 64;

#[derive(Clone, Copy)]
pub enum Input {
    Pen(Reading),
    PenAway,
    Finger {
        id: u32,
        point: (i32, i32),
        touching: bool,
    },
    FingerCancelled(u32),
}

type InputHandler = Box<dyn FnMut(Input)>;

thread_local! {
    /// Windows calls `on_message` without a way to pass it anything of ours.
    static ON_INPUT: RefCell<Option<InputHandler>> = const { RefCell::new(None) };
    static NEAR_PEN: Cell<Option<u32>> = const { Cell::new(None) };
}

pub struct Window {
    pub handle: HWND,
    pub size: (u32, u32),
}

/// Lets another thread close the window.
#[derive(Clone, Copy)]
pub struct Closer(isize);

impl Window {
    pub fn open() -> Result<Self> {
        unsafe {
            let instance = GetModuleHandleW(None)?.into();
            let class = WNDCLASSW {
                lpfnWndProc: Some(on_message),
                hInstance: instance,
                hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
                lpszClassName: w!("Extendisplay"),
                ..Default::default()
            };
            // Fails if an earlier window already registered it, which is fine:
            // without a class, creating the window below fails too.
            RegisterClassW(&class);
            let (width, height) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
            let handle = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                class.lpszClassName,
                w!("Extendisplay"),
                WS_POPUP | WS_VISIBLE,
                0,
                0,
                width,
                height,
                None,
                None,
                Some(instance),
                None,
            )?;
            let _ = SetForegroundWindow(handle);
            // The Mac shows its own answer to each touch. Nothing breaks if these stay.
            let off = BOOL(0);
            for feedback in [
                FEEDBACK_TOUCH_CONTACTVISUALIZATION,
                FEEDBACK_TOUCH_TAP,
                FEEDBACK_TOUCH_DOUBLETAP,
                FEEDBACK_TOUCH_PRESSANDHOLD,
                FEEDBACK_TOUCH_RIGHTTAP,
                FEEDBACK_PEN_BARRELVISUALIZATION,
                FEEDBACK_PEN_TAP,
                FEEDBACK_PEN_DOUBLETAP,
                FEEDBACK_PEN_PRESSANDHOLD,
                FEEDBACK_PEN_RIGHTTAP,
            ] {
                let _ = SetWindowFeedbackSetting(
                    handle,
                    feedback,
                    0,
                    size_of::<BOOL>() as u32,
                    Some((&raw const off).cast()),
                );
            }
            Ok(Self {
                handle,
                size: (width as u32, height as u32),
            })
        }
    }

    pub fn closer(&self) -> Closer {
        Closer(self.handle.0 as isize)
    }

    /// Returns when the window closes.
    pub fn run(&self, on_input: impl FnMut(Input) + 'static) {
        ON_INPUT.set(Some(Box::new(on_input)));
        NEAR_PEN.set(None);
        let mut message = MSG::default();
        unsafe {
            while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        ON_INPUT.set(None);
    }
}

impl Closer {
    pub fn handle(self) -> HWND {
        HWND(self.0 as *mut _)
    }

    pub fn close(self) {
        // Fails only if the window is already gone.
        let _ = unsafe { PostMessageW(Some(self.handle()), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    }
}

extern "system" fn on_message(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match message {
            WM_KEYDOWN if wparam.0 == usize::from(VK_ESCAPE.0) => {
                let _ = DestroyWindow(window);
                LRESULT(0)
            }
            WM_POINTERENTER | WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP
                if kind(pointer(wparam)) == Some(PT_PEN) =>
            {
                NEAR_PEN.set(Some(pointer(wparam)));
                for reading in readings(pointer(wparam)) {
                    notify(Input::Pen(reading));
                }
                LRESULT(0)
            }
            WM_POINTERLEAVE | WM_POINTERCAPTURECHANGED
                if NEAR_PEN.get() == Some(pointer(wparam)) =>
            {
                NEAR_PEN.set(None);
                notify(Input::PenAway);
                LRESULT(0)
            }
            WM_POINTERDOWN
            | WM_POINTERUPDATE
            | WM_POINTERUP
            | WM_POINTERLEAVE
            | WM_POINTERCAPTURECHANGED
                if kind(pointer(wparam)) == Some(PT_TOUCH) =>
            {
                let gone = matches!(message, WM_POINTERLEAVE | WM_POINTERCAPTURECHANGED);
                notify(finger(pointer(wparam), gone));
                LRESULT(0)
            }
            WM_SETCURSOR => {
                SetCursor(None);
                LRESULT(1)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(window, message, wparam, lparam),
        }
    }
}

fn notify(input: Input) {
    ON_INPUT.with_borrow_mut(|handler| {
        if let Some(handler) = handler {
            handler(input);
        }
    });
}

fn pointer(wparam: WPARAM) -> u32 {
    (wparam.0 & 0xffff) as u32
}

fn kind(pointer: u32) -> Option<POINTER_INPUT_TYPE> {
    let mut kind = POINTER_INPUT_TYPE::default();
    unsafe { GetPointerType(pointer, &mut kind) }.ok()?;
    Some(kind)
}

fn finger(id: u32, gone: bool) -> Input {
    let mut info = POINTER_INFO::default();
    let known = unsafe { GetPointerInfo(id, &mut info) }.is_ok();
    if gone || !known || info.pointerFlags.contains(POINTER_FLAG_CANCELED) {
        return Input::FingerCancelled(id);
    }
    Input::Finger {
        id,
        point: (info.ptPixelLocation.x, info.ptPixelLocation.y),
        touching: info.pointerFlags.contains(POINTER_FLAG_INCONTACT),
    }
}

/// Everything the pen did since the last message, oldest first.
fn readings(pointer: u32) -> Vec<Reading> {
    let mut history = [POINTER_PEN_INFO::default(); MAX_GROUPED];
    let mut count = MAX_GROUPED as u32;
    let result =
        unsafe { GetPointerPenInfoHistory(pointer, &mut count, Some(history.as_mut_ptr())) };
    if result.is_err() {
        return Vec::new();
    }
    let known = &history[..MAX_GROUPED.min(count as usize)];
    known.iter().rev().map(reading).collect()
}

fn reading(pen: &POINTER_PEN_INFO) -> Reading {
    let point = pen.pointerInfo.ptPixelLocation;
    Reading {
        point: (point.x, point.y),
        pressure: (pen.penMask & PEN_MASK_PRESSURE != 0).then_some(pen.pressure),
        // Windows leaves them at zero when the pen does not measure them.
        tilt: (pen.tiltX, pen.tiltY),
        touching: pen
            .pointerInfo
            .pointerFlags
            .contains(POINTER_FLAG_INCONTACT),
        button: pen.penFlags & PEN_FLAG_BARREL != 0,
    }
}

/// Without a console, this is the only way to learn why the program closed.
pub fn show_error(message: &str) {
    let message = windows::core::HSTRING::from(message);
    unsafe {
        MessageBoxW(
            None,
            &message,
            w!("Extendisplay could not continue"),
            MB_OK | MB_ICONERROR,
        );
    }
}
