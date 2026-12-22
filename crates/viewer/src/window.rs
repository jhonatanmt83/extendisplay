//! A borderless window over the main screen.

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{BLACK_BRUSH, GetStockObject, HBRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Result, w};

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
    pub fn run(&self) {
        let mut message = MSG::default();
        unsafe {
            while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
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
