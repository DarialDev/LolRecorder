//! The icon next to the clock, which stays while the window is closed.

use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

use crate::WM_TRAY;

/// Like `NIN_SELECT`, from the keyboard.
const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;

#[derive(Clone, Copy, PartialEq)]
pub enum Choice {
    Open,
    Auto,
    Quit,
}

fn data(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        ..Default::default()
    }
}

/// Copies as much as fits, leaving the final zero.
fn put(field: &mut [u16], text: &str) {
    let room = field.len() - 1;
    for (to, from) in field[..room].iter_mut().zip(text.encode_utf16()) {
        *to = from;
    }
}

pub fn add(hwnd: HWND) {
    unsafe {
        let mut icon = data(hwnd);
        icon.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
        icon.uCallbackMessage = WM_TRAY;
        let size = GetSystemMetrics(SM_CXSMICON);
        icon.hIcon = GetModuleHandleW(None)
            .and_then(|m| {
                let name = PCWSTR(1 as _);
                LoadImageW(Some(m.into()), name, IMAGE_ICON, size, size, LR_SHARED)
            })
            .map(|h| HICON(h.0))
            .unwrap_or_default();
        put(&mut icon.szTip, "LolRecorder");
        _ = Shell_NotifyIconW(NIM_ADD, &icon);
        icon.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        _ = Shell_NotifyIconW(NIM_SETVERSION, &icon);
    }
}

pub fn remove(hwnd: HWND) {
    unsafe { _ = Shell_NotifyIconW(NIM_DELETE, &data(hwnd)) };
}

/// Explains, once, where the window went.
pub fn explain(hwnd: HWND) {
    let mut icon = data(hwnd);
    icon.uFlags = NIF_INFO;
    icon.dwInfoFlags = NIIF_NONE;
    put(&mut icon.szInfoTitle, "LolRecorder sigue abierto");
    put(
        &mut icon.szInfo,
        "Las partidas se siguen grabando. Para cerrarlo, clic derecho en su ícono.",
    );
    unsafe { _ = Shell_NotifyIconW(NIM_MODIFY, &icon) };
}

/// What a message from the icon asks for.
pub fn choice(hwnd: HWND, wparam: WPARAM, lparam: LPARAM, auto: bool) -> Option<Choice> {
    match lparam.0 as u32 & 0xffff {
        NIN_SELECT | NIN_KEYSELECT => Some(Choice::Open),
        WM_CONTEXTMENU => {
            let at = POINT {
                x: wparam.0 as i16 as i32,
                y: (wparam.0 >> 16) as i16 as i32,
            };
            menu(hwnd, at, auto)
        }
        _ => None,
    }
}

fn menu(hwnd: HWND, at: POINT, auto: bool) -> Option<Choice> {
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        let check = if auto { MF_CHECKED } else { MF_UNCHECKED };
        _ = AppendMenuW(menu, MF_STRING, 1, w!("Abrir"));
        let text = HSTRING::from("Grabación automática");
        _ = AppendMenuW(menu, MF_STRING | check, 2, &text);
        _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        _ = AppendMenuW(menu, MF_STRING, 3, w!("Salir"));
        _ = SetMenuDefaultItem(menu, 1, 0);
        // Without this the menu stays open when clicking elsewhere.
        _ = SetForegroundWindow(hwnd);
        let flags = TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY;
        let picked = TrackPopupMenu(menu, flags, at.x, at.y, None, hwnd, None);
        _ = DestroyMenu(menu);
        match picked.0 {
            1 => Some(Choice::Open),
            2 => Some(Choice::Auto),
            3 => Some(Choice::Quit),
            _ => None,
        }
    }
}
