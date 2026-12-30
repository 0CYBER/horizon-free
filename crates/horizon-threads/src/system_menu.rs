//! GLFW (`win32_window.c`, `WM_SYSCOMMAND`) drops `SC_KEYMENU` unless its `keymenu` hint is set, so
//! Alt+Space and a bare Alt never open the system menu in vanilla. Winit forwards the message to
//! `DefWindowProc`, which opens the menu and steals the keyboard (sprint on Left Alt + jump).
//! The same subclass gives a pending menu redraw a turn during sustained mouse input.

use std::cell::Cell;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Gdi::{RDW_NOCHILDREN, RDW_UPDATENOW, RedrawWindow};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    SC_KEYMENU, WM_MOUSEMOVE, WM_NCDESTROY, WM_PAINT, WM_SYSCOMMAND,
};

const SUBCLASS_ID: usize = 0x485a_4b4d;

/// Swallows `SC_KEYMENU` on the window at `hwnd`; call it on the thread that owns the window.
pub fn suppress(hwnd: isize) {
    // SAFETY: `hwnd` is a live window of the calling thread; `procedure` is a plain function
    // that lives as long as the process, and the id and data are unused.
    unsafe {
        SetWindowSubclass(hwnd as HWND, Some(procedure), SUBCLASS_ID, 0);
    }
}

thread_local! {
    static MENU_PAINT: Cell<Option<(isize, Instant)>> = const { Cell::new(None) };
}

/// Arm the fallback for the game window's next requested menu paint.
pub fn menu_redraw(hwnd: isize, requested: Instant) {
    MENU_PAINT.set(Some((hwnd, requested)));
}

unsafe extern "system" fn procedure(
    hwnd: HWND,
    message: u32,
    wparam: usize,
    lparam: isize,
    _id: usize,
    _data: usize,
) -> isize {
    if is_key_menu(message, wparam) {
        return 0;
    }
    if matches!(message, WM_PAINT | WM_NCDESTROY)
        && MENU_PAINT
            .get()
            .is_some_and(|(window, _)| window == hwnd as isize)
    {
        MENU_PAINT.set(None);
    }
    // SAFETY: the arguments are the ones this procedure was called with.
    let result = unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
    // winit 0.30 drains messages before returning to about_to_wait. Its internal
    // WM_PAINT comes behind input, so it may never get there. Give the queue
    // one 1 kHz report interval to drain normally, then service that paint
    // after the move. winit ends the dispatch batch when it delivers a redraw.
    if message == WM_MOUSEMOVE
        && let Some((window, requested)) = MENU_PAINT.get()
        && window == hwnd as isize
        && requested.elapsed() >= Duration::from_millis(1)
    {
        MENU_PAINT.set(None);
        // SAFETY: This thread owns hwnd. No region pointers or child windows.
        // UPDATENOW without INVALIDATE services only an outstanding request.
        unsafe {
            RedrawWindow(
                hwnd,
                std::ptr::null(),
                std::ptr::null_mut(),
                RDW_UPDATENOW | RDW_NOCHILDREN,
            )
        };
    }
    result
}

/// The low four bits of `wparam` are used by the system, so they are masked off.
fn is_key_menu(message: u32, wparam: usize) -> bool {
    message == WM_SYSCOMMAND && (wparam & 0xfff0) == SC_KEYMENU as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::{SC_CLOSE, WM_KEYDOWN};

    #[test]
    fn only_the_key_menu_command_is_swallowed() {
        assert!(is_key_menu(WM_SYSCOMMAND, SC_KEYMENU as usize));
        assert!(is_key_menu(WM_SYSCOMMAND, SC_KEYMENU as usize | 0x2));
        assert!(!is_key_menu(WM_SYSCOMMAND, SC_CLOSE as usize));
        assert!(!is_key_menu(WM_KEYDOWN, SC_KEYMENU as usize));
    }

    #[test]
    fn one_pending_paint_runs_between_moves_without_reordering_a_drag() {
        use std::cell::RefCell;
        use std::ptr::{null, null_mut};
        use windows_sys::Win32::Graphics::Gdi::RDW_INTERNALPAINT;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, SendMessageW, WM_LBUTTONDOWN, WM_LBUTTONUP,
            WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE,
        };
        thread_local! {
            static EVENTS: RefCell<Vec<(u32, isize)>> = const { RefCell::new(Vec::new()) };
        }
        unsafe extern "system" fn observe(
            hwnd: HWND,
            msg: u32,
            wp: usize,
            lp: isize,
            _: usize,
            _: usize,
        ) -> isize {
            if matches!(msg, WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_PAINT) {
                EVENTS.with_borrow_mut(|events| events.push((msg, lp)));
            }
            // SAFETY: Forward the original subclass arguments.
            unsafe { DefSubclassProc(hwnd, msg, wp, lp) }
        }

        // SAFETY: A non-activating offscreen control owned by this thread.
        // The observer and class name are static. All messages carry integers.
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                windows_sys::core::w!("STATIC"),
                null(),
                WS_POPUP | WS_VISIBLE,
                -32000,
                -32000,
                1,
                1,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            );
            assert!(!hwnd.is_null());
            assert_ne!(SetWindowSubclass(hwnd, Some(observe), 1, 0), 0);
            suppress(hwnd as isize);
            SendMessageW(hwnd, WM_MOUSEMOVE, 0, 1);
            SendMessageW(hwnd, WM_LBUTTONDOWN, 1, 1);
            RedrawWindow(hwnd, null(), null_mut(), RDW_INTERNALPAINT);
            menu_redraw(hwnd as isize, Instant::now() - Duration::from_millis(2));
            for x in 2..100 {
                SendMessageW(hwnd, WM_MOUSEMOVE, 1, x);
            }
            SendMessageW(hwnd, WM_LBUTTONUP, 0, 99);
            DestroyWindow(hwnd);
        }
        let mut expected = vec![
            (WM_MOUSEMOVE, 1),
            (WM_LBUTTONDOWN, 1),
            (WM_MOUSEMOVE, 2),
            (WM_PAINT, 0),
        ];
        expected.extend((3..100).map(|x| (WM_MOUSEMOVE, x)));
        expected.push((WM_LBUTTONUP, 99));
        assert_eq!(EVENTS.take(), expected);
    }
}
