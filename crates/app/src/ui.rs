//! The whole interface: state, layout and drawing, immediate-mode style.

mod clips;
mod details;
mod list;
mod marks;
mod menu;
mod settings;
mod updates;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Instant;

use anyhow::Result;
use lolrec_engine::Export;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;

use crate::changelog::Entry;
use crate::config::{Config, data_folder};
use crate::game::Mark;
use crate::gfx::{Align, Color, Font, Gfx, Picture, Rect};
use crate::hotkeys::{self, Hotkey};
use crate::library::{DetailMap, Moment, News, Recording, Workers, scan};
use crate::player::Player;
use crate::recorder::Recorder;
use crate::storage::{Saved, saved};
use crate::update::Updater;
use crate::{Hwnd, clips::folder as clips_folder, files, startup};

const SIDEBAR: f32 = 296.0;
const ROW: f32 = 84.0;
const DAY: f32 = 42.0;
const HEADER: f32 = 68.0;
const FOOTER: f32 = 76.0;
/// Width of the three caption buttons.
pub const CAPTION: f32 = 138.0;
pub const TITLE_BAR: f32 = 44.0;

/// Pixel width of the picture shown until a recording is played.
const COVER: i32 = 1280;

const INK: Color = Color(0.97, 0.97, 0.98, 1.0);
const RED: Color = Color(1.0, 0.36, 0.38, 1.0);
const BLUE: Color = Color(0.4, 0.75, 1.0, 1.0);
const GOLD: Color = Color(1.0, 0.79, 0.35, 1.0);
/// Height of the lane of event marks above the timeline.
const LANE: f32 = 32.0;

mod icon {
    pub const PLAY: &str = "\u{F5B0}";
    pub const PAUSE: &str = "\u{F8AE}";
    pub const BACK: &str = "\u{ED3C}";
    pub const FORWARD: &str = "\u{ED3D}";
    pub const VOLUME: &str = "\u{E767}";
    pub const MUTE: &str = "\u{E74F}";
    pub const FULL: &str = "\u{E740}";
    pub const WINDOW: &str = "\u{E73F}";
    pub const FOLDER: &str = "\u{E838}";
    pub const MINIMIZE: &str = "\u{E921}";
    pub const MAXIMIZE: &str = "\u{E922}";
    pub const RESTORE: &str = "\u{E923}";
    pub const CLOSE: &str = "\u{E8BB}";
    pub const SETTINGS: &str = "\u{E713}";
    pub const LEAVE: &str = "\u{E72B}";
    pub const CUT: &str = "\u{E8C6}";
    pub const CANCEL: &str = "\u{E711}";
    pub const MORE: &str = "\u{E712}";
    pub const DETAILS: &str = "\u{E9D2}";
    pub const SEARCH: &str = "\u{E721}";
    pub const STAR: &str = "\u{E734}";
    pub const STARRED: &str = "\u{E735}";
    pub const RENAME: &str = "\u{E8AC}";
    pub const JOIN: &str = "\u{E8B2}";
    pub const DELETE: &str = "\u{E74D}";
    pub const COPY: &str = "\u{E8C8}";
    pub const SHARE: &str = "\u{E72D}";
    pub const PHONE: &str = "\u{E8EA}";
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Drag {
    Seek,
    /// The ends of the piece to save as a clip.
    Start,
    End,
    Volume,
    /// The bitrate.
    Setting,
    Microphone,
    Space,
}

/// What the window itself has to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Minimize,
    Maximize,
    Close,
    Fullscreen,
    /// Shows a file in its folder.
    Reveal(PathBuf),
    /// Hands over to the installer of a new version.
    Install,
}

#[derive(Clone, Debug)]
enum Action {
    Window(Command),
    Open(usize),
    Toggle,
    Skip(f64),
    Seek(f64, bool),
    Volume(f32),
    Mute,
    Speed,
    /// Opens or closes the settings.
    Settings,
    Configure(Config),
    StopRecording,
    /// Records the game that is open.
    RecordNow,
    /// Opens the menu of a video at a point.
    Menu(PathBuf, (f32, f32)),
    /// Closes the menu or the question in front.
    Dismiss,
    Ask(menu::Dialog),
    /// Does what the question in front was about.
    Accept,
    Favorite(PathBuf, bool),
    Montage(PathBuf),
    Copy(PathBuf),
    Share(PathBuf, Export),
    CancelShare,
    /// Whether the search box takes the keys.
    Searching(bool),
    ClearSearch,
    Panel,
    Curve(usize),
    /// Starts choosing a piece of the video, or gives up.
    Trim,
    MoveEnd(Drag, f64),
    SaveClip,
    ShowClip(PathBuf),
    /// Between games and clips.
    SwitchList,
    CheckUpdates,
    DismissNews,
    Tab(usize),
    /// Whatever comes next to get the new version.
    Update,
}

pub enum Key {
    Space,
    Left,
    Right,
    Up,
    Down,
    Full,
    Escape,
    Mute,
    Previous,
    Next,
    Cut,
    In,
    Out,
    Enter,
    FrameBack,
    FrameForward,
    Delete,
    Search,
}

pub struct App {
    pub gfx: Gfx,
    pub player: Player,
    recorder: Recorder,
    workers: Workers,
    updater: Updater,
    last_check: Option<Instant>,
    folders: Vec<PathBuf>,
    /// The file being recorded, to notice when it is done.
    in_progress: Option<PathBuf>,
    items: Vec<Recording>,
    /// Which of them fit what is being searched.
    found: Vec<bool>,
    search: String,
    searching: bool,
    menu: Option<menu::Menu>,
    dialog: Option<menu::Dialog>,
    /// Stops the copy being made to share.
    sharing: Option<(Export, Arc<AtomicBool>)>,
    /// Pictures from Riot; `None` while they load.
    /// Along with when they were last asked for.
    icons: HashMap<String, (Option<ID2D1Bitmap1>, Instant)>,
    /// The details next to the video: where they are and how far down.
    panel_area: Option<Rect>,
    panel_scroll: f32,
    panel_scroll_to: f32,
    curve: usize,
    /// Buttons in the strip that otherwise drags the window.
    strip: Vec<Rect>,
    /// What counts towards the space limit.
    saved: Vec<Saved>,
    details: DetailMap,
    requested: HashMap<PathBuf, ()>,
    selected: Option<usize>,
    cover: Option<ID2D1Bitmap1>,
    /// The user has played or moved within the current recording.
    started: bool,
    /// Frames left of the ambient light moving to a new cover.
    glow_steps: u32,
    levels: Vec<f32>,
    shown_levels: Vec<f32>,
    pub mouse: (f32, f32),
    pressed: bool,
    right_pressed: bool,
    drag: Option<Drag>,
    drag_time: f64,
    /// Where the mouse was when that was worked out.
    drag_at: f32,
    scroll: f32,
    scroll_to: f32,
    anims: HashMap<u32, f32>,
    animating: bool,
    last_draw: Instant,
    last_move: Instant,
    pub fullscreen: bool,
    pub maximized: bool,
    pub dirty: bool,
    commands: Vec<Command>,
    config: Config,
    /// Kept for the thread that waits for the game's client.
    with_client: Arc<AtomicBool>,
    /// Off screen: nothing is drawn and no video is open.
    pub hidden: bool,
    /// Finished while hidden.
    finished: Option<PathBuf>,
    /// Changes to show after an update.
    news: Vec<Entry>,
    /// Something in front takes the mouse.
    covered: bool,
    /// Part of the settings on screen.
    tab: usize,
    /// Open list of events: its first mark and its place, as of the last
    /// frame. It covers whatever is under it.
    popover: Option<(usize, Rect)>,
    next_popover: Option<(usize, Rect)>,
    /// In the order of `marks::PICTURES`.
    pictures: Vec<Picture>,
    settings: Option<settings::Settings>,
    /// The list shows clips instead of games.
    clips: bool,
    /// What was open in the other list.
    other_list: Option<PathBuf>,
    trim: Option<clips::Trim>,
    /// Part of the video that the timeline shows while cutting a clip.
    window: (f64, f64),
    /// Part that it shows right now, in between while it changes.
    span: (f64, f64),
    toast: Option<clips::Toast>,
    toast_area: Option<Rect>,
    /// Keys for the game that another program has.
    busy_keys: [bool; 2],
    /// Only this part of the window reacts to the mouse.
    clip: Option<Rect>,
}

impl App {
    pub fn new(hwnd: HWND, scale: f32, folders: Vec<PathBuf>, hidden: bool) -> Result<Self> {
        let first_time = !data_folder().is_some_and(|f| f.exists());
        let gfx = Gfx::new(hwnd, scale)?;
        let player = Player::new(hwnd, &gfx)?;
        let config = Config::load();
        let pictures = marks::load(&gfx)?;
        let with_client = Arc::new(AtomicBool::new(config.with_client));
        startup::watch(Hwnd(hwnd), with_client.clone());
        let mut app = Self {
            gfx,
            player,
            recorder: Recorder::start(folders[0].clone(), config.clone(), Hwnd(hwnd)),
            workers: Workers::start(Hwnd(hwnd)),
            updater: Updater::new(Hwnd(hwnd)),
            last_check: None,
            items: Vec::new(),
            found: Vec::new(),
            search: String::new(),
            searching: false,
            menu: None,
            dialog: None,
            sharing: None,
            icons: HashMap::new(),
            panel_area: None,
            panel_scroll: 0.0,
            panel_scroll_to: 0.0,
            curve: 0,
            strip: Vec::new(),
            saved: Vec::new(),
            folders,
            in_progress: None,
            details: HashMap::new(),
            requested: HashMap::new(),
            selected: None,
            cover: None,
            started: false,
            glow_steps: 0,
            levels: Vec::new(),
            shown_levels: Vec::new(),
            mouse: (-1.0, -1.0),
            pressed: false,
            right_pressed: false,
            drag: None,
            drag_time: 0.0,
            drag_at: -1.0,
            scroll: 0.0,
            scroll_to: 0.0,
            anims: HashMap::new(),
            animating: false,
            last_draw: Instant::now(),
            last_move: Instant::now(),
            fullscreen: false,
            maximized: false,
            dirty: true,
            commands: Vec::new(),
            config,
            with_client,
            hidden,
            finished: None,
            news: Vec::new(),
            covered: false,
            tab: 0,
            popover: None,
            next_popover: None,
            pictures,
            settings: None,
            clips: false,
            other_list: None,
            trim: None,
            window: (0.0, 0.0),
            span: (0.0, 0.0),
            toast: None,
            toast_area: None,
            busy_keys: [false; 2],
            clip: None,
        };
        app.refresh();
        app.find_news(first_time);
        if !app.hidden && !app.items.is_empty() {
            app.open(0);
        }
        Ok(app)
    }

    pub fn auto(&self) -> bool {
        self.config.auto
    }

    pub fn toggle_auto(&mut self) {
        self.run(Action::Configure(Config {
            auto: !self.config.auto,
            ..self.config.clone()
        }));
        self.dirty = true;
    }

    /// Whether closing the window leaves the program running.
    pub fn stays(&self) -> bool {
        self.config.background
    }

    /// The window is gone from the screen: lets go of what only it needs.
    /// Returns whether to explain where it went.
    pub fn hide(&mut self) -> bool {
        self.hidden = true;
        // Also stops listening to the microphone.
        self.settings = None;
        self.trim = None;
        self.toast = None;
        self.menu = None;
        self.dialog = None;
        self.searching = false;
        self.selected = None;
        self.popover = None;
        self.cover = None;
        self.levels.clear();
        self.player.close(&self.gfx);
        self.gfx.trim();
        let explain = !self.config.explained;
        if explain {
            self.config.explained = true;
            _ = self.config.save();
        }
        explain
    }

    pub fn show(&mut self) {
        self.dirty = true;
        if !std::mem::take(&mut self.hidden) {
            return;
        }
        let finished = self.finished.take();
        if let Some(finished) = &finished {
            self.clips = self.recorder.only_clips(finished);
        }
        self.refresh();
        let index = finished.and_then(|p| self.items.iter().position(|r| r.path == p));
        if !self.items.is_empty() {
            self.open(index.unwrap_or(0));
            self.scroll_to = 0.0;
        }
    }

    pub fn refresh(&mut self) {
        let recording = self.recorder.current().map(|(path, _)| path);
        let selected = self.selected.map(|i| self.items[i].path.clone());
        self.items = match self.clips {
            true => scan(&[clips_folder(&self.folders[0])], None),
            false => scan(&self.folders, recording.as_deref()),
        };
        self.saved = saved(&self.folders[0], recording.as_deref());
        self.selected = selected.and_then(|p| self.items.iter().position(|r| r.path == p));
        self.filter();
        self.dirty = true;
    }

    /// A recording started or ended, or the results of one arrived. A finished
    /// game opens by itself, unless something else is being watched.
    pub fn recording_changed(&mut self) {
        self.take_hotkeys();
        let now = self.recorder.current().map(|(path, _)| path);
        let before = std::mem::replace(&mut self.in_progress, now);
        let done = before.filter(|b| self.in_progress.as_ref() != Some(b));
        let idle = !self.player.playing() && self.settings.is_none() && self.trim.is_none();
        let only_clips = done.as_ref().is_some_and(|d| self.recorder.only_clips(d));
        // One that failed may not have left anything to show.
        let left = only_clips || done.as_ref().is_some_and(|d| d.exists());
        if left && idle && !self.hidden {
            self.clips = only_clips;
        }
        self.refresh();
        if self.hidden {
            self.finished = done.or(self.finished.take());
            return;
        }
        if let Some(done) = done
            && idle
            && let Some(index) = self.items.iter().position(|r| r.path == done)
        {
            self.open(index);
            self.scroll_to = 0.0;
        }
        if only_clips && idle && !self.items.is_empty() {
            self.selected = None;
            self.open(0);
            self.scroll_to = 0.0;
        }
        // The one on screen may have been deleted to free up space.
        if self.selected.is_none() && !self.items.is_empty() {
            self.open(0);
        }
    }

    /// Takes the keys that work during a game while there is one.
    fn take_hotkeys(&mut self) {
        let recording = self.recorder.current().is_some();
        self.busy_keys = hotkeys::take(self.gfx.hwnd, &self.config, recording);
    }

    /// One of those keys was pressed. Returns whether it did something.
    pub fn hotkey(&self, key: Hotkey) -> bool {
        self.recorder.press(key)
    }

    pub fn recording(&self) -> bool {
        self.recorder.current().is_some()
    }

    /// Buttons inside the strip that otherwise drags the window.
    pub fn widget_at(&self, at: (f32, f32)) -> bool {
        let button = |(x, y): (f32, f32)| Rect::new(x - 18.0, y - 18.0, 36.0, 36.0).contains(at);
        let main = Rect::new(SIDEBAR, 0.0, 0.0, 0.0);
        let names = self.list_names();
        names.iter().any(|(_, r)| r.contains(at))
            || button(GEAR)
            || self.strip.iter().any(|r| r.contains(at))
            // They cover everything.
            || self.menu.is_some()
            || self.dialog.is_some()
            || self.settings.is_some() && button(Self::back_button(main))
    }

    fn marks(&self) -> &[Mark] {
        self.selected
            .and_then(|i| self.items[i].game.as_ref())
            .map_or(&[], |g| &g.marks)
    }

    pub fn selected_path(&self) -> Option<PathBuf> {
        self.selected.map(|i| self.items[i].path.clone())
    }

    fn open(&mut self, index: usize) {
        if self.selected == Some(index) {
            return;
        }
        self.selected = Some(index);
        self.popover = None;
        self.trim = None;
        self.anims.insert(ZOOM, 0.0);
        self.levels.clear();
        self.cover = None;
        self.started = false;
        let item = &self.items[index];
        self.player.open(&item.path.to_string_lossy());
        self.workers.request_info(&item.path, COVER, true);
        self.workers.request_wave(item);
        self.dirty = true;
    }

    /// Advances playback; returns whether to keep polling.
    pub fn tick(&mut self) -> Result<bool> {
        if self.player.tick(&self.gfx)? {
            if self.started
                && let Some((frame, _)) = self.player.frame()
            {
                // Slow while playing, immediate when jumping around.
                self.gfx
                    .feed_glow(frame, if self.player.playing() { 0.05 } else { 0.6 });
            }
            self.dirty = true;
        }
        self.watch_trim();
        Ok(self.player.busy())
    }

    pub fn collect_news(&mut self) {
        while let Ok(news) = self.workers.news.try_recv() {
            match news {
                News::Info {
                    path,
                    cover: true,
                    thumb,
                    ..
                } => {
                    if let Some(t) = thumb
                        && self.selected_path().as_ref() == Some(&path)
                    {
                        self.cover = self.gfx.bitmap(t.width, t.height, &t.pixels).ok();
                        self.glow_steps = 40;
                    }
                }
                News::Info {
                    path,
                    seconds,
                    thumb,
                    ..
                } => {
                    let details = self.details.entry(path).or_default();
                    details.seconds = seconds;
                    details.thumb =
                        thumb.and_then(|t| self.gfx.bitmap(t.width, t.height, &t.pixels).ok());
                }
                News::Clip(saved) => self.clip_saved(saved),
                News::Deleted(path, result) => {
                    match result {
                        Ok(()) => {}
                        Err(e) if e.is::<files::NoBin>() => {
                            let see = Action::Window(Command::Reveal(path));
                            self.say("No cabe en la Papelera", Some(("Abrir carpeta", see)));
                        }
                        Err(_) => self.say(
                            "No se pudo borrar. Quizás otro programa lo está usando.",
                            None,
                        ),
                    }
                    self.refresh();
                }
                News::Sharing(part) => self.share_progress(part),
                News::Shared(result) => self.shared(result),
                News::Icon { name, picture } => {
                    let bitmap =
                        picture.and_then(|p| self.gfx.bitmap(p.width, p.height, &p.pixels).ok());
                    self.icons.insert(name, (bitmap, Instant::now()));
                }
                News::Wave { path, levels } => {
                    if self.selected_path().as_ref() == Some(&path) {
                        self.levels = levels;
                    }
                }
            }
        }
        self.dirty = true;
    }

    // ---- Input ----

    pub fn mouse_move(&mut self, at: (f32, f32)) {
        // Leaving the window does not move what is being dragged.
        let left = at.0 < 0.0 && at.1 < 0.0 && self.drag.is_some();
        if at != self.mouse && !left {
            self.mouse = at;
            self.last_move = Instant::now();
            self.dirty = true;
        }
    }

    pub fn mouse_down(&mut self) -> Result<Vec<Command>> {
        self.pressed = true;
        let result = self.draw();
        self.pressed = false;
        result?;
        Ok(std::mem::take(&mut self.commands))
    }

    pub fn right_down(&mut self) {
        self.right_pressed = true;
        _ = self.draw();
        self.right_pressed = false;
    }

    pub fn mouse_up(&mut self) {
        match self.drag.take() {
            Some(Drag::Seek) => self.player.seek(self.drag_time, true),
            Some(Drag::Start | Drag::End) => {
                self.player.seek(self.drag_time, true);
                self.fit_trim();
            }
            Some(Drag::Setting | Drag::Microphone | Drag::Space) => _ = self.config.save(),
            _ => {}
        }
        self.dirty = true;
    }

    pub fn wheel(&mut self, notches: f32) {
        if self.menu.is_some() || self.dialog.is_some() {
            return;
        }
        if self.panel_area.is_some_and(|r| r.contains(self.mouse)) {
            self.panel_scroll_to -= notches * 90.0;
        } else if self.mouse.0 < SIDEBAR && !self.fullscreen {
            self.scroll_to -= notches * ROW * 1.5;
        } else if let Some(settings) = &mut self.settings {
            settings.scroll_to -= notches * 90.0;
        } else {
            self.player
                .set_volume(self.player.volume() + notches * 0.05);
        }
        self.dirty = true;
    }

    pub fn key(&mut self, key: Key) -> Option<Command> {
        self.dirty = true;
        if !self.news.is_empty() {
            if matches!(key, Key::Escape | Key::Space) {
                self.dismiss_news();
            }
            return None;
        }
        if self.menu.is_some() || self.dialog.is_some() {
            match key {
                Key::Escape => self.run(Action::Dismiss),
                Key::Enter if self.dialog.is_some() => self.run(Action::Accept),
                _ => {}
            }
            return None;
        }
        if self.searching && matches!(key, Key::Escape | Key::Enter) {
            if matches!(key, Key::Escape) {
                self.run(Action::ClearSearch);
            }
            self.searching = false;
            return None;
        }
        let step = |app: &mut Self, forward: bool| {
            let mut found = (0..app.items.len()).filter(|i| app.found[*i]);
            let index = match (app.selected, forward) {
                (None, _) => found.next(),
                (Some(now), true) => found.find(|i| *i > now),
                (Some(now), false) => found.take_while(|i| *i < now).last(),
            };
            if let Some(index) = index {
                app.open(index);
                app.reveal_row(index);
            }
        };
        if self.settings.is_some() {
            if matches!(key, Key::Escape) {
                self.settings = None;
            }
            return None;
        }
        self.started |= matches!(
            key,
            Key::Space
                | Key::Left
                | Key::Right
                | Key::Previous
                | Key::Next
                | Key::FrameBack
                | Key::FrameForward
        );
        match key {
            Key::Space => self.toggle(),
            Key::Left => self.player.seek(self.player.time() - 5.0, true),
            Key::Right => self.player.seek(self.player.time() + 5.0, true),
            Key::Up => step(self, false),
            Key::Down => step(self, true),
            Key::FrameBack => self.player.step(false),
            Key::FrameForward => self.player.step(true),
            Key::Search if !self.fullscreen => self.searching = true,
            Key::Delete if !self.fullscreen => {
                if let Some(path) = self.selected_path() {
                    self.run(Action::Ask(menu::Dialog::Delete(path)));
                }
            }
            Key::Mute => self.player.toggle_mute(),
            Key::Previous => self.jump(false),
            Key::Next => self.jump(true),
            Key::Full => return Some(Command::Fullscreen),
            Key::Cut if self.trim.is_none() => self.start_trim(),
            Key::In => self.trim_here(Drag::Start),
            Key::Out => self.trim_here(Drag::End),
            Key::Enter => self.save_clip(),
            Key::Escape if self.trim.is_some() => self.trim = None,
            Key::Escape if self.fullscreen => return Some(Command::Fullscreen),
            Key::Escape | Key::Cut | Key::Search | Key::Delete => {}
        }
        None
    }

    /// Moves to the next or previous event.
    fn jump(&mut self, forward: bool) {
        // Where we would be after jumping to an event, with room to press the
        // key again before playback moves past it.
        let now = self.player.time();
        let starts = self.marks().iter().map(Mark::lead_in);
        let target = if forward {
            starts.filter(|t| *t > now + 0.5).min_by(f64::total_cmp)
        } else {
            starts.filter(|t| *t < now - 2.0).max_by(f64::total_cmp)
        };
        if let Some(time) = target {
            self.player.seek(time, true);
        }
    }

    fn reveal_row(&mut self, index: usize) {
        let height = self.gfx_height() - LIST - self.footer();
        let today = Moment::now();
        let top = self
            .rows(&today)
            .find(|r| r.0 == index)
            .map_or(0.0, |r| r.1);
        self.scroll_to = self
            .scroll_to
            .clamp(top + ROW - height, (top - DAY).max(0.0));
    }

    fn gfx_height(&self) -> f32 {
        self.anims.get(&HEIGHT).copied().unwrap_or(800.0)
    }

    /// (index, y within the list, day heading above it)
    fn rows<'a>(
        &'a self,
        today: &'a Moment,
    ) -> impl Iterator<Item = (usize, f32, Option<String>)> + 'a {
        let mut y = 0.0;
        let mut previous: Option<&Recording> = None;
        let found = self.items.iter().enumerate();
        let found = found.filter(|(i, _)| self.found[*i]);
        found.map(move |(i, item)| {
            let new_day = match (previous.map(|p| p.start), item.start) {
                (None, _) => true,
                (Some(Some(a)), Some(b)) => !a.same_day(&b),
                (Some(a), b) => a.is_some() != b.is_some(),
            };
            previous = Some(item);
            let heading = new_day.then(|| {
                item.start
                    .map_or_else(|| "Otros videos".to_owned(), |s| s.day_label(today))
            });
            if new_day {
                y += DAY;
            }
            let top = y;
            y += ROW;
            (i, top, heading)
        })
    }

    // ---- Drawing helpers ----

    /// Eases a value towards `target`, keyed by widget.
    fn ease(&mut self, id: u32, target: f32, speed: f32) -> f32 {
        let dt = self.anims.get(&DT).copied().unwrap_or(0.016);
        let value = self.anims.entry(id).or_insert(target);
        *value += (target - *value) * (1.0 - (-speed * dt).exp());
        if (target - *value).abs() > 0.004 {
            self.animating = true;
        } else {
            *value = target;
        }
        *value
    }

    fn on_popover(&self) -> bool {
        self.popover.is_some_and(|p| p.1.contains(self.mouse))
    }

    fn hot(&self, r: Rect) -> bool {
        self.drag.is_none()
            && !self.covered
            && r.contains(self.mouse)
            && self.clip.is_none_or(|c| c.contains(self.mouse))
            && !self.on_popover()
            && !self.on_toast()
    }

    fn icon_button(&mut self, id: u32, glyph: &str, center: (f32, f32), size: f32) -> bool {
        let r = Rect::new(center.0 - size / 2.0, center.1 - size / 2.0, size, size);
        let hot = self.hot(r);
        let t = self.ease(id, hot as u32 as f32, 16.0);
        self.gfx.round(r, size / 2.0, INK.alpha(0.12 * t));
        self.gfx.text(
            glyph,
            r,
            Font::Icon,
            Align::Center,
            INK.alpha(0.78 + 0.22 * t),
        );
        hot && self.pressed
    }

    pub fn draw(&mut self) -> Result<()> {
        let now = Instant::now();
        // Skip ahead after idling rather than playing out stale animations.
        let dt = (now - self.last_draw).as_secs_f32().min(0.05);
        self.last_draw = now;
        self.anims.insert(DT, dt);
        self.animating = false;
        self.dirty = false;

        if self.glow_steps > 0
            && let Some(cover) = self.cover.as_ref().filter(|_| !self.started)
        {
            self.gfx.feed_glow(cover, 0.14);
            self.glow_steps -= 1;
            self.animating = true;
        }

        let (w, h) = self.gfx.begin()?;
        self.anims.insert(HEIGHT, h);
        let mut actions = Vec::new();
        let window = Rect::new(0.0, 0.0, w, h);
        let in_front = self.menu.is_some() || self.dialog.is_some();
        self.covered = !self.news.is_empty() || in_front;
        self.panel_area = None;
        self.strip.clear();
        if self.fullscreen {
            self.gfx.fill(window, Color::BLACK);
            self.draw_fullscreen(window, &mut actions);
        } else {
            self.gfx.draw_glow(window.grow(40.0));
            self.gfx.fill(window, Color(0.04, 0.043, 0.06, 0.54));
            self.draw_sidebar(h, &mut actions);
            let main = Rect::new(SIDEBAR, 0.0, w - SIDEBAR, h);
            if self.settings.is_some() {
                self.draw_settings(main, &mut actions);
            } else {
                self.draw_main(main, &mut actions);
            }
            if std::mem::take(&mut self.covered) {
                if !self.news.is_empty() {
                    self.draw_news(window, &mut actions);
                } else {
                    self.draw_menu(window, &mut actions);
                    self.draw_dialog(window, &mut actions);
                }
            }
            self.draw_caption(w, &mut actions);
        }
        self.gfx.end()?;
        if self.popover != self.next_popover {
            self.popover = self.next_popover;
            self.dirty = true;
        }
        self.next_popover = None;

        for action in actions {
            self.run(action);
            self.dirty = true;
        }
        self.dirty |= self.animating;
        Ok(())
    }

    fn run(&mut self, action: Action) {
        self.started |= matches!(action, Action::Toggle | Action::Skip(_) | Action::Seek(..));
        match action {
            Action::Window(command) => {
                self.menu = None;
                self.commands.push(command);
            }
            Action::Open(index) => {
                self.settings = None;
                self.open(index);
            }
            Action::Toggle => self.toggle(),
            Action::Trim => match self.trim {
                Some(_) => self.trim = None,
                None => self.start_trim(),
            },
            Action::MoveEnd(end, time) => {
                self.drag_time = self.move_end(end, time);
                self.player.seek(self.drag_time, false);
            }
            Action::SaveClip => self.save_clip(),
            Action::ShowClip(path) => self.show_clip(path),
            Action::SwitchList => {
                self.settings = None;
                self.switch_list();
            }
            Action::Skip(d) => self.player.seek(self.player.time() + d, true),
            Action::Seek(time, exact) => self.player.seek(time, exact),
            Action::Volume(v) => self.player.set_volume(v),
            Action::Mute => self.player.toggle_mute(),
            Action::Speed => self.player.cycle_speed(),
            Action::Settings => {
                if self.settings.take().is_none() {
                    if self.player.playing() {
                        self.player.toggle();
                    }
                    self.refresh();
                    self.take_hotkeys();
                    self.settings = Some(settings::Settings::open());
                }
            }
            Action::Configure(config) => {
                if config.with_client != self.config.with_client {
                    startup::set(config.with_client);
                    self.with_client.store(config.with_client, Relaxed);
                }
                self.config = config;
                self.recorder.configure(self.config.clone());
                self.take_hotkeys();
                // While dragging a slider, `mouse_up` saves.
                if self.drag.is_none() {
                    _ = self.config.save();
                }
            }
            Action::StopRecording => self.recorder.stop(),
            Action::RecordNow => self.recorder.record_now(),
            Action::Menu(path, at) => self.open_menu(path, at),
            Action::Dismiss => (self.menu, self.dialog) = (None, None),
            Action::Ask(dialog) => (self.menu, self.dialog) = (None, Some(dialog)),
            Action::Accept => self.accept(),
            Action::Favorite(path, on) => {
                self.menu = None;
                self.annotate(&path, |g| g.favorite = on);
            }
            Action::Montage(path) => self.montage(path),
            Action::Copy(path) => self.copy(&path),
            Action::Share(path, options) => self.share(path, options),
            Action::CancelShare => {
                if let Some((_, cancel)) = &self.sharing {
                    cancel.store(true, Relaxed);
                }
            }
            Action::Searching(on) => self.searching = on,
            Action::ClearSearch => {
                self.search.clear();
                self.filter();
            }
            Action::Panel => {
                self.panel_scroll_to = 0.0;
                let panel = !self.config.panel;
                self.run(Action::Configure(Config {
                    panel,
                    ..self.config.clone()
                }));
            }
            Action::Curve(which) => self.curve = which,
            Action::CheckUpdates => self.updater.check(),
            Action::DismissNews => self.dismiss_news(),
            Action::Tab(tab) => {
                self.tab = tab;
                if let Some(settings) = &mut self.settings {
                    (settings.scroll, settings.scroll_to) = (0.0, 0.0);
                }
            }
            Action::Update => self.update(),
        }
    }

    fn draw_caption(&mut self, w: f32, actions: &mut Vec<Action>) {
        let middle = if self.maximized {
            icon::RESTORE
        } else {
            icon::MAXIMIZE
        };
        let buttons = [
            (icon::MINIMIZE, Command::Minimize),
            (middle, Command::Maximize),
            (icon::CLOSE, Command::Close),
        ];
        for (i, (glyph, command)) in buttons.into_iter().enumerate() {
            let r = Rect::new(w - CAPTION + i as f32 * 46.0, 0.0, 46.0, 34.0);
            let hot = self.hot(r);
            let t = self.ease(10 + i as u32, hot as u32 as f32, 20.0);
            let color = if command == Command::Close {
                RED.alpha(t)
            } else {
                INK.alpha(0.12 * t)
            };
            self.gfx.fill(r, color);
            self.gfx
                .text(glyph, r, Font::IconSmall, Align::Center, INK.alpha(0.85));
            if hot && self.pressed {
                actions.push(Action::Window(command));
            }
        }
    }

    fn draw_sidebar(&mut self, h: f32, actions: &mut Vec<Action>) {
        self.gfx
            .fill(Rect::new(0.0, 0.0, SIDEBAR, h), Color::BLACK.alpha(0.24));
        self.draw_list_names(actions);
        self.draw_search(actions);
        if self.icon_button(21, icon::SETTINGS, GEAR, 36.0) {
            actions.push(Action::Settings);
        }

        let list = Rect::new(0.0, LIST, SIDEBAR, h - LIST - self.footer());
        let today = Moment::now();
        let rows: Vec<_> = self.rows(&today).collect();
        let total = rows.last().map_or(0.0, |r| r.1 + ROW) + 8.0;
        let limit = (total - list.h).max(0.0);
        self.scroll_to = self.scroll_to.clamp(0.0, limit);
        self.scroll += (self.scroll_to - self.scroll) * (1.0 - (-18.0 * self.anims[&DT]).exp());
        if (self.scroll_to - self.scroll).abs() > 0.3 {
            self.animating = true;
        } else {
            self.scroll = self.scroll_to;
        }

        if rows.is_empty() {
            let r = Rect::new(20.0, LIST + 6.0, SIDEBAR - 40.0, 24.0);
            let text = match self.clips {
                _ if !self.items.is_empty() => "Sin resultados",
                true => "No hay clips",
                false => "No hay partidas",
            };
            self.gfx
                .text(text, r, Font::Body, Align::Left, INK.alpha(0.6));
        }
        // Hover needs the easing table, so resolve it before drawing clipped.
        let mut visible = Vec::new();
        for (index, y, heading) in rows {
            let top = list.y + y - self.scroll;
            if top > list.bottom() || top + ROW < list.y {
                continue;
            }
            let r = Rect::new(10.0, top, SIDEBAR - 20.0, ROW - 4.0);
            let hot = self.hot(r) && list.contains(self.mouse);
            let is_selected = self.selected == Some(index);
            let glow = self.ease(1000 + index as u32, hot as u32 as f32, 16.0);
            let on = self.ease(5000 + index as u32, is_selected as u32 as f32, 14.0);
            if hot && self.pressed {
                actions.push(Action::Open(index));
            }
            let path = &self.items[index].path;
            if hot && self.right_pressed {
                actions.push(Action::Menu(path.clone(), self.mouse));
            }
            if !self.requested.contains_key(path) {
                self.workers
                    .request_info(path, (112.0 * self.gfx.scale * 1.25) as i32, false);
                self.requested.insert(path.clone(), ());
            }
            visible.push((index, r, heading, glow, on));
        }
        let g = &self.gfx;
        g.clip(list, || {
            for (index, r, heading, glow, on) in visible {
                let item = &self.items[index];
                if let Some(heading) = heading {
                    let at = Rect::new(20.0, r.y - DAY + 10.0, SIDEBAR - 40.0, 28.0);
                    g.text(&heading, at, Font::Small, Align::Left, INK.alpha(0.55));
                }
                g.round(r, 10.0, INK.alpha(0.055 * glow + 0.12 * on));
                let image = Rect::new(r.x + 8.0, r.y + 8.5, 112.0, 63.0);
                let details = self.details.get(&item.path);
                g.round(image, 7.0, INK.alpha(0.07));
                if let Some(thumb) = details.and_then(|d| d.thumb.as_ref()) {
                    g.image(thumb, image, 7.0, 0.82 + 0.18 * glow.max(on));
                }
                let text = Rect::new(image.right() + 14.0, r.y + 17.0, 134.0, 22.0);
                if item.game.as_ref().is_some_and(|g| g.favorite) {
                    let star = Rect::new(image.x + 4.0, image.y + 4.0, 20.0, 20.0);
                    g.round(star, 10.0, Color(0.07, 0.07, 0.09, 0.8));
                    g.text(icon::STARRED, star, Font::IconSmall, Align::Center, GOLD);
                }
                let game = item.game.as_ref();
                let given = game.map_or("", |g| &g.title);
                let title = match (&item.minute, item.start) {
                    _ if !given.is_empty() => given.to_owned(),
                    (Some(minute), _) => format!("Minuto {minute}"),
                    (None, Some(start)) => start.clock(),
                    (None, None) => item.name.clone(),
                };
                g.text(&title, text, Font::Strong, Align::Left, INK);
                let length = details.map_or(0.0, |d| d.seconds);
                if length > 0.0 {
                    let below = Rect {
                        y: text.y + 23.0,
                        ..text
                    };
                    let champion = item.game.as_ref().map_or("", |g| &g.champion);
                    let length = match self.clips {
                        true => clock(length),
                        false => spoken(length),
                    };
                    let line = match champion {
                        "" => length,
                        _ => format!("{champion}, {length}"),
                    };
                    g.text(&line, below, Font::Small, Align::Left, INK.alpha(0.6));
                }
            }
        });
        if limit > 0.0 {
            let shown = list.h / total;
            let bar = Rect::new(
                SIDEBAR - 6.0,
                list.y + self.scroll / total * list.h,
                3.0,
                (shown * list.h).max(30.0),
            );
            let t = self.ease(20, (self.mouse.0 < SIDEBAR) as u32 as f32, 8.0);
            self.gfx.round(bar, 1.5, INK.alpha(0.25 * t));
        }
        self.draw_update(h, actions);
        self.draw_status(h, actions);
    }

    fn draw_status(&mut self, h: f32, actions: &mut Vec<Action>) {
        let area = Rect::new(20.0, h - FOOTER, SIDEBAR - 40.0, FOOTER);
        self.gfx
            .fill(Rect::new(20.0, area.y, area.w, 1.0), INK.alpha(0.08));
        let line = |y: f32| Rect::new(area.x, area.y + y, area.w - 56.0, 20.0);
        let button = Rect::new(area.right() - 44.0, area.y + 26.0, 44.0, 24.0);
        let hot = self.hot(button.grow(8.0));

        if let Some((_, elapsed)) = self.recorder.current() {
            let title = Rect {
                x: area.x + 18.0,
                ..line(18.0)
            };
            self.gfx.circle((area.x + 5.0, title.y + 10.0), 5.0, RED);
            self.gfx
                .text("Grabando", title, Font::Strong, Align::Left, INK);
            let time = clock(elapsed.as_secs_f64());
            self.gfx
                .text(&time, line(39.0), Font::Small, Align::Left, INK.alpha(0.6));
            let t = self.ease(30, hot as u32 as f32, 16.0);
            let center = (button.center().0 + 6.0, button.center().1);
            self.gfx.circle(center, 17.0, INK.alpha(0.12 + 0.1 * t));
            let stop = Rect::new(center.0 - 5.5, center.1 - 5.5, 11.0, 11.0);
            self.gfx.round(stop, 2.5, RED);
            if hot && self.pressed {
                actions.push(Action::StopRecording);
            }
            return;
        }
        if self.recorder.idle_game() {
            let width = 78.0;
            let r = Rect::new(area.right() - width, area.y + 22.0, width, 32.0);
            self.gfx.text(
                "Partida abierta",
                line(18.0),
                Font::Strong,
                Align::Left,
                INK,
            );
            let below = Rect {
                w: area.w - width - 8.0,
                ..line(39.0)
            };
            let text = "No se está grabando";
            self.gfx
                .text(text, below, Font::Small, Align::Left, INK.alpha(0.6));
            if self.pill(32, r, "Grabar", Font::Body, true) {
                actions.push(Action::RecordNow);
            }
            return;
        }
        let on = self.config.auto;
        let (title, detail) = match (self.recorder.error(), on) {
            (Some(_), _) => ("Error al grabar", "Se reintenta en la próxima partida"),
            (None, true) => (
                "Grabación automática",
                self.recorder.warning().unwrap_or("Esperando una partida"),
            ),
            (None, false) => ("Grabación automática", "Desactivada"),
        };
        self.gfx
            .text(title, line(18.0), Font::Strong, Align::Left, INK);
        self.gfx
            .text(detail, line(39.0), Font::Small, Align::Left, INK.alpha(0.6));
        let t = self.ease(31, on as u32 as f32, 14.0);
        self.gfx.round(button, 12.0, INK.alpha(0.16 + 0.8 * t));
        let knob = (button.x + 12.0 + 20.0 * t, button.y + 12.0);
        let shade = 1.0 - 0.88 * t;
        self.gfx
            .circle(knob, 8.0, Color(shade, shade, shade + 0.02, 1.0));
        if hot && self.pressed {
            actions.push(Action::Configure(Config {
                auto: !on,
                ..self.config.clone()
            }));
        }
    }

    fn draw_main(&mut self, area: Rect, actions: &mut Vec<Action>) {
        let Some(index) = self.selected else {
            let (cx, cy) = area.center();
            let line = |y: f32| Rect::new(cx - 260.0, cy + y, 520.0, 34.0);
            let (title, hint) = match self.clips {
                true => (
                    "Todavía no hay clips",
                    "Con una partida abierta, la tecla C corta un clip.",
                ),
                false => (
                    "No hay partidas grabadas",
                    "Las partidas de League of Legends se graban solas y aparecen aquí.",
                ),
            };
            self.gfx
                .text(title, line(-34.0), Font::Title, Align::Center, INK);
            self.gfx
                .text(hint, line(4.0), Font::Body, Align::Center, INK.alpha(0.65));
            return;
        };
        let item = &self.items[index];
        let given = item.game.as_ref().map_or("", |g| &g.title);
        let (title, detail) = match item.start {
            Some(s) => {
                let minute = item.minute.as_ref();
                let minute = minute.map_or(String::new(), |m| format!(", minuto {m}"));
                let (day, hour) = (s.day_label(&Moment::now()), s.clock() + &minute);
                match given {
                    "" => (day, hour),
                    _ => (given.to_owned(), format!("{day}, {hour}")),
                }
            }
            None if !given.is_empty() => (given.to_owned(), String::new()),
            None => (item.name.clone(), String::new()),
        };
        let path = item.path.clone();
        // There are only bookmarks when the game told nothing.
        let known = item.game.as_ref().filter(|g| !g.champion.is_empty());
        let summary = known.map(|g| {
            let (k, d, a) = g.score;
            let result = match g.won {
                Some(true) => ("Victoria", BLUE),
                Some(false) => ("Derrota", RED),
                None => ("", INK),
            };
            (format!("{} {k}/{d}/{a}", g.champion), result)
        });
        let lane = if self.marks().is_empty() { 0.0 } else { LANE };
        let strip = self.draw_strip(area, &path, actions);
        let area = match self.draw_panel(area, actions) {
            Some(rest) => rest,
            None => return,
        };

        let inner = Rect::new(area.x + 28.0, 0.0, area.w - 56.0, area.h);
        let space = Rect::new(inner.x, 60.0, inner.w, area.h - 60.0 - 156.0 - lane);
        let aspect = self.player.frame().map_or(16.0 / 9.0, |f| f.1);
        let video = space.fit(aspect);

        let title_width = self.gfx.text_width(&title, Font::Strong);
        let room = strip - 12.0 - video.x;
        let heading = Rect::new(video.x, 20.0, (title_width + 2.0).min(room), 24.0);
        self.gfx
            .text(&title, heading, Font::Strong, Align::Left, INK);
        let detail_width = self.gfx.text_width(&detail, Font::Body) + 2.0;
        let after = Rect::new(heading.right() + 10.0, 20.0, detail_width, 24.0);
        if after.right() < strip {
            self.gfx
                .text(&detail, after, Font::Body, Align::Left, INK.alpha(0.6));
        }

        if let Some((summary, (result, color))) = summary {
            let mut x = after.right() + 20.0;
            for (text, font, color) in [
                (summary.as_str(), Font::Strong, INK),
                (result, Font::Strong, color),
            ] {
                let width = self.gfx.text_width(text, font);
                let r = Rect::new(x, 20.0, width + 2.0, 24.0);
                if r.right() > strip {
                    break;
                }
                self.gfx.text(text, r, font, Align::Left, color);
                x = r.right() + 12.0;
            }
        }

        self.gfx.shadow(video, 12.0, 1.0);
        self.gfx.round(video, 12.0, Color(0.03, 0.03, 0.04, 1.0));
        self.draw_video(video, 12.0, actions);
        self.gfx.outline(video, 12.0, 1.0, INK.alpha(0.07));
        self.draw_toast(video, actions);

        let width = video.w.max(460.0).min(inner.w);
        let x = inner.x + (inner.w - width) / 2.0;
        let top = video.bottom() + lane;
        self.draw_timeline(Rect::new(x, top + 20.0, width, 60.0), actions);
        self.draw_marks(Rect::new(x, top - 15.0, width, LANE), actions);
        self.draw_controls(Rect::new(x, top + 88.0, width, 48.0), actions);
    }

    fn draw_video(&mut self, r: Rect, radius: f32, actions: &mut Vec<Action>) {
        if self.player.failed {
            let text = "No se pudo abrir el video";
            self.gfx
                .text(text, r, Font::Body, Align::Center, INK.alpha(0.7));
            return;
        }
        let ready = self.player.frame().is_some() || self.cover.is_some();
        let fade = self.ease(40, ready as u32 as f32, 10.0);
        if let Some((frame, _)) = self.player.frame() {
            self.gfx.image(frame, r, radius, fade);
        }
        // Games open on a black loading screen; show a picture of it instead.
        let covered = self.cover.is_some() && !self.started;
        let t = self.ease(43, covered as u32 as f32, 9.0);
        if let Some(cover) = &self.cover {
            self.gfx.image(cover, r, radius, t);
        }
        let paused = ready && !self.player.playing() && self.drag.is_none();
        let t = self.ease(41, paused as u32 as f32, 14.0);
        if t > 0.01 {
            let hot = self.ease(42, self.hot(r) as u32 as f32, 14.0);
            let size = 34.0 + 3.0 * hot;
            self.gfx
                .circle(r.center(), size, Color::BLACK.alpha(0.5 * t));
            let at = Rect { x: r.x + 2.0, ..r };
            self.gfx
                .text(icon::PLAY, at, Font::IconLarge, Align::Center, INK.alpha(t));
        }
        if self.hot(r) && self.pressed {
            actions.push(Action::Toggle);
        }
    }

    /// The game's loudness over time: team fights stand out at a glance.
    fn draw_timeline(&mut self, r: Rect, actions: &mut Vec<Action>) {
        let duration = self.player.duration();
        self.update_span(duration);
        let (from, to) = self.span;
        let hot = self.hot(r) && duration > 0.0;
        let under = ((self.mouse.0 - r.x) / r.w).clamp(0.0, 1.0);
        let under_time = from + under as f64 * (to - from);
        if self.pressed
            && let Some(end) = self.end_at(r)
        {
            self.drag = Some(end);
        } else if hot && self.pressed {
            self.drag = Some(Drag::Seek);
        }
        if let Some(drag) = self.seeking() {
            // An end of a clip stops where the video allows, not at the mouse.
            let moved = (self.mouse.0 - self.drag_at).abs() > 0.5;
            if moved || self.pressed {
                self.drag_at = self.mouse.0;
                if drag == Drag::Seek {
                    self.drag_time = under_time;
                    actions.push(Action::Seek(under_time, false));
                } else {
                    actions.push(Action::MoveEnd(drag, under_time));
                }
            }
        }
        let dragging = self.seeking().is_some();
        let time = if dragging {
            self.drag_time
        } else {
            self.player.time()
        };
        let done = if to > from {
            ((time - from) / (to - from)) as f32
        } else {
            0.0
        };
        let lift = self.ease(50, (hot || dragging) as u32 as f32, 14.0);

        // Bars grow into place as the waveform is decoded.
        if self.shown_levels.len() != 400 {
            self.shown_levels = vec![0.0; 400];
        }
        let blend = 1.0 - (-9.0 * self.anims[&DT]).exp();
        for (i, shown) in self.shown_levels.iter_mut().enumerate() {
            let goal = self.levels.get(i).copied().unwrap_or(0.0);
            *shown += (goal - *shown) * blend;
            if (goal - *shown).abs() > 0.01 {
                self.animating = true;
            }
        }
        let count = (r.w / 5.0).floor().max(1.0) as usize;
        let step = r.w / count as f32;
        let middle = r.center().1;
        for i in 0..count {
            let at = (i as f32 + 0.5) / count as f32;
            let time = |part: f64| from + (to - from) * part / count as f64;
            let level = |time: f64| (time / duration.max(0.1) * 400.0).clamp(0.0, 400.0);
            let (first, last) = (level(time(i as f64)), level(time(i as f64 + 1.0)));
            let peak = loudest(&self.shown_levels, first as f32, last as f32);
            let now = time(i as f64 + 0.5);
            let outside = |t: &clips::Trim| now < t.start || now > t.end;
            let outside = self.trim.as_ref().is_some_and(outside);
            let height = 3.0 + peak * (r.h - 12.0) * (0.9 + 0.1 * lift);
            let bar = Rect::new(
                r.x + at * r.w - step * 0.3,
                middle - height / 2.0,
                step * 0.6,
                height,
            );
            let alpha = if outside {
                0.14
            } else if at <= done {
                0.95
            } else if (hot || dragging) && at <= under {
                0.5
            } else {
                0.24
            };
            self.gfx.round(bar, step * 0.3, INK.alpha(alpha));
        }
        self.draw_piece(r);
        if (0.0..=1.0).contains(&done) {
            let head = r.x + done * r.w;
            let line = Rect::new(head - 1.0, r.y - 2.0 * lift, 2.0, r.h + 4.0 * lift);
            self.gfx.round(line, 1.0, INK);
        }

        if lift > 0.01 && (hot || dragging) {
            let label = clock(if dragging { time } else { under_time });
            let width = self.gfx.text_width(&label, Font::Small) + 18.0;
            let x = (r.x + under * r.w - width / 2.0).clamp(r.x, r.right() - width);
            let lane = if self.marks().is_empty() { 0.0 } else { LANE };
            let tip = Rect::new(x, r.y - 30.0 - lane, width, 25.0);
            self.gfx
                .round(tip, 7.0, Color(0.07, 0.07, 0.09, 0.94 * lift));
            self.gfx
                .text(&label, tip, Font::Small, Align::Center, INK.alpha(lift));
        }
    }

    /// The timeline zooms in to choose a clip.
    fn update_span(&mut self, duration: f64) {
        let zoom = self.ease(ZOOM, self.trim.is_some() as u32 as f32, 12.0) as f64;
        if zoom == 0.0 {
            // Next time it opens there right away.
            self.anims.remove(&WINDOW_START);
            self.anims.remove(&WINDOW_END);
            self.span = (0.0, duration);
            return;
        }
        let from = self.ease(WINDOW_START, self.window.0 as f32, 14.0) as f64;
        let to = self.ease(WINDOW_END, self.window.1 as f32, 14.0) as f64;
        self.span = (from * zoom, duration + (to - duration) * zoom);
    }

    /// Where a moment of the video is on the timeline.
    fn place(&self, time: f64, r: Rect) -> f32 {
        let (from, to) = self.span;
        r.x + ((time - from) / (to - from).max(0.001)) as f32 * r.w
    }

    /// What is being dragged along the timeline.
    fn seeking(&self) -> Option<Drag> {
        let timeline = |d: &Drag| matches!(d, Drag::Seek | Drag::Start | Drag::End);
        self.drag.filter(timeline)
    }

    fn draw_controls(&mut self, r: Rect, actions: &mut Vec<Action>) {
        let (cx, cy) = r.center();
        let now = if self.seeking().is_some() {
            self.drag_time
        } else {
            self.player.time()
        };
        let now = clock(now);
        let width = self.gfx.text_width(&now, Font::Strong);
        self.gfx.text(
            &now,
            Rect {
                w: width + 4.0,
                ..r
            },
            Font::Strong,
            Align::Left,
            INK,
        );
        let total = match &self.trim {
            Some(trim) => format!("Clip de {}", clock(trim.end - trim.start)),
            None => format!("/ {}", clock(self.player.duration())),
        };
        let after = Rect::new(r.x + width + 7.0, r.y, 120.0, r.h);
        self.gfx
            .text(&total, after, Font::Body, Align::Left, INK.alpha(0.55));

        if self.icon_button(60, icon::BACK, (cx - 56.0, cy), 42.0) {
            actions.push(Action::Skip(-10.0));
        }
        let play = Rect::new(cx - 24.0, cy - 24.0, 48.0, 48.0);
        let hot = self.hot(play);
        let t = self.ease(61, hot as u32 as f32, 16.0);
        self.gfx.circle((cx, cy), 23.0 + 1.5 * t, INK);
        let playing = self.player.playing();
        let glyph = if playing { icon::PAUSE } else { icon::PLAY };
        let at = if playing {
            play
        } else {
            Rect {
                x: play.x + 1.0,
                ..play
            }
        };
        self.gfx.text(
            glyph,
            at,
            Font::Icon,
            Align::Center,
            Color(0.07, 0.07, 0.09, 1.0),
        );
        if hot && self.pressed {
            actions.push(Action::Toggle);
        }
        if self.icon_button(62, icon::FORWARD, (cx + 56.0, cy), 42.0) {
            actions.push(Action::Skip(30.0));
        }

        if self.trim.is_some() {
            return self.draw_trim_controls(r, actions);
        }
        let glyph = if self.fullscreen {
            icon::WINDOW
        } else {
            icon::FULL
        };
        if self.icon_button(63, glyph, (r.right() - 18.0, cy), 38.0) {
            actions.push(Action::Window(Command::Fullscreen));
        }
        if self.icon_button(64, icon::FOLDER, (r.right() - 58.0, cy), 38.0) {
            let shown = self.selected_path().map(Command::Reveal);
            actions.extend(shown.map(Action::Window));
        }
        if self.icon_button(68, icon::CUT, (r.right() - 98.0, cy), 38.0) {
            actions.push(Action::Trim);
        }
        let speed = Rect::new(r.right() - 166.0, cy - 17.0, 44.0, 34.0);
        let hot = self.hot(speed);
        let t = self.ease(65, hot as u32 as f32, 16.0);
        self.gfx.round(speed, 17.0, INK.alpha(0.12 * t));
        let label = format!("{}x", self.player.speed().to_string().replace('.', ","));
        self.gfx
            .text(&label, speed, Font::Body, Align::Center, INK.alpha(0.85));
        if hot && self.pressed {
            actions.push(Action::Speed);
        }

        // The slider only fits on wider windows; the wheel works everywhere.
        if r.w < 700.0 {
            return;
        }
        let slider = Rect::new(r.right() - 254.0, cy - 14.0, 76.0, 28.0);
        let volume = self.player.volume();
        let glyph = if volume > 0.0 {
            icon::VOLUME
        } else {
            icon::MUTE
        };
        if self.icon_button(66, glyph, (slider.x - 24.0, cy), 38.0) {
            actions.push(Action::Mute);
        }
        let hot = self.hot(slider);
        if hot && self.pressed {
            self.drag = Some(Drag::Volume);
        }
        let active = self.drag == Some(Drag::Volume);
        if active {
            actions.push(Action::Volume((self.mouse.0 - slider.x) / slider.w));
        }
        let t = self.ease(67, (hot || active) as u32 as f32, 16.0);
        let track = Rect::new(slider.x, cy - 2.0, slider.w, 4.0);
        self.gfx.round(track, 2.0, INK.alpha(0.22));
        self.gfx.round(
            Rect {
                w: track.w * volume,
                ..track
            },
            2.0,
            INK,
        );
        self.gfx
            .circle((track.x + track.w * volume, cy), 4.0 + 3.0 * t, INK);
    }

    fn draw_fullscreen(&mut self, window: Rect, actions: &mut Vec<Action>) {
        let aspect = self.player.frame().map_or(16.0 / 9.0, |f| f.1);
        let near = self.last_move.elapsed().as_secs_f32() < 2.0;
        let lane = if self.marks().is_empty() { 0.0 } else { LANE };
        // An open list stays while it is being read.
        let busy = self.drag.is_some() || self.popover.is_some() || self.trim.is_some();
        let show = near || busy || !self.player.playing();
        let t = self.ease(70, show as u32 as f32, 10.0);
        let panel = Rect::new(
            window.w / 2.0 - 450.0,
            window.h - 176.0 - lane,
            900.0,
            152.0 + lane,
        );
        let over = t > 0.5 && (panel.contains(self.mouse) || self.on_popover());
        let pressed = self.pressed;
        self.pressed &= !over;
        self.draw_video(window.fit(aspect), 0.0, actions);
        self.pressed = pressed;
        self.draw_toast(window, actions);
        self.pressed = pressed && over;
        if t > 0.02 {
            self.gfx
                .round(panel, 18.0, Color(0.06, 0.06, 0.08, 0.78 * t));
            if t > 0.5 {
                let x = panel.x + 26.0;
                let w = panel.w - 52.0;
                let top = panel.y + lane;
                self.draw_timeline(Rect::new(x, top + 16.0, w, 60.0), actions);
                self.draw_marks(Rect::new(x, top - 18.0, w, LANE), actions);
                self.draw_controls(Rect::new(x, top + 88.0, w, 48.0), actions);
            }
        }
        self.pressed = pressed;
    }
}

/// Where the list of videos starts, under the search box.
const LIST: f32 = HEADER + 38.0;

/// Centre of the settings button.
const GEAR: (f32, f32) = (SIDEBAR - 34.0, 36.0);

const DT: u32 = 0;
const HEIGHT: u32 = 1;
/// How far the timeline is zoomed in, and to which part.
const ZOOM: u32 = 3;
const WINDOW_START: u32 = 4;
const WINDOW_END: u32 = 5;

/// Loudness between two positions in `levels`, in between its values when they
/// are close together.
fn loudest(levels: &[f32], from: f32, to: f32) -> f32 {
    if to - from >= 1.0 {
        let range = from as usize..(to as usize).min(levels.len());
        return levels[range].iter().copied().fold(0.0, f32::max);
    }
    let at = ((from + to) / 2.0 - 0.5).clamp(0.0, levels.len() as f32 - 1.0);
    let (left, part) = (at as usize, at.fract());
    let right = (left + 1).min(levels.len() - 1);
    levels[left] + (levels[right] - levels[left]) * part
}

fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    match s / 3600 {
        0 => format!("{}:{:02}", s / 60, s % 60),
        h => format!("{h}:{:02}:{:02}", s / 60 % 60, s % 60),
    }
}

fn spoken(seconds: f64) -> String {
    match (seconds / 60.0).round() as u64 {
        0 => format!("{} s", seconds as u64),
        m if m < 60 => format!("{m} min"),
        m => format!("{} h {} min", m / 60, m % 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_levels_at_any_zoom() {
        let levels = [0.0, 1.0, 0.5, 0.0];
        assert_eq!(loudest(&levels, 0.0, 2.0), 1.0);
        assert_eq!(loudest(&levels, 2.0, 4.0), 0.5);
        assert_eq!(loudest(&levels, 0.9, 1.1), 0.5);
        assert_eq!(loudest(&levels, 3.9, 4.0), 0.0);
    }

    #[test]
    fn formats_times() {
        assert_eq!(clock(65.9), "1:05");
        assert_eq!(clock(3725.0), "1:02:05");
        assert_eq!(spoken(2552.0), "43 min");
        assert_eq!(spoken(3700.0), "1 h 2 min");
        assert_eq!(spoken(12.0), "12 s");
    }
}
