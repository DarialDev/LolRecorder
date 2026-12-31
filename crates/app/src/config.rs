//! The user's settings, kept in `%LOCALAPPDATA%\LolRecorder\settings.json`.

use std::path::PathBuf;

use lolrec_engine::{Device, Sound};
use serde_json::{Value, json};

use crate::client::{QUEUES, Queue};
use crate::game::Kind;

pub const FPS: [u32; 3] = [30, 60, 120];
pub const HEIGHTS: [Option<u32>; 4] = [None, Some(1440), Some(1080), Some(720)];
pub const SOUNDS: [Sound; 3] = [Sound::Game, Sound::System, Sound::Off];
pub const MBPS: (u32, u32) = (5, 80);
/// Space for recordings, in GB.
pub const SPACE: (u32, u32) = (10, 500);
/// Function keys to choose from. League itself uses the first five.
pub const KEYS: std::ops::RangeInclusive<u32> = 6..=10;
/// Seconds that the key for clips saves.
pub const CLIP_SECONDS: [u32; 4] = [15, 30, 60, 120];
/// Days to keep recordings.
pub const DAYS: [Option<u32>; 4] = [None, Some(7), Some(14), Some(30)];
/// Programs that can be recorded besides the game.
pub const MAX_APPS: usize = 3;
/// Most kills in a row that the game counts.
pub const MAX_KILLS: u32 = 5;
/// Highest microphone volume, in percent.
pub const MAX_VOLUME: u32 = 1000;

/// What is left of a game once it ends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Keep {
    Game,
    /// The game and a clip of each play.
    Both,
    Clips,
}

pub const KEEPS: [(Keep, &str); 3] = [
    (Keep::Game, "game"),
    (Keep::Both, "both"),
    (Keep::Clips, "clips"),
];

/// Plays that get a clip of their own.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Play {
    Kills,
    Assists,
    Deaths,
    Dragons,
    Barons,
    Towers,
}

pub const PLAYS: [(Play, &str, &str); 6] = [
    (Play::Kills, "kills", "Asesinatos"),
    (Play::Assists, "assists", "Asistencias"),
    (Play::Deaths, "deaths", "Muertes"),
    (Play::Dragons, "dragons", "Dragones"),
    (Play::Barons, "barons", "Barón y Heraldo"),
    (Play::Towers, "towers", "Torres"),
];

impl Play {
    pub fn of(kind: Kind) -> Option<Self> {
        Some(match kind {
            Kind::Kill => Self::Kills,
            Kind::Assist => Self::Assists,
            Kind::Death => Self::Deaths,
            Kind::Dragon => Self::Dragons,
            Kind::Baron | Kind::Herald | Kind::Atakhan => Self::Barons,
            Kind::Turret | Kind::Inhibitor => Self::Towers,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// Record every game without being asked.
    pub auto: bool,
    pub keep: Keep,
    pub plays: Vec<Play>,
    /// Kills in a row that are worth a clip, from 1 to 5.
    pub min_kills: u32,
    /// Kinds of games that are left alone.
    pub skipped: Vec<Queue>,
    pub sound: Sound,
    /// An empty id follows the Windows default.
    pub microphone: Option<Device>,
    /// Percent.
    pub microphone_volume: u32,
    /// Take the background noise out of the microphone.
    pub denoise: bool,
    /// Programs to record besides the game, by executable.
    pub apps: Vec<String>,
    /// Each sound on its own track too.
    pub separate_tracks: bool,
    pub max_height: Option<u32>,
    pub fps: u32,
    /// H.264 instead of HEVC: larger, but plays everywhere.
    pub h264: bool,
    /// `None` for constant quality.
    pub mbps: Option<u32>,
    /// Most space for recordings, in GB. The oldest are deleted to stay below.
    pub max_space: Option<u32>,
    /// Days after which recordings are deleted.
    pub max_days: Option<u32>,
    /// Function keys that work during a game: one bookmarks the moment, the
    /// other saves what just happened.
    pub mark_key: Option<u32>,
    pub clip_key: Option<u32>,
    pub clip_seconds: u32,
    /// Closing the window leaves the program next to the clock.
    pub background: bool,
    /// The user has been told where the window goes.
    pub explained: bool,
    /// Open along with League of Legends. Needs `background`.
    pub with_client: bool,
    /// Show the details of the game next to the video.
    pub panel: bool,
    /// Version whose changes the user has already seen.
    pub seen: Option<String>,
    /// Ask GitHub for new versions.
    pub updates: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            auto: true,
            keep: Keep::Game,
            plays: vec![Play::Kills, Play::Barons],
            min_kills: 1,
            skipped: Vec::new(),
            sound: Sound::Game,
            microphone: None,
            microphone_volume: 100,
            denoise: false,
            apps: Vec::new(),
            separate_tracks: false,
            max_height: None,
            fps: 60,
            h264: false,
            mbps: None,
            max_space: None,
            max_days: None,
            mark_key: Some(7),
            clip_key: Some(8),
            clip_seconds: 30,
            background: true,
            explained: false,
            with_client: false,
            panel: false,
            seen: None,
            updates: true,
        }
    }
}

pub fn data_folder() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("LolRecorder"))
}

impl Config {
    pub fn load() -> Self {
        data_folder()
            .and_then(|f| std::fs::read_to_string(f.join("settings.json")).ok())
            .map_or_else(Self::default, |text| Self::parse(&text))
    }

    pub fn save(&self) -> std::io::Result<()> {
        let Some(folder) = data_folder() else {
            return Ok(());
        };
        std::fs::create_dir_all(&folder)?;
        std::fs::write(folder.join("settings.json"), self.to_text())
    }

    fn to_text(&self) -> String {
        let sound = match self.sound {
            Sound::Game => "game",
            Sound::System => "system",
            Sound::Off => "off",
        };
        let value = json!({
            "auto": self.auto,
            "keep": KEEPS.iter().find(|k| k.0 == self.keep).map(|k| k.1),
            "plays": PLAYS.iter().filter(|p| self.plays.contains(&p.0)).map(|p| p.1).collect::<Vec<_>>(),
            "min_kills": self.min_kills,
            "skipped": QUEUES.iter().filter(|q| self.skipped.contains(&q.0)).map(|q| q.1).collect::<Vec<_>>(),
            "sound": sound,
            "microphone": self.microphone.as_ref().map(|m| json!({"id": m.id, "name": m.name})),
            "microphone_volume": self.microphone_volume,
            "denoise": self.denoise,
            "apps": self.apps,
            "separate_tracks": self.separate_tracks,
            "max_height": self.max_height,
            "fps": self.fps,
            "h264": self.h264,
            "mbps": self.mbps,
            "max_space": self.max_space,
            "max_days": self.max_days,
            "mark_key": self.mark_key,
            "clip_key": self.clip_key,
            "clip_seconds": self.clip_seconds,
            "background": self.background,
            "explained": self.explained,
            "with_client": self.with_client,
            "panel": self.panel,
            "seen": self.seen,
            "updates": self.updates,
        });
        format!("{value:#}")
    }

    /// Anything missing or invalid keeps its default.
    fn parse(text: &str) -> Self {
        let v: Value = serde_json::from_str(text).unwrap_or_default();
        let default = Self::default();
        let flag = |key: &str, default| v[key].as_bool().unwrap_or(default);
        let number = |key: &str| v[key].as_u64().map(|n| n as u32);
        // Written as null when turned off, missing in older versions.
        let hotkey = |key: &str, default| match v.get(key) {
            Some(Value::Null) => None,
            _ => number(key).filter(|k| KEYS.contains(k)).or(default),
        };
        Self {
            auto: flag("auto", default.auto),
            keep: KEEPS
                .iter()
                .find(|k| v["keep"] == k.1)
                .map_or(default.keep, |k| k.0),
            plays: v["plays"].as_array().map_or(default.plays, |on| {
                let mut plays = PLAYS.to_vec();
                plays.retain(|p| on.iter().any(|o| o == p.1));
                plays.into_iter().map(|p| p.0).collect()
            }),
            min_kills: number("min_kills").map_or(default.min_kills, |k| k.clamp(1, MAX_KILLS)),
            skipped: v["skipped"].as_array().map_or(default.skipped, |off| {
                let mut queues = QUEUES.to_vec();
                queues.retain(|q| off.iter().any(|o| o == q.1));
                queues.into_iter().map(|q| q.0).collect()
            }),
            sound: match v["sound"].as_str() {
                Some("system") => Sound::System,
                Some("off") => Sound::Off,
                _ => Sound::Game,
            },
            microphone: v["microphone"]["id"].as_str().map(|id| Device {
                id: id.into(),
                name: v["microphone"]["name"].as_str().unwrap_or_default().into(),
            }),
            microphone_volume: number("microphone_volume")
                .map_or(default.microphone_volume, |v| v.min(MAX_VOLUME)),
            denoise: flag("denoise", default.denoise),
            apps: v["apps"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|a| Some(a.as_str()?.to_owned()))
                .take(MAX_APPS)
                .collect(),
            separate_tracks: flag("separate_tracks", default.separate_tracks),
            max_height: number("max_height").filter(|h| HEIGHTS.contains(&Some(*h))),
            fps: number("fps")
                .filter(|f| FPS.contains(f))
                .unwrap_or(default.fps),
            h264: flag("h264", default.h264),
            mbps: number("mbps").map(|m| m.clamp(MBPS.0, MBPS.1)),
            max_space: number("max_space").map(|s| s.clamp(SPACE.0, SPACE.1)),
            max_days: number("max_days").filter(|d| DAYS.contains(&Some(*d))),
            mark_key: hotkey("mark_key", default.mark_key),
            clip_key: hotkey("clip_key", default.clip_key),
            clip_seconds: number("clip_seconds")
                .filter(|s| CLIP_SECONDS.contains(s))
                .unwrap_or(default.clip_seconds),
            background: flag("background", default.background),
            explained: flag("explained", default.explained),
            with_client: flag("with_client", default.with_client),
            panel: flag("panel", default.panel),
            seen: v["seen"].as_str().map(str::to_owned),
            updates: flag("updates", default.updates),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_a_round_trip_and_bad_files() {
        let config = Config {
            auto: false,
            keep: Keep::Both,
            plays: vec![Play::Deaths, Play::Towers],
            min_kills: 3,
            skipped: vec![Queue::Aram],
            sound: Sound::System,
            microphone: Some(Device {
                id: "{0.0.1}".into(),
                name: "Micrófono (USB)".into(),
            }),
            microphone_volume: 250,
            denoise: true,
            apps: vec!["Discord.exe".into()],
            separate_tracks: true,
            max_height: Some(1080),
            fps: 120,
            h264: true,
            mbps: Some(25),
            max_space: Some(120),
            max_days: Some(14),
            mark_key: None,
            clip_key: Some(6),
            clip_seconds: 60,
            background: false,
            explained: true,
            with_client: true,
            panel: true,
            seen: Some("0.1.0".into()),
            updates: false,
        };
        assert_eq!(Config::parse(&config.to_text()), config);
        assert_eq!(Config::parse("{broken"), Config::default());
        let odd = Config::parse(r#"{"fps": 7, "mbps": 9000, "max_height": 1}"#);
        assert_eq!((odd.fps, odd.mbps, odd.max_height), (60, Some(80), None));
    }
}
