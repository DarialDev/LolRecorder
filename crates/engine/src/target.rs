//! Finds the window to record.

use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClientRect, GetWindowThreadProcessId, IsWindow, IsWindowVisible,
};
use windows::core::{BOOL, PWSTR};

#[derive(Clone, Copy, Debug)]
pub struct Target {
    pub hwnd: HWND,
    pub pid: u32,
}

impl Target {
    /// Largest visible window owned by a process with this executable name.
    pub fn find(exe_name: &str) -> Option<Self> {
        let mut windows: Vec<HWND> = Vec::new();
        unsafe { _ = EnumWindows(Some(collect), LPARAM(&raw mut windows as isize)) };
        windows
            .into_iter()
            .filter_map(|hwnd| {
                let mut pid = 0;
                unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
                let area = client_area(hwnd);
                (area > 0 && process_name(pid)?.eq_ignore_ascii_case(exe_name))
                    .then_some((area, Self { hwnd, pid }))
            })
            .max_by_key(|(area, _)| *area)
            .map(|(_, target)| target)
    }

    pub fn is_alive(&self) -> bool {
        unsafe { IsWindow(Some(self.hwnd)).as_bool() }
    }

    /// The part of a captured frame that is game content, without the title
    /// bar and borders of a windowed game.
    pub(crate) fn content_rect(&self, frame: SizeInt32) -> RECT {
        let whole = RECT {
            left: 0,
            top: 0,
            right: frame.Width,
            bottom: frame.Height,
        };
        let (mut bounds, mut client, mut origin) =
            (RECT::default(), RECT::default(), POINT::default());
        let known = unsafe {
            // Ask for physical pixels, which is what the capture delivers.
            let previous = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let known = DwmGetWindowAttribute(
                self.hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                (&raw mut bounds).cast(),
                size_of::<RECT>() as u32,
            )
            .is_ok()
                && GetClientRect(self.hwnd, &mut client).is_ok()
                && ClientToScreen(self.hwnd, &mut origin).as_bool();
            SetThreadDpiAwarenessContext(previous);
            known
        };
        let left = (origin.x - bounds.left).max(0);
        let top = (origin.y - bounds.top).max(0);
        let rect = RECT {
            left,
            top,
            right: (left + client.right).min(frame.Width),
            bottom: (top + client.bottom).min(frame.Height),
        };
        if known && rect.right - rect.left >= 2 && rect.bottom - rect.top >= 2 {
            rect
        } else {
            whole
        }
    }
}

unsafe extern "system" fn collect(hwnd: HWND, param: LPARAM) -> BOOL {
    let windows = unsafe { &mut *(param.0 as *mut Vec<HWND>) };
    if unsafe { IsWindowVisible(hwnd).as_bool() } {
        windows.push(hwnd);
    }
    true.into()
}

fn client_area(hwnd: HWND) -> i64 {
    let mut r = RECT::default();
    match unsafe { GetClientRect(hwnd, &mut r) } {
        Ok(()) => r.right as i64 * r.bottom as i64,
        Err(_) => 0,
    }
}

fn process_name(pid: u32) -> Option<String> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let res = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        _ = CloseHandle(process);
        res.ok()?;
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        path.rsplit('\\').next().map(str::to_owned)
    }
}
