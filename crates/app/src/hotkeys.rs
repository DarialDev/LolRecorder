//! Keys that work while playing. They are only taken during a recording.

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey, VK_F1,
};

use crate::config::Config;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hotkey {
    Mark,
    Clip,
}

const ALL: [Hotkey; 2] = [Hotkey::Mark, Hotkey::Clip];

/// The one a `WM_HOTKEY` is about.
pub fn from_id(id: usize) -> Option<Hotkey> {
    ALL.get(id.wrapping_sub(1)).copied()
}

/// Takes the keys the user chose, or with `keep` off only finds out whether
/// they are free. Returns which ones another program has, in the order of
/// `ALL`.
pub fn take(hwnd: HWND, config: &Config, keep: bool) -> [bool; 2] {
    let mut busy = [false; 2];
    let keys = [config.mark_key, config.clip_key];
    unsafe {
        for id in 1..=ALL.len() as i32 {
            _ = UnregisterHotKey(Some(hwnd), id);
        }
        for (i, key) in keys.into_iter().enumerate() {
            if let Some(key) = key {
                let code = VK_F1.0 as u32 + key - 1;
                busy[i] = RegisterHotKey(Some(hwnd), i as i32 + 1, MOD_NOREPEAT, code).is_err();
            }
        }
        if !keep {
            for id in 1..=ALL.len() as i32 {
                _ = UnregisterHotKey(Some(hwnd), id);
            }
        }
    }
    busy
}
