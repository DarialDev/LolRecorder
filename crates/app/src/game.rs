//! What is known about a recorded game, saved as JSON next to its video.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Kill,
    Death,
    Assist,
    Dragon,
    Baron,
    Herald,
    Grub,
    Atakhan,
    Turret,
    Inhibitor,
    Ace,
    /// Made by the player.
    Bookmark,
}

const KINDS: [(Kind, &str); 12] = [
    (Kind::Kill, "kill"),
    (Kind::Death, "death"),
    (Kind::Assist, "assist"),
    (Kind::Dragon, "dragon"),
    (Kind::Baron, "baron"),
    (Kind::Herald, "herald"),
    (Kind::Grub, "grub"),
    (Kind::Atakhan, "atakhan"),
    (Kind::Turret, "turret"),
    (Kind::Inhibitor, "inhibitor"),
    (Kind::Ace, "ace"),
    (Kind::Bookmark, "bookmark"),
];

#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    /// Seconds into the video.
    pub time: f64,
    pub kind: Kind,
    /// Good for the player's team.
    pub ally: bool,
    /// The other champion, or the type of dragon.
    pub detail: String,
    /// Kills in quick succession, this one included.
    pub streak: u32,
}

impl Mark {
    pub fn label(&self) -> String {
        let who = &self.detail;
        let team = if self.ally { "Tu equipo" } else { "El enemigo" };
        match self.kind {
            Kind::Kill => match self.streak {
                0 | 1 => format!("Mataste a {who}"),
                2 => format!("Doble asesinato: {who}"),
                3 => format!("Triple asesinato: {who}"),
                4 => format!("Cuádruple asesinato: {who}"),
                _ => format!("Pentakill: {who}"),
            },
            Kind::Death if who.is_empty() => "Moriste".into(),
            Kind::Death => format!("Te mató {who}"),
            Kind::Assist => format!("Asistencia contra {who}"),
            Kind::Dragon => {
                let dragon = match who.as_str() {
                    "Fire" => "dragón infernal",
                    "Water" => "dragón de océano",
                    "Earth" => "dragón de montaña",
                    "Air" => "dragón de las nubes",
                    "Hextech" => "dragón hextech",
                    "Chemtech" => "dragón quimtech",
                    "Elder" => "dragón anciano",
                    _ => "dragón",
                };
                format!("{team} mató al {dragon}")
            }
            Kind::Baron => format!("{team} mató al Barón Nashor"),
            Kind::Herald => format!("{team} mató al Heraldo"),
            Kind::Grub => format!("{team} mató una larva del Vacío"),
            Kind::Atakhan => format!("{team} mató a Atakhan"),
            Kind::Turret => format!("{team} derribó una torre"),
            Kind::Inhibitor => format!("{team} derribó un inhibidor"),
            Kind::Ace => format!("{team} hizo un ace"),
            Kind::Bookmark => "Marcador".into(),
        }
    }

    /// Where to start watching, to see it coming.
    pub fn lead_in(&self) -> f64 {
        let before = match self.kind {
            // Made once the play is over.
            Kind::Bookmark => 15.0,
            _ => 5.0,
        };
        (self.time - before).max(0.0)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Player {
    pub name: String,
    pub champion: String,
    /// The champion's name for files, always in English.
    pub picture: String,
    pub ally: bool,
    /// `TOP`, `JUNGLE`, `MIDDLE`, `BOTTOM`, `UTILITY` or nothing.
    pub role: String,
    pub score: (u32, u32, u32),
    pub level: u32,
    pub cs: u32,
    pub vision: u32,
    pub items: Vec<u32>,
    /// The spells' names for files, such as `SummonerFlash`.
    pub spells: Vec<String>,
    pub keystone: String,
    /// Known only once the game's client has the results.
    pub gold: u32,
    pub damage: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Purchase {
    /// Seconds into the video.
    pub time: f64,
    pub item: u32,
    pub name: String,
}

/// Everything about a game besides what happened in it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Details {
    /// Riot's number for the game.
    pub id: u64,
    pub queue: String,
    /// The video is only a part of the game.
    pub part: bool,
    /// The results from the client are already here.
    pub complete: bool,
    /// What to add to the time of the game to get that of the video.
    pub offset: f64,
    /// Length of the game, in seconds.
    pub seconds: f64,
    pub players: Vec<Player>,
    pub me: Option<usize>,
    pub purchases: Vec<Purchase>,
    /// Over time: seconds into the video, ours and theirs. Minions compare
    /// the player with the opponent; gold and experience, the teams.
    pub cs: Vec<[f64; 3]>,
    pub gold: Vec<[f64; 3]>,
    pub xp: Vec<[f64; 3]>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Game {
    pub champion: String,
    pub score: (u32, u32, u32),
    pub won: Option<bool>,
    pub marks: Vec<Mark>,
    /// Given by the user.
    pub title: String,
    /// Never deleted on its own.
    pub favorite: bool,
    pub details: Details,
}

impl Game {
    fn file(video: &Path) -> PathBuf {
        video.with_extension("json")
    }

    pub fn load(video: &Path) -> Option<Self> {
        Self::read(video).ok()?
    }

    /// `None` if nothing was saved, unlike when it cannot be read.
    pub fn read(video: &Path) -> std::io::Result<Option<Self>> {
        match std::fs::read_to_string(Self::file(video)) {
            Ok(text) => Ok(Some(Self::parse(&serde_json::from_str(&text)?))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn save(&self, video: &Path) -> std::io::Result<()> {
        // In one step, so that nobody reads half a file.
        let file = Self::file(video);
        let new = file.with_extension("json.new");
        std::fs::write(&new, self.to_json().to_string())?;
        std::fs::rename(new, file)
    }

    /// Changes what is saved about a video, whoever else is doing the same.
    pub fn update(video: &Path, change: impl FnOnce(&mut Self)) -> std::io::Result<()> {
        static TURN: Mutex<()> = Mutex::new(());
        let _turn = TURN.lock().unwrap();
        let mut game = Self::read(video)?.unwrap_or_default();
        change(&mut game);
        game.save(video)
    }

    /// The same game as seen in a video made of these pieces of the whole.
    pub fn pieces(&self, pieces: &[(f64, f64)]) -> Self {
        let mut before = 0.0;
        let (mut marks, mut purchases) = (Vec::new(), Vec::new());
        for (from, to) in pieces {
            let inside = |time: f64| (*from..=*to).contains(&time);
            let moved = |time: f64| time - from + before;
            marks.extend(self.marks.iter().filter(|m| inside(m.time)).map(|m| Mark {
                time: moved(m.time),
                ..m.clone()
            }));
            let bought = self.details.purchases.iter().filter(|p| inside(p.time));
            purchases.extend(bought.map(|p| Purchase {
                time: moved(p.time),
                ..p.clone()
            }));
            before += to - from;
        }
        // Times of the game only make sense in one go.
        if pieces.len() > 1 {
            purchases.clear();
        }
        let start = pieces.first().map_or(0.0, |p| p.0);
        Self {
            marks,
            title: String::new(),
            favorite: false,
            details: Details {
                purchases,
                part: true,
                offset: self.details.offset - start,
                // These only make sense over a whole game.
                cs: Vec::new(),
                gold: Vec::new(),
                xp: Vec::new(),
                ..self.details.clone()
            },
            ..self.clone()
        }
    }

    pub fn me(&self) -> Option<&Player> {
        self.details.players.get(self.details.me?)
    }

    /// Whoever plays the same role on the other team.
    pub fn opponent(&self) -> Option<&Player> {
        let me = self.me().filter(|p| !p.role.is_empty())?;
        let mut players = self.details.players.iter();
        players.find(|p| !p.ally && p.role == me.role)
    }

    /// Adds the bookmarks made since the last time. Returns whether there
    /// were any.
    pub fn add_bookmarks(&mut self, times: &Mutex<Vec<f64>>) -> bool {
        let times = std::mem::take(&mut *times.lock().unwrap());
        let any = !times.is_empty();
        self.marks.extend(times.into_iter().map(|time| Mark {
            time,
            kind: Kind::Bookmark,
            ally: true,
            detail: String::new(),
            streak: 0,
        }));
        self.sort();
        any
    }

    pub fn sort(&mut self) {
        self.marks.sort_by(|a, b| a.time.total_cmp(&b.time));
    }

    pub fn to_json(&self) -> Value {
        let marks = self.marks.iter().map(|m| {
            let kind = KINDS.iter().find(|k| k.0 == m.kind).map(|k| k.1);
            json!({
                "time": (m.time * 1000.0).round() / 1000.0,
                "kind": kind,
                "ally": m.ally,
                "detail": m.detail,
                "streak": m.streak,
            })
        });
        json!({
            "champion": self.champion,
            "kills": self.score.0,
            "deaths": self.score.1,
            "assists": self.score.2,
            "won": self.won,
            "title": self.title,
            "favorite": self.favorite,
            "details": self.details,
            "events": marks.collect::<Vec<_>>(),
        })
    }

    pub fn parse(v: &Value) -> Self {
        let number = |v: &Value| v.as_u64().unwrap_or(0) as u32;
        let marks = v["events"].as_array().into_iter().flatten();
        Self {
            champion: text(&v["champion"]).into(),
            score: (
                number(&v["kills"]),
                number(&v["deaths"]),
                number(&v["assists"]),
            ),
            won: v["won"].as_bool(),
            title: text(&v["title"]).into(),
            favorite: v["favorite"] == true,
            details: Details::deserialize(&v["details"]).unwrap_or_default(),
            marks: marks
                .filter_map(|m| {
                    Some(Mark {
                        time: m["time"].as_f64()?,
                        kind: KINDS.iter().find(|k| m["kind"] == k.1)?.0,
                        ally: m["ally"].as_bool()?,
                        detail: text(&m["detail"]).into(),
                        streak: number(&m["streak"]),
                    })
                })
                .collect(),
        }
    }
}

pub fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
