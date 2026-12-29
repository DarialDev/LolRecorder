//! Watches for League of Legends and records every game.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use lolrec_engine::target::Target;
use lolrec_engine::{Codec, Microphone, Report, Settings, Sound, record};
use windows::Win32::System::SystemInformation::GetLocalTime;

use crate::config::{Config, data_folder};
use crate::{Hwnd, WM_RECORDER, events, storage};

/// `LOLREC_GAME` watches another program instead, to try things out.
fn game() -> String {
    std::env::var("LOLREC_GAME").unwrap_or_else(|_| "League of Legends.exe".into())
}

/// Whether this copy is only trying things out, next to the real one.
pub fn testing() -> bool {
    std::env::var_os("LOLREC_GAME").is_some()
}

struct Shared {
    config: Mutex<Config>,
    stop: AtomicBool,
    quit: AtomicBool,
    current: Mutex<Option<(PathBuf, Instant)>>,
    error: Mutex<Option<String>>,
    /// Something the last recording lacks.
    warning: Mutex<Option<&'static str>>,
}

pub struct Recorder {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Recorder {
    pub fn start(folder: PathBuf, config: Config, hwnd: Hwnd) -> Self {
        let shared = Arc::new(Shared {
            config: Mutex::new(config),
            stop: AtomicBool::new(false),
            quit: AtomicBool::new(false),
            current: Mutex::new(None),
            error: Mutex::new(None),
            warning: Mutex::new(None),
        });
        let worker = shared.clone();
        let thread = thread::spawn(move || worker.run(folder, hwnd));
        Self {
            shared,
            thread: Some(thread),
        }
    }

    /// Takes effect with the next recording.
    pub fn configure(&self, config: Config) {
        *self.shared.config.lock().unwrap() = config;
        self.shared.error.lock().unwrap().take();
        self.shared.warning.lock().unwrap().take();
    }

    pub fn warning(&self) -> Option<&'static str> {
        *self.shared.warning.lock().unwrap()
    }

    pub fn stop(&self) {
        self.shared.stop.store(true, Relaxed);
    }

    pub fn current(&self) -> Option<(PathBuf, Duration)> {
        self.shared
            .current
            .lock()
            .unwrap()
            .as_ref()
            .map(|(p, t)| (p.clone(), t.elapsed()))
    }

    pub fn error(&self) -> Option<String> {
        self.shared.error.lock().unwrap().clone()
    }
}

impl Drop for Recorder {
    /// Waits for the file in progress to be completed.
    fn drop(&mut self) {
        self.shared.quit.store(true, Relaxed);
        self.shared.stop.store(true, Relaxed);
        if let Some(thread) = self.thread.take() {
            _ = thread.join();
        }
    }
}

impl Shared {
    /// Sleeps in short steps; returns false when the app is closing.
    fn sleep(&self, seconds: u32) -> bool {
        for _ in 0..seconds * 5 {
            if self.quit.load(Relaxed) {
                return false;
            }
            thread::sleep(Duration::from_millis(200));
        }
        !self.quit.load(Relaxed)
    }

    fn run(&self, folder: PathBuf, hwnd: Hwnd) {
        let notify = || hwnd.post(WM_RECORDER);
        let game = game();
        while self.sleep(1) {
            if !self.config.lock().unwrap().auto || Target::find(&game).is_none() {
                continue;
            }
            // The game may still replace or resize its window while starting.
            if !self.sleep(3) {
                return;
            }
            let Some(target) = Target::find(&game) else {
                continue;
            };
            self.stop.store(self.quit.load(Relaxed), Relaxed);
            let t = unsafe { GetLocalTime() };
            let name = format!(
                "{}-{:02}-{:02} {:02}-{:02}-{:02}.mp4",
                t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
            );
            let output = folder.join(&name);
            *self.current.lock().unwrap() = Some((output.clone(), Instant::now()));
            self.error.lock().unwrap().take();
            self.warning.lock().unwrap().take();
            notify();
            let config = self.config.lock().unwrap().clone();
            let settings = Settings {
                output: output.clone(),
                max_height: config.max_height,
                fps: config.fps,
                codec: Codec::Hevc,
                bitrate: config.mbps.map(|mbps| mbps * 1_000_000),
                sound: config.sound,
                microphone: config.microphone.map(|m| match m.id.is_empty() {
                    true => Microphone::Default,
                    false => Microphone::Device(m.id),
                }),
                microphone_volume: config.microphone_volume as f32 / 100.0,
                max_duration: None,
            };
            let video = output.clone();
            let done = Arc::new(AtomicBool::new(false));
            let mut watcher = None;
            let result = std::fs::create_dir_all(&folder)
                .map_err(anyhow::Error::from)
                .and_then(|()| {
                    record(target, &settings, &self.stop, || {
                        let (started, done) = (Instant::now(), done.clone());
                        watcher = Some(thread::spawn(move || {
                            events::watch(&output, started, &done)
                        }));
                    })
                });
            done.store(true, Relaxed);
            if let Some(watcher) = watcher {
                _ = watcher.join();
            }
            if let Ok(report) = &result {
                *self.warning.lock().unwrap() = missing(&settings, report);
            }
            self.current.lock().unwrap().take();
            match result {
                Ok(report) => {
                    log(&name, &report.to_string());
                    // As it is now: it may have changed during the game.
                    let limit = self.config.lock().unwrap().max_space;
                    if let Some(limit) = limit {
                        let limit = limit as u64 * storage::GB;
                        for old in storage::trim(&folder, limit, &video) {
                            log(&old, "deleted to free up space");
                        }
                    }
                }
                Err(e) => {
                    log(&name, &format!("failed: {e:#}"));
                    *self.error.lock().unwrap() = Some(format!("{e:#}"));
                }
            }
            notify();
            // Stopped by hand or failed: leave the rest of this game alone.
            while target.is_alive() {
                if !self.sleep(1) {
                    return;
                }
            }
        }
    }
}

/// Tells whether a source the user asked for never delivered anything.
fn missing(settings: &Settings, report: &Report) -> Option<&'static str> {
    let silent = |microphone: bool| {
        let mut sources = report.audio.iter();
        sources.any(|a| (a.source == "microphone") == microphone && a.packets == 0)
    };
    if settings.microphone.is_some() && silent(true) {
        Some("Última partida sin micrófono")
    } else if settings.sound != Sound::Off && silent(false) {
        Some("Última partida sin sonido")
    } else {
        None
    }
}

/// Keeps how each recording went in `%LOCALAPPDATA%\\LolRecorder\\recordings.log`.
fn log(name: &str, text: &str) {
    let Some(folder) = data_folder() else {
        return;
    };
    _ = std::fs::create_dir_all(&folder);
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(folder.join("recordings.log"));
    _ = file.and_then(|mut f| writeln!(f, "{name}\n{text}\n"));
}
