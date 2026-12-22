//! The game window's boot screen before wgpu's first frame: the renderer's
//! device and pipelines take seconds to build, and winit's window sits white
//! until a frame is presented. It stays pure black here, so the game's boot
//! animation (`ui_theme::draw_boot`) starts from black when the renderer
//! draws its first frame.

use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, FillRect, GetDC, ReleaseDC,
};
use windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect;

/// Paints the client area of the window at `hwnd` pure black. Repainting is
/// safe and cheap (a background thread repeats it until the renderer starts).
pub fn paint(hwnd: isize) {
    let hwnd = hwnd as HWND;
    // SAFETY: `hwnd` is a valid window handle owned by the caller on Windows; the
    // brush is deleted and the DC released before returning.
    unsafe {
        let dc = GetDC(hwnd);
        if dc.is_null() {
            return;
        }
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        GetClientRect(hwnd, &mut rect);
        let brush = CreateSolidBrush(0);
        FillRect(dc, &rect, brush);
        let _ = DeleteObject(brush);
        let _ = ReleaseDC(hwnd, dc);
    }
}
