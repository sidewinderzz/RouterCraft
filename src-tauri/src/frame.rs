//! The window without Windows' own title bar. The bar at the top of the screen takes its place
//! (ui/src/components/WindowFrame.tsx).
//!
//! For Tauri this stays a window with a title bar. Its own way of leaving it out ("decorations": false) lays a
//! helper window over the page, and on a touch screen no tap reached the page then. Here Windows asks how much of
//! the window is frame, and gets "nothing at the top" for an answer. The rest is as in every other window: the
//! shadow, the round corners, the edges to pull at, and how it snaps to a side of the screen.

use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND};
use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, SHAppBarMessage, SetWindowSubclass, ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_GETAUTOHIDEBAREX, APPBARDATA};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetWindowRect, IsIconic, IsZoomed, SetWindowPos, SM_CXPADDEDBORDER, SM_CYSIZEFRAME, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WM_DPICHANGED,
    WM_NCCALCSIZE,
};

/// Gives the strip with the title bar to the page. To be called by the thread the window belongs to.
pub fn take_title_bar(window: HWND) {
    unsafe {
        SetWindowSubclass(window, Some(answer), 1, 0);
        // Windows 11 has round corners, unless the window fills the screen or a side of it. 10 has none, and
        // doesn't know what is asked here.
        let corners = DWMWCP_ROUND;
        DwmSetWindowAttribute(window, DWMWA_WINDOW_CORNER_PREFERENCE as u32, &raw const corners as _, size_of_val(&corners) as u32);
        SetWindowPos(window, null_mut(), 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

unsafe extern "system" fn answer(window: HWND, message: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    match message {
        // How much of this window is for the page?
        WM_NCCALCSIZE if IsIconic(window) == 0 => {
            // There are two forms of this question. Both start with the place of the window.
            let page = l as *mut RECT;
            let whole = *page;
            let result = DefSubclassProc(window, message, w, l);
            (*page).top = whole.top;
            if IsZoomed(window) != 0 {
                full_screen(window, &mut *page);
            }
            result
        }
        // The window came to a screen with another scale. Tauri works out the new size with a title bar on top, so
        // on Windows 10 it would get taller each time. The size that Windows suggests is right.
        WM_DPICHANGED => {
            let to = *(l as *const RECT);
            let result = DefSubclassProc(window, message, w, l);
            let mut now = to;
            GetWindowRect(window, &mut now);
            let (width, height) = (to.right - to.left, to.bottom - to.top);
            if (now.right - now.left, now.bottom - now.top) != (width, height) {
                SetWindowPos(window, null_mut(), 0, 0, width, height, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
            result
        }
        _ => DefSubclassProc(window, message, w, l),
    }
}

/// A maximized window is bigger than the screen: the edges to pull at lie outside. `page` must not.
unsafe fn full_screen(window: HWND, page: &mut RECT) {
    let dpi = GetDpiForWindow(window);
    page.top += GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
    // A taskbar that hides itself only comes back where the window leaves it a little of the edge.
    let mut screen: MONITORINFO = std::mem::zeroed();
    screen.cbSize = size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &mut screen) == 0 {
        return;
    }
    let screen = screen.rcMonitor;
    let hides_at = |edge: u32| {
        let mut ask = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, hWnd: null_mut(), uCallbackMessage: 0, uEdge: edge, rc: screen, lParam: 0 };
        SHAppBarMessage(ABM_GETAUTOHIDEBAREX, &mut ask) != 0
    };
    const LITTLE: i32 = 2;
    if hides_at(ABE_LEFT) {
        page.left = page.left.max(screen.left + LITTLE);
    }
    if hides_at(ABE_TOP) {
        page.top = page.top.max(screen.top + LITTLE);
    }
    if hides_at(ABE_RIGHT) {
        page.right = page.right.min(screen.right - LITTLE);
    }
    if hides_at(ABE_BOTTOM) {
        page.bottom = page.bottom.min(screen.bottom - LITTLE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, GetClientRect, ShowWindow, SystemParametersInfoW, SPI_GETWORKAREA, SW_MAXIMIZE, SW_RESTORE, SW_SHOWNORMAL, WS_OVERLAPPEDWINDOW,
    };

    type Box = (i32, i32, i32, i32);
    fn sides(r: RECT) -> Box {
        (r.left, r.top, r.right, r.bottom)
    }
    /// The window on the screen, and the part of it that is the page.
    fn places(window: HWND) -> (Box, Box) {
        unsafe {
            let (mut whole, mut page, mut at): (RECT, RECT, POINT) = std::mem::zeroed();
            GetWindowRect(window, &mut whole);
            GetClientRect(window, &mut page);
            ClientToScreen(window, &mut at);
            (sides(whole), (at.x, at.y, at.x + page.right, at.y + page.bottom))
        }
    }

    #[test]
    fn the_page_reaches_the_top_and_the_other_edges_stay() {
        unsafe {
            let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
            let window = CreateWindowExW(0, class.as_ptr(), class.as_ptr(), WS_OVERLAPPEDWINDOW, 60, 50, 640, 480, null_mut(), null_mut(), null_mut(), null());
            assert!(!window.is_null());
            ShowWindow(window, SW_SHOWNORMAL);
            let (whole, stock) = places(window);
            assert!(stock.1 > whole.1 + 20, "a stock window has a title bar: {whole:?} {stock:?}");

            take_title_bar(window);
            let ours = (stock.0, whole.1, stock.2, stock.3);
            assert_eq!(places(window), (whole, ours), "only the top of the page moves");

            let mut free: RECT = std::mem::zeroed();
            SystemParametersInfoW(SPI_GETWORKAREA, 0, &raw mut free as _, 0);
            ShowWindow(window, SW_MAXIMIZE);
            let (_, page) = places(window);
            assert_eq!(page, sides(free), "maximized, the page is all that the taskbar leaves");

            ShowWindow(window, SW_RESTORE);
            assert_eq!(places(window), (whole, ours), "and it is as before afterwards");
            DestroyWindow(window);
        }
    }
}
