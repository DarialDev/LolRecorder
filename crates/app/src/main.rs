#![windows_subsystem = "windows"]
//! LolRecorder: records League of Legends games and plays them back.

mod changelog;
mod client;
mod clips;
mod config;
mod events;
mod files;
mod game;
mod gfx;
mod hotkeys;
mod http;
mod icons;
mod library;
mod player;
mod recorder;
mod startup;
mod storage;
mod tray;
mod ui;
mod update;

use std::cell::RefCell;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

use anyhow::{Context, Result};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{
    DWMWA_USE_IMMERSIVE_DARK_MODE, DwmExtendFrameIntoClientArea, DwmFlush, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, ScreenToClient,
    ValidateRect,
};
use windows::Win32::Media::MediaFoundation::{MF_VERSION, MFSTARTUP_FULL, MFShutdown, MFStartup};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Controls::{MARGINS, WM_MOUSELEAVE};
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{FOLDERID_Videos, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, PCWSTR, w};

use ui::{App, CAPTION, Command, Key, TITLE_BAR};

pub const WM_PLAYER: u32 = WM_APP;
pub const WM_WAKE: u32 = WM_APP + 1;
pub const WM_RECORDER: u32 = WM_APP + 2;
pub const WM_UPDATE: u32 = WM_APP + 3;
/// Really quit. The installer posts it too, by number: do not change it.
pub const WM_LEAVE: u32 = WM_APP + 4;
/// Another copy was opened.
pub const WM_SHOW: u32 = WM_APP + 5;
/// League of Legends was opened.
pub const WM_CLIENT: u32 = WM_APP + 6;
pub const WM_TRAY: u32 = WM_APP + 7;
const CLOCK_TIMER: usize = 1;
const MOVE_TIMER: usize = 2;

/// Window handle that worker threads may post messages to.
#[derive(Clone, Copy)]
pub struct Hwnd(pub HWND);

impl Hwnd {
    /// Posts a parameterless message. A method, so closures capture the whole
    /// (sendable) wrapper instead of the raw handle inside.
    pub fn post(self, msg: u32) {
        unsafe { _ = PostMessageW(Some(self.0), msg, WPARAM(0), LPARAM(0)) };
    }
}
// SAFETY: posting messages to a window is allowed from any thread.
unsafe impl Send for Hwnd {}
unsafe impl Sync for Hwnd {}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static RESTORE: RefCell<WINDOWPLACEMENT> = RefCell::new(WINDOWPLACEMENT::default());
}
static FULLSCREEN: AtomicBool = AtomicBool::new(false);
/// Sent by the taskbar when it starts again and has lost our icon.
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

fn main() {
    if let Err(e) = run() {
        let text = HSTRING::from(format!("LolRecorder se cerró por un error.\n\n{e:#}"));
        unsafe { MessageBoxW(None, &text, w!("LolRecorder"), MB_ICONERROR) };
    }
}

fn run() -> Result<()> {
    unsafe {
        // A second copy would record every game twice. One that watches
        // another program (see `recorder::game`) can run alongside.
        let title = match recorder::testing() {
            true => "LolRecorder (prueba)",
            false => "LolRecorder",
        };
        let background = std::env::args().any(|a| a == startup::BACKGROUND);
        let _mutex = CreateMutexW(
            None,
            false,
            &HSTRING::from(format!("{title}.SingleInstance")),
        )?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if !background && let Ok(other) = FindWindowW(w!("LolRecorder"), &HSTRING::from(title))
            {
                _ = AllowSetForegroundWindow(ASFW_ANY);
                Hwnd(other).post(WM_SHOW);
            }
            return Ok(());
        }
        _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;

        // `LOLREC_VIDEOS` keeps tests away from the user's recordings.
        let videos = match std::env::var_os("LOLREC_VIDEOS") {
            Some(folder) => folder.into(),
            None => videos_folder()?,
        };
        // Our own recordings always come first in `folders`; games recorded
        // earlier with Ascent and any folder given as argument join the list.
        let mut folders = vec![videos.join("LolRecorder"), videos.join("Ascent")];
        for extra in std::env::args_os().skip(1).map(PathBuf::from) {
            if extra.as_os_str() != startup::BACKGROUND && !folders.contains(&extra) {
                folders.push(extra);
            }
        }
        let hwnd = create_window(title)?;
        let scale = GetDpiForWindow(hwnd) as f32 / 96.0;
        let app = App::new(hwnd, scale, folders, background)?;
        APP.set(Some(app));
        SetTimer(Some(hwnd), CLOCK_TIMER, 1000, None);
        TASKBAR_CREATED.store(RegisterWindowMessageW(w!("TaskbarCreated")), Relaxed);
        tray::add(hwnd);
        if !background {
            _ = ShowWindow(hwnd, SW_SHOW);
        }

        let result = message_loop(hwnd);
        // Finishes a recording in progress before exiting.
        drop(APP.take());
        _ = MFShutdown();
        result
    }
}

unsafe fn message_loop(hwnd: HWND) -> Result<()> {
    unsafe {
        let mut msg = MSG::default();
        loop {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return Ok(());
                }
                _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let (drawn, polling) = with_app(step).transpose()?.unwrap_or((false, false));
            if !drawn {
                // Short waits last up to 16 ms with Windows' default timer, enough
                // to show video frames late, so follow the display instead.
                let visible = polling && on_screen(hwnd);
                if visible && DwmFlush().is_ok() {
                    continue;
                }
                let wait = if polling { 15 } else { u32::MAX };
                MsgWaitForMultipleObjectsEx(None, wait, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            }
        }
    }
}

fn on_screen(hwnd: HWND) -> bool {
    unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() }
}

/// Advances playback and redraws if needed: (drew something, wants polling).
fn step(app: &mut App) -> Result<(bool, bool)> {
    let polling = app.tick()?;
    // Nothing paces drawing while minimised; restoring repaints.
    let draw = app.dirty && on_screen(app.gfx.hwnd);
    if draw {
        app.draw()?;
    }
    Ok((draw, polling))
}

/// `None` while the app is being created, destroyed or already in use further
/// up the stack (window calls can re-enter the window procedure).
fn with_app<T>(f: impl FnOnce(&mut App) -> T) -> Option<T> {
    APP.with(|cell| cell.try_borrow_mut().ok()?.as_mut().map(f))
}

unsafe fn videos_folder() -> Result<PathBuf> {
    unsafe {
        let path = SHGetKnownFolderPath(&FOLDERID_Videos, KF_FLAG_DEFAULT, None)?;
        let folder = path.to_string().context("invalid Videos folder")?;
        windows::Win32::System::Com::CoTaskMemFree(Some(path.0.cast()));
        Ok(folder.into())
    }
}

unsafe fn create_window(title: &str) -> Result<HWND> {
    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            // The number that `build.rs` gives the icon.
            hIcon: LoadIconW(Some(instance), PCWSTR(1 as _)).unwrap_or_default(),
            lpszClassName: w!("LolRecorder"),
            ..Default::default()
        };
        RegisterClassExW(&class);
        let scale = GetDpiForSystem() as f32 / 96.0;
        let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let width = ((1320.0 * scale) as i32).min(sw * 9 / 10);
        let height = ((860.0 * scale) as i32).min(sh * 9 / 10);
        let hwnd = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            w!("LolRecorder"),
            &HSTRING::from(title),
            WS_OVERLAPPEDWINDOW,
            (sw - width) / 2,
            (sh - height) / 2,
            width,
            height,
            None,
            None,
            Some(instance),
            None,
        )?;
        let dark = BOOL(1);
        _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark).cast(),
            size_of::<BOOL>() as u32,
        );
        // Keeps the system shadow and rounded corners without a title bar.
        let margins = MARGINS {
            cyTopHeight: 1,
            ..Default::default()
        };
        _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
        let flags = SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER;
        SetWindowPos(hwnd, None, 0, 0, 0, 0, flags)?;
        Ok(hwnd)
    }
}

fn frame_thickness(hwnd: HWND) -> i32 {
    unsafe {
        let dpi = GetDpiForWindow(hwnd);
        GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
    }
}

fn point(lparam: LPARAM) -> POINT {
    POINT {
        x: lparam.0 as i16 as i32,
        y: (lparam.0 >> 16) as i16 as i32,
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match msg {
            WM_NCCALCSIZE if wparam.0 != 0 => {
                if FULLSCREEN.load(Relaxed) {
                    return LRESULT(0);
                }
                // Keep the invisible resize borders but take over the title bar.
                let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
                let top = params.rgrc[0].top;
                DefWindowProcW(hwnd, msg, wparam, lparam);
                params.rgrc[0].top = top
                    + if IsZoomed(hwnd).as_bool() {
                        frame_thickness(hwnd)
                    } else {
                        0
                    };
                return LRESULT(0);
            }
            WM_NCHITTEST => {
                let hit = DefWindowProcW(hwnd, msg, wparam, lparam);
                if hit.0 != HTCLIENT as isize || FULLSCREEN.load(Relaxed) {
                    return hit;
                }
                let mut at = point(lparam);
                _ = ScreenToClient(hwnd, &mut at);
                let mut client = RECT::default();
                _ = GetClientRect(hwnd, &mut client);
                let scale = GetDpiForWindow(hwnd) as f32 / 96.0;
                let on_buttons = at.x as f32 >= client.right as f32 - CAPTION * scale;
                let place = (at.x as f32 / scale, at.y as f32 / scale);
                let on_widget = with_app(|app| app.widget_at(place)).unwrap_or(false);
                let hit = if on_widget || on_buttons && (at.y as f32) < 34.0 * scale {
                    HTCLIENT
                } else if at.y < frame_thickness(hwnd) && !IsZoomed(hwnd).as_bool() {
                    HTTOP
                } else if (at.y as f32) < TITLE_BAR * scale {
                    HTCAPTION
                } else {
                    HTCLIENT
                };
                return LRESULT(hit as isize);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT | WM_SIZE => {
                _ = ValidateRect(Some(hwnd), None);
                if wparam.0 != SIZE_MINIMIZED as usize || msg == WM_PAINT {
                    with_app(|app| {
                        app.maximized = IsZoomed(hwnd).as_bool();
                        app.dirty = true;
                        // Also reached while Windows runs its own resize loop.
                        _ = app.draw();
                    });
                }
                return LRESULT(0);
            }
            WM_GETMINMAXINFO => {
                let scale = GetDpiForWindow(hwnd) as f32 / 96.0;
                let info = &mut *(lparam.0 as *mut MINMAXINFO);
                info.ptMinTrackSize = POINT {
                    x: (880.0 * scale) as i32,
                    y: (600.0 * scale) as i32,
                };
                return LRESULT(0);
            }
            WM_DPICHANGED => {
                let r = &*(lparam.0 as *const RECT);
                with_app(|app| app.gfx.scale = (wparam.0 & 0xffff) as f32 / 96.0);
                let (w, h) = (r.right - r.left, r.bottom - r.top);
                _ = SetWindowPos(
                    hwnd,
                    None,
                    r.left,
                    r.top,
                    w,
                    h,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                return LRESULT(0);
            }
            WM_ENTERSIZEMOVE => {
                SetTimer(Some(hwnd), MOVE_TIMER, 10, None);
            }
            WM_EXITSIZEMOVE => {
                _ = KillTimer(Some(hwnd), MOVE_TIMER);
            }
            WM_TIMER => {
                with_app(|app| {
                    if wparam.0 == CLOCK_TIMER {
                        app.look_for_updates();
                    }
                    if wparam.0 == MOVE_TIMER {
                        _ = step(app);
                    } else if app.recording() || app.fullscreen || app.talking() {
                        app.dirty = true;
                    }
                });
                return LRESULT(0);
            }
            WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                let at = point(lparam);
                let commands = with_app(|app| {
                    let at = (at.x as f32 / app.gfx.scale, at.y as f32 / app.gfx.scale);
                    app.mouse_move(at);
                    match msg {
                        WM_LBUTTONDOWN => {
                            SetCapture(hwnd);
                            app.mouse_down().unwrap_or_default()
                        }
                        WM_LBUTTONUP => {
                            _ = ReleaseCapture();
                            app.mouse_up();
                            Vec::new()
                        }
                        _ => Vec::new(),
                    }
                });
                if msg == WM_MOUSEMOVE {
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    _ = TrackMouseEvent(&mut track);
                }
                // Run outside the borrow: these re-enter this procedure.
                for command in commands.unwrap_or_default() {
                    execute(hwnd, command);
                }
                return LRESULT(0);
            }
            WM_RBUTTONDOWN => {
                with_app(|app| {
                    let scale = app.gfx.scale;
                    let at = point(lparam);
                    app.mouse_move((at.x as f32 / scale, at.y as f32 / scale));
                    app.right_down()
                });
                return LRESULT(0);
            }
            WM_MOUSELEAVE | WM_NCMOUSEMOVE => {
                with_app(|app| app.mouse_move((-1.0, -1.0)));
            }
            WM_MOUSEWHEEL => {
                let notches = (wparam.0 >> 16) as i16 as f32 / WHEEL_DELTA as f32;
                with_app(|app| app.wheel(notches));
                return LRESULT(0);
            }
            WM_CHAR => {
                let letter = char::from_u32(wparam.0 as u32);
                if let Some(letter) = letter {
                    with_app(|app| app.typed(letter));
                }
                return LRESULT(0);
            }
            WM_KEYDOWN => {
                let control = GetKeyState(VK_CONTROL.0 as i32) < 0;
                let typing = with_app(|app| app.typing()).unwrap_or(false);
                let key = match VIRTUAL_KEY(wparam.0 as u16) {
                    VK_F if control => Key::Search,
                    VK_ESCAPE => Key::Escape,
                    VK_RETURN => Key::Enter,
                    VK_UP => Key::Up,
                    VK_DOWN => Key::Down,
                    // The rest arrives as text.
                    _ if typing => return DefWindowProcW(hwnd, msg, wparam, lparam),
                    VK_SPACE | VK_K => Key::Space,
                    VK_LEFT => Key::Left,
                    VK_RIGHT => Key::Right,
                    VK_F | VK_F11 => Key::Full,
                    VK_M => Key::Mute,
                    VK_J => Key::Previous,
                    VK_L => Key::Next,
                    VK_C => Key::Cut,
                    VK_I => Key::In,
                    VK_O => Key::Out,
                    VK_OEM_COMMA => Key::FrameBack,
                    VK_OEM_PERIOD => Key::FrameForward,
                    VK_DELETE => Key::Delete,
                    _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
                };
                if let Some(command) = with_app(|app| app.key(key)).flatten() {
                    execute(hwnd, command);
                }
                return LRESULT(0);
            }
            WM_HOTKEY => {
                let key = hotkeys::from_id(wparam.0);
                if key.is_some_and(|k| with_app(|app| app.hotkey(k)).unwrap_or(false)) {
                    // The only sign, as the window is behind the game.
                    _ = MessageBeep(MB_OK);
                }
                return LRESULT(0);
            }
            WM_PLAYER => {
                with_app(|app| {
                    app.player.on_event(wparam.0 as u32);
                    app.dirty = true;
                });
                return LRESULT(0);
            }
            WM_WAKE => {
                with_app(|app| app.collect_news());
                return LRESULT(0);
            }
            WM_RECORDER => {
                with_app(|app| app.recording_changed());
                return LRESULT(0);
            }
            WM_UPDATE => {
                if with_app(|app| app.update_changed()).unwrap_or(false) {
                    execute(hwnd, Command::Install);
                }
                return LRESULT(0);
            }
            WM_CLOSE if with_app(|app| app.stays()).unwrap_or(false) => {
                if FULLSCREEN.load(Relaxed) {
                    toggle_fullscreen(hwnd);
                }
                _ = ShowWindow(hwnd, SW_HIDE);
                if with_app(|app| app.hide()).unwrap_or(false) {
                    tray::explain(hwnd);
                }
                return LRESULT(0);
            }
            WM_LEAVE => {
                _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            WM_SHOW => {
                show(hwnd);
                return LRESULT(0);
            }
            WM_CLIENT => {
                // Without taking the keyboard away from the client.
                if !IsWindowVisible(hwnd).as_bool() {
                    with_app(|app| app.show());
                    _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                }
                return LRESULT(0);
            }
            WM_TRAY => {
                let auto = with_app(|app| app.auto()).unwrap_or(true);
                match tray::choice(hwnd, wparam, lparam, auto) {
                    Some(tray::Choice::Open) => show(hwnd),
                    Some(tray::Choice::Auto) => _ = with_app(|app| app.toggle_auto()),
                    Some(tray::Choice::Quit) => _ = DestroyWindow(hwnd),
                    None => {}
                }
                return LRESULT(0);
            }
            // Windows is shutting down: completes a recording in progress.
            WM_ENDSESSION if wparam.0 != 0 => {
                drop(APP.with(|cell| cell.try_borrow_mut().ok()?.take()));
                return LRESULT(0);
            }
            _ if msg == TASKBAR_CREATED.load(Relaxed) && msg != 0 => tray::add(hwnd),
            WM_DESTROY => {
                tray::remove(hwnd);
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

unsafe fn show(hwnd: HWND) {
    unsafe {
        with_app(|app| app.show());
        let how = match IsIconic(hwnd).as_bool() {
            true => SW_RESTORE,
            false => SW_SHOW,
        };
        _ = ShowWindow(hwnd, how);
        _ = SetForegroundWindow(hwnd);
    }
}

unsafe fn execute(hwnd: HWND, command: Command) {
    unsafe {
        match command {
            Command::Minimize => _ = ShowWindow(hwnd, SW_MINIMIZE),
            Command::Maximize => {
                let show = if IsZoomed(hwnd).as_bool() {
                    SW_RESTORE
                } else {
                    SW_MAXIMIZE
                };
                _ = ShowWindow(hwnd, show);
            }
            Command::Close => _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)),
            Command::Fullscreen => toggle_fullscreen(hwnd),
            Command::Install => {
                if with_app(|app| app.install()).unwrap_or(false) {
                    Hwnd(hwnd).post(WM_LEAVE);
                }
            }
            Command::Reveal(path) => {
                _ = std::process::Command::new("explorer.exe")
                    .raw_arg(format!("/select,\"{}\"", path.display()))
                    .spawn();
            }
        }
    }
}

unsafe fn toggle_fullscreen(hwnd: HWND) {
    unsafe {
        let on = !FULLSCREEN.load(Relaxed);
        FULLSCREEN.store(on, Relaxed);
        with_app(|app| app.fullscreen = on);
        if on {
            let mut placement = WINDOWPLACEMENT {
                length: size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            _ = GetWindowPlacement(hwnd, &mut placement);
            RESTORE.set(placement);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            _ = GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info);
            let r = info.rcMonitor;
            SetWindowLongPtrW(hwnd, GWL_STYLE, (WS_POPUP | WS_VISIBLE).0 as isize);
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            _ = SetWindowPos(hwnd, Some(HWND_TOP), r.left, r.top, w, h, SWP_FRAMECHANGED);
        } else {
            SetWindowLongPtrW(
                hwnd,
                GWL_STYLE,
                (WS_OVERLAPPEDWINDOW | WS_VISIBLE).0 as isize,
            );
            RESTORE.with_borrow(|p| _ = SetWindowPlacement(hwnd, p));
            let flags = SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER;
            _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, flags);
        }
    }
}
