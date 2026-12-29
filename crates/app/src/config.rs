//! The user's settings, kept in `%LOCALAPPDATA%\LolRecorder\settings.json`.

use std::path::PathBuf;

use lolrec_engine::{Device, Sound};
use serde_json::{Value, json};

pub const FPS: [u32; 3] = [30, 60, 120];
pub const HEIGHTS: [Option<u32>; 4] = [None, Some(1440), Some(1080), Some(720)];
pub const SOUNDS: [Sound; 3] = [Sound::Game, Sound::System, Sound::Off];
pub const MBPS: (u32, u32) = (5, 80);
/// Space for recordings, in GB.
pub const SPACE: (u32, u32) = (10, 500);
/// Highest microphone volume, in percent.
pub const MAX_VOLUME: u32 = 1000;

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// Record every game without being asked.
    pub auto: bool,
    pub sound: Sound,
    /// An empty id follows the Windows default.
    pub microphone: Option<Device>,
    /// Percent.
    pub microphone_volume: u32,
    pub max_height: Option<u32>,
    pub fps: u32,
    /// `None` for constant quality.
    pub mbps: Option<u32>,
    /// Most space for recordings, in GB. The oldest are deleted to stay below.
    pub max_space: Option<u32>,
    /// Closing the window leaves the program next to the clock.
    pub background: bool,
    /// The user has been told where the window goes.
    pub explained: bool,
    /// Open along with League of Legends. Needs `background`.
    pub with_client: bool,
    /// Version whose changes the user has already seen.
    pub seen: Option<String>,
    /// Ask GitHub for new versions.
    pub updates: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            auto: true,
            sound: Sound::Game,
            microphone: None,
            microphone_volume: 100,
            max_height: None,
            fps: 60,
            mbps: None,
            max_space: None,
            background: true,
            explained: false,
            with_client: false,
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
            "sound": sound,
            "microphone": self.microphone.as_ref().map(|m| json!({"id": m.id, "name": m.name})),
            "microphone_volume": self.microphone_volume,
            "max_height": self.max_height,
            "fps": self.fps,
            "mbps": self.mbps,
            "max_space": self.max_space,
            "background": self.background,
            "explained": self.explained,
            "with_client": self.with_client,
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
        Self {
            auto: flag("auto", default.auto),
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
            max_height: number("max_height").filter(|h| HEIGHTS.contains(&Some(*h))),
            fps: number("fps")
                .filter(|f| FPS.contains(f))
                .unwrap_or(default.fps),
            mbps: number("mbps").map(|m| m.clamp(MBPS.0, MBPS.1)),
            max_space: number("max_space").map(|s| s.clamp(SPACE.0, SPACE.1)),
            background: flag("background", default.background),
            explained: flag("explained", default.explained),
            with_client: flag("with_client", default.with_client),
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
            sound: Sound::System,
            microphone: Some(Device {
                id: "{0.0.1}".into(),
                name: "Micrófono (USB)".into(),
            }),
            microphone_volume: 250,
            max_height: Some(1080),
            fps: 120,
            mbps: Some(25),
            max_space: Some(120),
            background: false,
            explained: true,
            with_client: true,
            seen: Some("0.1.0".into()),
            updates: false,
        };
        assert_eq!(Config::parse(&config.to_text()), config);
        assert_eq!(Config::parse("{broken"), Config::default());
        let odd = Config::parse(r#"{"fps": 7, "mbps": 9000, "max_height": 1}"#);
        assert_eq!((odd.fps, odd.mbps, odd.max_height), (60, Some(80), None));
    }
}
