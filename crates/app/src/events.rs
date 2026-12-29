//! What happened in a game and when, from the API that League of Legends
//! serves on this computer while a game is running. Saved next to the video.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use windows::Win32::Networking::WinHttp::*;
use windows::core::{HSTRING, PCWSTR, w};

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
}

const KINDS: [(Kind, &str); 11] = [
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
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Game {
    pub champion: String,
    pub score: (u32, u32, u32),
    pub won: Option<bool>,
    pub marks: Vec<Mark>,
}

impl Game {
    fn file(video: &Path) -> PathBuf {
        video.with_extension("json")
    }

    pub fn load(video: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(Self::file(video)).ok()?;
        Some(Self::parse(&serde_json::from_str(&text).ok()?))
    }

    fn save(&self, video: &Path) -> std::io::Result<()> {
        std::fs::write(Self::file(video), format!("{:#}", self.to_json()))
    }

    fn to_json(&self) -> Value {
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
            "events": marks.collect::<Vec<_>>(),
        })
    }

    fn parse(v: &Value) -> Self {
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

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

/// Turns the game's own events into marks from the player's point of view.
#[derive(Default)]
struct Tracker {
    game: Game,
    players: Vec<Value>,
    /// Index of the person playing here.
    me: Option<usize>,
    next_event: u64,
}

impl Tracker {
    fn set_players(&mut self, players: &Value, active: &str) {
        self.players = players.as_array().cloned().unwrap_or_default();
        self.me = self.find(active);
        if let Some(me) = self.me.map(|i| &self.players[i]) {
            let score = |key: &str| me["scores"][key].as_u64().unwrap_or(0) as u32;
            self.game.champion = text(&me["championName"]).into();
            self.game.score = (score("kills"), score("deaths"), score("assists"));
        }
    }

    /// Names arrive with or without the #tag depending on the endpoint.
    fn find(&self, name: &str) -> Option<usize> {
        let bare = name.split('#').next().filter(|n| !n.is_empty())?;
        let matches = |key: &str, name: &str| self.players.iter().position(|p| p[key] == name);
        matches("riotId", name)
            .or_else(|| matches("summonerName", name))
            .or_else(|| matches("riotIdGameName", bare))
    }

    fn champion(&self, name: &str) -> String {
        self.find(name)
            .map(|i| text(&self.players[i]["championName"]).into())
            .unwrap_or_default()
    }

    /// `offset` converts game time to video time.
    fn add(&mut self, event: &Value, offset: f64) {
        let Some(me) = self.me else { return };
        let my_team = text(&self.players[me]["team"]).to_owned();
        let killer = text(&event["KillerName"]);
        let assisters = || event["Assisters"].as_array().into_iter().flatten();
        let killed_by_us = || {
            self.find(killer)
                .or_else(|| assisters().find_map(|a| self.find(text(a))))
                .is_some_and(|i| self.players[i]["team"] == my_team.as_str())
        };
        // Buildings carry their owner: Turret_T1_... or Turret_TOrder_...
        let destroyed_by_us = |name: &str| {
            let order = name.contains("_T1_") || name.contains("_TOrder_");
            order != (my_team == "ORDER")
        };
        let mut detail = String::new();
        let (kind, ally) = match text(&event["EventName"]) {
            "ChampionKill" => {
                let victim = text(&event["VictimName"]);
                if self.find(victim) == Some(me) {
                    detail = self.champion(killer);
                    (Kind::Death, false)
                } else {
                    detail = self.champion(victim);
                    if self.find(killer) == Some(me) {
                        (Kind::Kill, true)
                    } else if assisters().any(|a| self.find(text(a)) == Some(me)) {
                        (Kind::Assist, true)
                    } else {
                        return;
                    }
                }
            }
            "Multikill" => {
                let mine = self.find(killer) == Some(me);
                let mut marks = self.game.marks.iter_mut();
                if let Some(kill) = marks.rfind(|m| mine && m.kind == Kind::Kill) {
                    kill.streak = event["KillStreak"].as_u64().unwrap_or(2) as u32;
                }
                return;
            }
            "GameEnd" => {
                self.game.won = Some(event["Result"] == "Win");
                return;
            }
            "DragonKill" => {
                detail = text(&event["DragonType"]).into();
                (Kind::Dragon, killed_by_us())
            }
            "BaronKill" => (Kind::Baron, killed_by_us()),
            "HeraldKill" => (Kind::Herald, killed_by_us()),
            "HordeKill" => (Kind::Grub, killed_by_us()),
            "AtakhanKill" => (Kind::Atakhan, killed_by_us()),
            "TurretKilled" => (Kind::Turret, destroyed_by_us(text(&event["TurretKilled"]))),
            "InhibKilled" => (
                Kind::Inhibitor,
                destroyed_by_us(text(&event["InhibKilled"])),
            ),
            "Ace" => (Kind::Ace, event["AcingTeam"] == my_team.as_str()),
            _ => return,
        };
        let time = event["EventTime"].as_f64().unwrap_or(0.0) + offset;
        // Joined late: this happened before the recording.
        if time >= 0.0 {
            self.game.marks.push(Mark {
                time,
                kind,
                ally,
                detail,
                streak: (kind == Kind::Kill) as u32,
            });
        }
    }
}

/// Follows the game in progress and writes its events beside `video` as they
/// happen, until `done`. `started` is the video's first instant.
pub fn watch(video: &Path, started: Instant, done: &AtomicBool) {
    let Ok(client) = Client::new() else { return };
    let mut tracker = Tracker::default();
    let mut round = 0;
    while !done.load(Relaxed) {
        // Fails while the game loads and after it ends; just try again.
        if let Ok(true) = poll(&client, &mut tracker, started, round % 5 == 0) {
            _ = tracker.game.save(video);
        }
        round += 1;
        for _ in 0..10 {
            if !done.load(Relaxed) {
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

/// Returns whether anything changed.
fn poll(client: &Client, tracker: &mut Tracker, started: Instant, full: bool) -> Result<bool> {
    let before = started.elapsed().as_secs_f64();
    let stats = client.get("gamestats")?;
    let after = started.elapsed().as_secs_f64();
    let game_time = stats["gameTime"].as_f64().context("no game time")?;
    // Measured every time, so pauses do not shift later events.
    let offset = (before + after) / 2.0 - game_time;

    let events = client.get("eventdata")?;
    let fresh: Vec<&Value> = events["Events"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|e| e["EventID"].as_u64().unwrap_or(0) >= tracker.next_event)
        .collect();
    if fresh.is_empty() && !full && tracker.me.is_some() {
        return Ok(false);
    }
    let old = tracker.game.clone();
    let active = client.get("activeplayername")?;
    tracker.set_players(&client.get("playerlist")?, text(&active));
    if tracker.me.is_none() {
        bail!("spectating or still loading");
    }
    for event in fresh {
        tracker.add(event, offset);
        tracker.next_event = event["EventID"].as_u64().unwrap_or(0) + 1;
    }
    Ok(tracker.game != old)
}

struct Handle(*mut c_void);

impl Handle {
    fn new(raw: *mut c_void) -> Result<Self> {
        if raw.is_null() {
            return Err(windows::core::Error::from_thread().into());
        }
        Ok(Self(raw))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { _ = WinHttpCloseHandle(self.0) };
    }
}

/// Talks only to the game on this computer.
struct Client {
    connection: Handle,
    _session: Handle,
}

impl Client {
    fn new() -> Result<Self> {
        unsafe {
            let session = Handle::new(WinHttpOpen(
                w!("LolRecorder"),
                WINHTTP_ACCESS_TYPE_NO_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ))?;
            WinHttpSetTimeouts(session.0, 500, 500, 1000, 1000)?;
            let connection = Handle::new(WinHttpConnect(session.0, w!("127.0.0.1"), 2999, 0))?;
            Ok(Self {
                connection,
                _session: session,
            })
        }
    }

    fn get(&self, what: &str) -> Result<Value> {
        unsafe {
            let request = Handle::new(WinHttpOpenRequest(
                self.connection.0,
                w!("GET"),
                &HSTRING::from(format!("/liveclientdata/{what}")),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            ))?;
            // The game signs its own certificate, and this never leaves the PC.
            let trust = SECURITY_FLAG_IGNORE_UNKNOWN_CA
                | SECURITY_FLAG_IGNORE_CERT_CN_INVALID
                | SECURITY_FLAG_IGNORE_CERT_DATE_INVALID
                | SECURITY_FLAG_IGNORE_CERT_WRONG_USAGE;
            WinHttpSetOption(
                Some(request.0),
                WINHTTP_OPTION_SECURITY_FLAGS,
                Some(&trust.to_ne_bytes()),
            )?;
            WinHttpSendRequest(request.0, None, None, 0, 0, 0)?;
            WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;
            let (mut status, mut size) = (0u32, 4u32);
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&raw mut status).cast()),
                &mut size,
                std::ptr::null_mut(),
            )?;
            if status != 200 {
                bail!("{what}: HTTP {status}");
            }
            let mut body = Vec::new();
            loop {
                let (mut chunk, mut read) = ([0u8; 16 * 1024], 0);
                WinHttpReadData(
                    request.0,
                    chunk.as_mut_ptr().cast(),
                    chunk.len() as u32,
                    &mut read,
                )?;
                if read == 0 {
                    break;
                }
                body.extend_from_slice(&chunk[..read as usize]);
            }
            Ok(serde_json::from_slice(&body)?)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracker() -> Tracker {
        let player = |name: &str, team: &str, champion: &str| {
            json!({
                "riotId": format!("{name}#LAS"), "riotIdGameName": name,
                "summonerName": format!("{name}#LAS"), "team": team, "championName": champion,
                "scores": {"kills": 2, "deaths": 1, "assists": 1},
            })
        };
        let mut tracker = Tracker::default();
        let players = json!([
            player("Yo", "CHAOS", "Rumble"),
            player("Amigo", "CHAOS", "Jayce"),
            player("Rival", "ORDER", "Ahri"),
        ]);
        tracker.set_players(&players, "Yo#LAS");
        tracker
    }

    #[test]
    fn sees_the_game_from_the_players_side() {
        let mut t = tracker();
        for event in [
            json!({"EventName": "ChampionKill", "EventTime": 60.0, "KillerName": "Yo", "VictimName": "Rival", "Assisters": []}),
            json!({"EventName": "ChampionKill", "EventTime": 65.0, "KillerName": "Yo", "VictimName": "Rival", "Assisters": []}),
            json!({"EventName": "Multikill", "EventTime": 65.0, "KillerName": "Yo", "KillStreak": 2}),
            json!({"EventName": "ChampionKill", "EventTime": 70.0, "KillerName": "Rival", "VictimName": "Yo", "Assisters": []}),
            json!({"EventName": "ChampionKill", "EventTime": 80.0, "KillerName": "Amigo", "VictimName": "Rival", "Assisters": ["Yo"]}),
            json!({"EventName": "ChampionKill", "EventTime": 81.0, "KillerName": "Rival", "VictimName": "Amigo", "Assisters": []}),
            json!({"EventName": "TurretKilled", "EventTime": 90.0, "KillerName": "Minion_T200", "TurretKilled": "Turret_T1_L_03_A"}),
            json!({"EventName": "TurretKilled", "EventTime": 91.0, "KillerName": "Rival", "TurretKilled": "Turret_TChaos_L1_P3"}),
            json!({"EventName": "DragonKill", "EventTime": 95.0, "KillerName": "Amigo", "DragonType": "Fire", "Assisters": []}),
            json!({"EventName": "GameEnd", "EventTime": 99.0, "Result": "Win"}),
        ] {
            t.add(&event, 10.0);
        }
        let labels: Vec<String> = t.game.marks.iter().map(Mark::label).collect();
        assert_eq!(
            labels,
            [
                "Mataste a Ahri",
                "Doble asesinato: Ahri",
                "Te mató Ahri",
                "Asistencia contra Ahri",
                "Tu equipo derribó una torre",
                "El enemigo derribó una torre",
                "Tu equipo mató al dragón infernal",
            ]
        );
        assert_eq!(t.game.marks[0].time, 70.0);
        assert_eq!((t.game.score, t.game.won), ((2, 1, 1), Some(true)));
        assert_eq!(Game::parse(&t.game.to_json()), t.game);
    }

    #[test]
    fn ignores_what_happened_before_the_recording() {
        let mut t = tracker();
        let kill = json!({"EventName": "ChampionKill", "EventTime": 60.0, "KillerName": "Yo", "VictimName": "Rival"});
        t.add(&kill, -100.0);
        assert!(t.game.marks.is_empty());
    }
}
