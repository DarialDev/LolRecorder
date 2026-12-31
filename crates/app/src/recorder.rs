//! Watches for League of Legends and records every game.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use lolrec_engine::target::Target;
use lolrec_engine::{Codec, Microphone, Report, Settings, Sound, Source, record};
use windows::Win32::System::SystemInformation::GetLocalTime;

use crate::config::{Config, Keep, data_folder};
use crate::game::Game;
use crate::hotkeys::Hotkey;
use crate::{Hwnd, WM_RECORDER, WM_WAKE, client, clips, events, storage};

/// `LOLREC_GAME` watches another program instead, to try things out.
pub fn game() -> String {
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
    /// Record the game that is open now, whatever the settings say.
    wanted: AtomicBool,
    /// The game is open and nothing records it.
    idle_game: AtomicBool,
    current: Mutex<Option<(PathBuf, Instant)>>,
    /// When the video being recorded starts.
    video_start: Mutex<Option<Instant>>,
    /// Seconds into that video to bookmark, until its events are saved.
    bookmarks: Arc<Mutex<Vec<f64>>>,
    /// Pieces to save when it is complete.
    clips: Mutex<Vec<(f64, f64)>>,
    error: Mutex<Option<String>>,
    /// Something the last recording lacks.
    warning: Mutex<Option<&'static str>>,
    /// The last recording that was replaced by its clips.
    replaced: Mutex<Option<PathBuf>>,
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
            wanted: AtomicBool::new(false),
            idle_game: AtomicBool::new(false),
            current: Mutex::new(None),
            video_start: Mutex::new(None),
            bookmarks: Arc::default(),
            clips: Mutex::default(),
            error: Mutex::new(None),
            warning: Mutex::new(None),
            replaced: Mutex::new(None),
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

    /// Whether only the clips of this recording were kept.
    pub fn only_clips(&self, video: &Path) -> bool {
        self.shared.replaced.lock().unwrap().as_deref() == Some(video)
    }

    pub fn stop(&self) {
        self.shared.stop.store(true, Relaxed);
    }

    /// Records the game that is open, whatever the settings say.
    pub fn record_now(&self) {
        self.shared.wanted.store(true, Relaxed);
    }

    /// Whether there is a game that nothing records.
    pub fn idle_game(&self) -> bool {
        self.shared.idle_game.load(Relaxed)
    }

    /// Notes the moment for later. Returns false when nothing is being
    /// recorded.
    pub fn press(&self, key: Hotkey) -> bool {
        let Some(start) = *self.shared.video_start.lock().unwrap() else {
            return false;
        };
        let now = start.elapsed().as_secs_f64();
        match key {
            Hotkey::Mark => self.shared.bookmarks.lock().unwrap().push(now),
            Hotkey::Clip => {
                let length = self.shared.config.lock().unwrap().clip_seconds as f64;
                let piece = ((now - length).max(0.0), now);
                self.shared.clips.lock().unwrap().push(piece);
            }
        }
        true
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
        let folders = [folder.clone(), clips::folder(&folder)];
        let missing_results = folders.clone();
        clips::clean_up(&folder);
        thread::spawn(move || {
            if client::catch_up(&missing_results) {
                hwnd.post(WM_RECORDER);
            }
        });
        // The game that was stopped, failed or is not wanted.
        let mut skipped: Option<Target> = None;
        while self.sleep(1) {
            // A minimised game is not found, but it is still there.
            let open = Target::find(&game).map(|t| t.pid);
            skipped = skipped.filter(|s| open == Some(s.pid) || open.is_none() && s.is_alive());
            let auto = self.config.lock().unwrap().auto && skipped.is_none();
            let wanted = self.wanted.swap(false, Relaxed);
            let start = open.is_some() && (auto || wanted);
            let idle = open.is_some() && !start;
            if self.idle_game.swap(idle, Relaxed) != idle {
                hwnd.post(WM_WAKE);
            }
            if !start {
                continue;
            }
            // The game may still replace or resize its window while starting.
            if !self.sleep(3) {
                return;
            }
            let Some(target) = Target::find(&game) else {
                continue;
            };
            let session = client::session().ok();
            let config = self.config.lock().unwrap().clone();
            let unwanted = |s: &client::Session| config.skipped.contains(&s.queue);
            if !wanted && session.as_ref().is_some_and(unwanted) {
                skipped = Some(target);
                continue;
            }
            let mut known = Game::default();
            if let Some(session) = session {
                known.details.id = session.id;
                known.details.queue = session.name;
            }
            let id = known.details.id;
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
            self.bookmarks.lock().unwrap().clear();
            self.clips.lock().unwrap().clear();
            notify();
            let settings = Settings {
                output: output.clone(),
                max_height: config.max_height,
                fps: config.fps,
                codec: match config.h264 {
                    true => Codec::H264,
                    false => Codec::Hevc,
                },
                bitrate: config.mbps.map(|mbps| mbps * 1_000_000),
                sound: config.sound,
                microphone: config.microphone.map(|m| match m.id.is_empty() {
                    true => Microphone::Default,
                    false => Microphone::Device(m.id),
                }),
                microphone_volume: config.microphone_volume as f32 / 100.0,
                // Its sound is recorded already.
                apps: config.apps.into_iter().filter(|a| *a != game).collect(),
                denoise: config.denoise,
                separate_tracks: config.separate_tracks,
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
                        *self.video_start.lock().unwrap() = Some(started);
                        let bookmarks = self.bookmarks.clone();
                        watcher = Some(thread::spawn(move || {
                            events::watch(&output, known, started, &bookmarks, &done)
                        }));
                    })
                });
            self.video_start.lock().unwrap().take();
            done.store(true, Relaxed);
            if let Some(watcher) = watcher {
                _ = watcher.join();
            }
            if let Ok(report) = &result {
                *self.warning.lock().unwrap() = missing(&settings, report);
            }
            match &result {
                Ok(report) => log(&name, &report.to_string()),
                Err(e) => {
                    log(&name, &format!("failed: {e:#}"));
                    *self.error.lock().unwrap() = Some(format!("{e:#}"));
                }
            }
            // What was recorded before a failure is usually fine.
            if result.is_ok() || Source::open(&video).is_ok() {
                self.finish(&video, &folder, result.is_ok());
                let folders = folders.clone();
                thread::spawn(move || {
                    // The client takes a while to have the results.
                    let new = id != 0 && client::complete(id, &folders, 30);
                    if client::catch_up(&folders) || new {
                        hwnd.post(WM_RECORDER);
                    }
                });
            }
            self.current.lock().unwrap().take();
            notify();
            // Stopped by hand or failed: leave the rest of this game alone.
            skipped = Some(target);
        }
    }

    /// Cuts the clips of a game and frees up space. The settings are read as
    /// they are now: they may have changed during the game. Without a `whole`
    /// recording nothing is replaced by its clips.
    fn finish(&self, video: &Path, folder: &Path, whole: bool) {
        let name = video.file_stem().unwrap_or_default().to_string_lossy();
        let config = self.config.lock().unwrap().clone();
        let asked = std::mem::take(&mut *self.clips.lock().unwrap());
        let game = Game::load(video).filter(|g| !g.champion.is_empty());
        let pieces = match (&game, config.keep) {
            (_, Keep::Game) | (None, _) => asked,
            (Some(game), _) => clips::highlights(game, &config, &asked),
        };
        // Without plays, the end tells whether there were none or the game was
        // left halfway.
        let ended = game.as_ref().is_some_and(|g| g.won.is_some());
        let mut replace = whole && game.is_some() && (ended || !pieces.is_empty());
        for (from, to) in pieces {
            if let Err(e) = clips::save(video, &clips::folder(folder), from, to) {
                log(&name, &format!("clip at {to:.0} s failed: {e:#}"));
                self.warn("No se pudo guardar un clip");
                replace = false;
            }
        }
        if config.keep == Keep::Clips {
            if replace && storage::remove(video).is_ok() {
                log(&name, "only its clips were kept");
                *self.replaced.lock().unwrap() = Some(video.into());
            } else {
                self.warn("Se guardó la partida completa");
            }
        }
        let limit = config.max_space.map(|gb| gb as u64 * storage::GB);
        for old in storage::trim(folder, limit, config.max_days, video) {
            log(&old, "deleted to free up space");
        }
    }

    fn warn(&self, text: &'static str) {
        *self.warning.lock().unwrap() = Some(text);
    }
}

/// Tells whether a source the user asked for never delivered anything.
fn missing(settings: &Settings, report: &Report) -> Option<&'static str> {
    // Other programs may well have been closed or quiet.
    let silent = |names: &[&str]| {
        let mut sources = report.audio.iter();
        sources.any(|a| names.contains(&a.source.as_str()) && a.packets == 0)
    };
    if settings.microphone.is_some() && silent(&["microphone"]) {
        Some("Última partida sin micrófono")
    } else if settings.sound != Sound::Off && silent(&["game", "system"]) {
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
