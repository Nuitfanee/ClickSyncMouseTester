//! Keep caption click detection outside Windows' blocking pre-drag tracking loop.
use super::*;
use std::cell::Cell;
use windows::Win32::UI::HiDpi::GetSystemMetricsForDpi;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, ReleaseCapture, SetCapture, VK_ESCAPE,
};

const ID: usize = 0x43534341;

pub(super) fn install(handle: HWND) -> gpui::Result<()> {
    if unsafe { windows::Win32::UI::Shell::GetWindowSubclass(handle, Some(proc), ID, None) }
        .as_bool()
    {
        return Ok(());
    }
    let state = Box::into_raw(Box::new(Cell::<Option<POINT>>::new(None)));
    if !unsafe { SetWindowSubclass(handle, Some(proc), ID, state as usize) }.as_bool() {
        drop(unsafe { Box::from_raw(state) });
        bail!("could not install caption input tracking");
    }
    Ok(())
}

fn screen_point(position: LPARAM) -> POINT {
    POINT {
        x: position.0 as i16 as i32,
        y: (position.0 >> 16) as i16 as i32,
    }
}

fn packed(point: POINT) -> LPARAM {
    LPARAM((((point.y as u16 as u32) << 16) | point.x as u16 as u32) as isize)
}

fn release(handle: HWND) {
    if unsafe { GetCapture() } == handle {
        let _ = unsafe { ReleaseCapture() };
    }
}

unsafe extern "system" fn proc(
    handle: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    reference: usize,
) -> LRESULT {
    let pending = unsafe { &*(reference as *const Cell<Option<POINT>>) };
    match message {
        WM_NCLBUTTONDOWN if wparam.0 as u32 == HTCAPTION => {
            // DefWindowProc waits synchronously here until release or a drag.
            // WM_ENTERSIZEMOVE (and GPUI's modal-loop timer) has not started yet,
            // so even an ordinary click used to freeze the curtain while held.
            pending.set(Some(screen_point(lparam)));
            unsafe { SetCapture(handle) };
            return LRESULT(0);
        }
        WM_MOUSEMOVE if pending.get().is_some() => {
            let origin = pending.get().unwrap();
            let mut position = screen_point(lparam);
            if unsafe { ClientToScreen(handle, &mut position) }.as_bool() {
                let dpi = unsafe { GetDpiForWindow(handle) };
                // SM_C[XY]DRAG is the allowed distance on each side of the
                // down point, not the full width/height of the rectangle.
                let dx = unsafe { GetSystemMetricsForDpi(SM_CXDRAG, dpi) }.abs();
                let dy = unsafe { GetSystemMetricsForDpi(SM_CYDRAG, dpi) }.abs();
                if (position.x - origin.x).abs() > dx || (position.y - origin.y).abs() > dy {
                    // Clear before ReleaseCapture: it synchronously re-enters
                    // this subclass with WM_CAPTURECHANGED. No borrow survives
                    // the native move loop, which can also destroy the window.
                    pending.set(None);
                    release(handle);
                    // Use the original screen point so native drag detection is
                    // already satisfied. Windows still owns move/snap/restore.
                    return unsafe {
                        DefWindowProcW(
                            handle,
                            WM_NCLBUTTONDOWN,
                            WPARAM(HTCAPTION as usize),
                            packed(origin),
                        )
                    };
                }
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP | WM_NCLBUTTONUP if pending.take().is_some() => {
            release(handle);
            return LRESULT(0);
        }
        WM_KEYDOWN if wparam.0 == VK_ESCAPE.0 as usize && pending.take().is_some() => {
            release(handle);
            return LRESULT(0);
        }
        WM_CANCELMODE => {
            if pending.take().is_some() {
                release(handle);
            }
        }
        WM_CAPTURECHANGED => pending.set(None),
        WM_ACTIVATE if wparam.0 & 0xffff == WA_INACTIVE as usize => {
            if pending.take().is_some() {
                release(handle);
            }
        }
        WM_NCLBUTTONDBLCLK if wparam.0 as u32 == HTCAPTION => {
            pending.set(None);
            release(handle);
            return unsafe { DefWindowProcW(handle, message, wparam, lparam) };
        }
        WM_NCDESTROY => {
            let _ = unsafe { RemoveWindowSubclass(handle, Some(proc), id) };
            drop(unsafe { Box::from_raw(reference as *mut Cell<Option<POINT>>) });
        }
        _ => {}
    }
    unsafe { DefSubclassProc(handle, message, wparam, lparam) }
}
