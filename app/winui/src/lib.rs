//! Windows-only native UI calls that need raw FFI (`DwmSetWindowAttribute`, and the user32 calls that point a second start at
//! the running instance). Isolated in
//! its own crate, per `coding_guideline.md` section 6, as the one deliberate, documented exception
//! to the workspace's `#![forbid(unsafe_code)]` default - every other crate forbids `unsafe`
//! entirely; this one exists so that exception has a single, auditable home instead of leaking
//! into the main application crate. On other systems the crate has nothing to do and `set_colors` does nothing.
#![allow(unsafe_code)]

#[cfg(windows)]
mod native {
    use std::ffi::c_void;

    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(hwnd: isize, dw_attribute: u32, pv_attribute: *const c_void, cb_attribute: u32) -> i32;
    }

    const DWMWA_CAPTION_COLOR: u32 = 35;
    const DWMWA_TEXT_COLOR: u32 = 36;

    /// `rgb` is a normal 0xRRGGBB value; DWM wants it byte-reversed (0x00BBGGRR) as a `COLORREF`.
    fn to_colorref(rgb: u32) -> u32 {
        let [r, g, b] = [(rgb >> 16) & 0xff, (rgb >> 8) & 0xff, rgb & 0xff];
        r | (g << 8) | (b << 16)
    }

    #[link(name = "user32")]
    extern "system" {
        fn FindWindowW(class_name: *const u16, window_name: *const u16) -> isize;
        fn IsIconic(hwnd: isize) -> i32;
        fn ShowWindow(hwnd: isize, cmd_show: i32) -> i32;
        fn SetForegroundWindow(hwnd: isize) -> i32;
        fn MessageBoxW(hwnd: isize, text: *const u16, caption: *const u16, kind: u32) -> i32;
    }

    // Values from the Microsoft documentation of `ShowWindow` and `MessageBoxW`.
    const SW_RESTORE: i32 = 9;
    const MB_ICONINFORMATION: u32 = 0x40;
    const MB_SETFOREGROUND: u32 = 0x0001_0000;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// The message box comes first: per Microsoft's `SetForegroundWindow` documentation a process may bring a window to the front
    /// only under conditions such as having received the last input event, which the click on OK gives it.
    pub fn show_running_instance(window_title: &str, caption: &str, text: &str) {
        let (title, caption, text) = (wide(window_title), wide(caption), wide(text));
        // SAFETY: every pointer is to a local, NUL-terminated UTF-16 buffer that outlives the call; a null class name is allowed by
        // `FindWindowW`, and the window handle it returns (0 when there is none) is only passed back to user32, which checks it.
        unsafe {
            MessageBoxW(0, text.as_ptr(), caption.as_ptr(), MB_ICONINFORMATION | MB_SETFOREGROUND);
            let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
            if hwnd != 0 {
                if IsIconic(hwnd) != 0 {
                    ShowWindow(hwnd, SW_RESTORE);
                }
                SetForegroundWindow(hwnd);
            }
        }
    }

    pub fn set_colors(hwnd: isize, caption_rgb: u32, text_rgb: u32) {
        let caption = to_colorref(caption_rgb);
        let text = to_colorref(text_rgb);
        // SAFETY: `hwnd` is a live HWND from `raw-window-handle` for this process's own main window
        // (the caller obtains it via `eframe::Frame::window_handle()`), and the two pointers passed as
        // `pv_attribute` each point at a local `u32` that outlives the call and matches the `cb_attribute`
        // size (4 bytes) exactly, per `DwmSetWindowAttribute`'s documented contract.
        unsafe {
            DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, (&raw const caption).cast(), 4);
            DwmSetWindowAttribute(hwnd, DWMWA_TEXT_COLOR, (&raw const text).cast(), 4);
        }
    }
}

/// Tints the native window title bar via the real Windows 11 (build 22000+) DWM API instead of
/// drawing a custom chrome, so the OS still owns dragging, snap layouts, double-click-to-maximize
/// and accessibility - just with our own navy color instead of the default OS gray. Windows 10 and
/// earlier silently ignore the unknown attribute (`DwmSetWindowAttribute` returns an error this
/// app just discards) - not spoofed, this app only gets the tint where it's real.
#[cfg(windows)]
pub fn set_colors(hwnd: isize, caption_rgb: u32, text_rgb: u32) {
    native::set_colors(hwnd, caption_rgb, text_rgb);
}

/// Tells that TradePilot is already running (a message box with `text`) and then brings the window of the running instance, found by
/// its title `window_title`, to the front - restored if it was minimized. A running instance of another version has another title and
/// stays where it is.
#[cfg(windows)]
pub fn show_running_instance(window_title: &str, caption: &str, text: &str) {
    native::show_running_instance(window_title, caption, text);
}

/// Not Windows: there is no message box; the text goes to the standard error output.
#[cfg(not(windows))]
pub fn show_running_instance(_window_title: &str, _caption: &str, text: &str) {
    eprintln!("{text}");
}

/// Not Windows: there is no title bar tint to set.
#[cfg(not(windows))]
pub fn set_colors(_hwnd: isize, _caption_rgb: u32, _text_rgb: u32) {}
