//! Opening along with League of Legends: the program starts with Windows, out
//! of sight, and waits for the game's client.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW,
};
use windows::core::{HSTRING, w};

use crate::{Hwnd, WM_CLIENT, recorder::testing};

/// Starts without showing the window.
pub const BACKGROUND: &str = "--background";

/// Adds or removes the program from what Windows opens at sign-in. The
/// uninstaller removes it too.
pub fn set(enabled: bool) {
    let key = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
    let name = match testing() {
        true => w!("LolRecorder (prueba)"),
        false => w!("LolRecorder"),
    };
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    unsafe {
        if enabled {
            let command = HSTRING::from(format!("\"{}\" {BACKGROUND}", exe.display()));
            let bytes = (command.len() + 1) * 2;
            let data = command.as_ptr().cast();
            _ = RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key,
                name,
                REG_SZ.0,
                Some(data),
                bytes as u32,
            );
        } else {
            _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, key, name);
        }
    }
}

fn is_running(name: &str) -> bool {
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return false;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut found = false;
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more && !found {
            let end = entry.szExeFile.iter().position(|c| *c == 0);
            let exe = &entry.szExeFile[..end.unwrap_or(entry.szExeFile.len())];
            found = String::from_utf16_lossy(exe).eq_ignore_ascii_case(name);
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        _ = CloseHandle(snapshot);
        found
    }
}

/// Tells the window each time the client opens, while `enabled`.
pub fn watch(hwnd: Hwnd, enabled: Arc<AtomicBool>) {
    // `LOLREC_CLIENT` watches another program instead, to try things out.
    let client = std::env::var("LOLREC_CLIENT").unwrap_or_else(|_| "LeagueClient.exe".into());
    thread::spawn(move || {
        // Checks since it was last there. The client may restart itself, which
        // is not opening it again.
        let mut away = u32::MAX;
        loop {
            if !enabled.load(Relaxed) {
                away = 0;
            } else if is_running(&client) {
                if away > 4 {
                    hwnd.post(WM_CLIENT);
                }
                away = 0;
            } else {
                away = away.saturating_add(1);
            }
            thread::sleep(Duration::from_secs(3));
        }
    });
}
