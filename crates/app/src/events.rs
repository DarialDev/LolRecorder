//! What happens in a game and when, from the API that League of Legends serves
//! on this computer while a game is running. Saved next to the video.

use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::game::{Game, Kind, Mark, Player, Purchase, text};
use crate::http::{Client, Server};

fn player(p: &Value, my_team: &str) -> Player {
    let number = |v: &Value| v.as_f64().unwrap_or(0.0) as u32;
    let score = &p["scores"];
    // `GeneratedTip_SummonerSpell_SummonerFlash_DisplayName`
    let spell = |key: &str| {
        let raw = text(&p["summonerSpells"][key]["rawDisplayName"]);
        let mut parts = raw.split('_').filter(|s| s.starts_with("Summoner"));
        parts
            .find(|s| *s != "SummonerSpell")
            .unwrap_or("")
            .to_owned()
    };
    let raw = text(&p["rawChampionName"]);
    let mut items: Vec<&Value> = p["items"].as_array().into_iter().flatten().collect();
    items.sort_by_key(|i| i["slot"].as_u64());
    Player {
        name: text(&p["riotIdGameName"]).into(),
        champion: text(&p["championName"]).into(),
        picture: raw.rsplit('_').next().unwrap_or("").into(),
        ally: p["team"] == my_team,
        role: text(&p["position"]).into(),
        score: (
            number(&score["kills"]),
            number(&score["deaths"]),
            number(&score["assists"]),
        ),
        level: number(&p["level"]),
        cs: number(&score["creepScore"]),
        vision: number(&score["wardScore"]),
        items: items.iter().map(|i| number(&i["itemID"])).collect(),
        spells: vec![spell("summonerSpellOne"), spell("summonerSpellTwo")],
        keystone: text(&p["runes"]["keystone"]["displayName"]).into(),
        gold: 0,
        damage: 0,
    }
}

/// Turns the game's own events into marks from the player's point of view.
#[derive(Default)]
struct Tracker {
    game: Game,
    players: Vec<Value>,
    /// Index of the person playing here.
    me: Option<usize>,
    next_event: u64,
    /// What the player owns, to notice what is new.
    owned: Vec<(u64, u64)>,
}

impl Tracker {
    fn set_players(&mut self, players: &Value, active: &str) {
        self.players = players.as_array().cloned().unwrap_or_default();
        self.me = self.find(active);
        if let Some(me) = self.me.map(|i| &self.players[i]) {
            let score = |key: &str| me["scores"][key].as_u64().unwrap_or(0) as u32;
            self.game.champion = text(&me["championName"]).into();
            self.game.score = (score("kills"), score("deaths"), score("assists"));
            let my_team = text(&me["team"]).to_owned();
            self.game.details.me = self.me;
            self.game.details.players = self.players.iter().map(|p| player(p, &my_team)).collect();
        }
    }

    /// Follows what changes little by little. `now` is the time in the video.
    fn follow(&mut self, now: f64) {
        let Some(me) = self.me.map(|i| &self.players[i]) else {
            return;
        };
        let details = &mut self.game.details;
        // What was already there when joining late was bought before.
        let first_look = self.owned.is_empty() && details.purchases.is_empty();
        let late = first_look && now - details.offset > 120.0;
        let mut owned: Vec<(u64, u64)> = Vec::new();
        for item in me["items"].as_array().into_iter().flatten() {
            let id = item["itemID"].as_u64().unwrap_or(0);
            let count = item["count"].as_u64().unwrap_or(1);
            match owned.iter_mut().find(|o| o.0 == id) {
                Some(same) => same.1 += count,
                None => owned.push((id, count)),
            }
            let had = |o: &&(u64, u64)| o.0 == id;
            let before = self.owned.iter().find(had).map_or(0, |o| o.1);
            let total = owned.iter().find(had).map_or(0, |o| o.1);
            // Potions and wards say little about the game.
            if total > before && !late && item["consumable"] != true {
                details.purchases.push(Purchase {
                    time: now,
                    item: id as u32,
                    name: text(&item["displayName"]).into(),
                });
            }
        }
        self.owned = owned;
        if details.cs.last().is_none_or(|last| now - last[0] >= 30.0) {
            let cs = |p: Option<&Player>| p.map_or(0, |p| p.cs) as f64;
            let point = [now, cs(self.game.me()), cs(self.game.opponent())];
            self.game.details.cs.push(point);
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
/// happen, until `done`, adding to what is `known`. `started` is the video's
/// first instant.
pub fn watch(
    video: &Path,
    known: Game,
    started: Instant,
    bookmarks: &Mutex<Vec<f64>>,
    done: &AtomicBool,
) {
    let client = Client::new("127.0.0.1", 2999, Server::Game);
    let mut tracker = Tracker {
        game: known,
        ..Default::default()
    };
    let mut round = 0;
    while !done.load(Relaxed) {
        // Fails while the game loads and after it ends; just try again.
        let mut changed = client
            .as_ref()
            .is_ok_and(|c| matches!(poll(c, &mut tracker, started, round % 5 == 0), Ok(true)));
        changed |= tracker.game.add_bookmarks(bookmarks);
        if changed {
            _ = tracker.game.save(video);
        }
        round += 1;
        for _ in 0..10 {
            if !done.load(Relaxed) {
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
    if tracker.game.add_bookmarks(bookmarks) {
        _ = tracker.game.save(video);
    }
}

/// Returns whether anything changed.
fn poll(client: &Client, tracker: &mut Tracker, started: Instant, full: bool) -> Result<bool> {
    let before = started.elapsed().as_secs_f64();
    let stats = ask(client, "gamestats")?;
    let after = started.elapsed().as_secs_f64();
    let game_time = stats["gameTime"].as_f64().context("no game time")?;
    // Measured every time, so pauses do not shift later events.
    let offset = (before + after) / 2.0 - game_time;

    let events = ask(client, "eventdata")?;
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
    let active = ask(client, "activeplayername")?;
    tracker.set_players(&ask(client, "playerlist")?, text(&active));
    if tracker.me.is_none() {
        bail!("spectating or still loading");
    }
    (tracker.game.details.offset, tracker.game.details.seconds) = (offset, game_time);
    tracker.follow(game_time + offset);
    for event in fresh {
        tracker.add(event, offset);
        tracker.next_event = event["EventID"].as_u64().unwrap_or(0) + 1;
    }
    // A bookmark may have come before an event that is only known now.
    tracker.game.sort();
    Ok(tracker.game != old)
}

/// Asks the game on this computer.
fn ask(client: &Client, what: &str) -> Result<Value> {
    let body = client.get(&format!("/liveclientdata/{what}"), |_| ())?;
    Ok(serde_json::from_slice(&body)?)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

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
    fn bookmarks_go_with_the_events() {
        let mut t = tracker();
        let kill = json!({"EventName": "ChampionKill", "EventTime": 60.0, "KillerName": "Yo", "VictimName": "Rival"});
        t.add(&kill, 0.0);
        let times = Mutex::new(vec![30.0, 90.0]);
        assert!(t.game.add_bookmarks(&times));
        assert!(!t.game.add_bookmarks(&times));
        let marks =
            |g: &Game| -> Vec<(f64, Kind)> { g.marks.iter().map(|m| (m.time, m.kind)).collect() };
        assert_eq!(
            marks(&t.game),
            [
                (30.0, Kind::Bookmark),
                (60.0, Kind::Kill),
                (90.0, Kind::Bookmark)
            ]
        );
        assert_eq!(Game::parse(&t.game.to_json()), t.game);
        let piece = t.game.pieces(&[(20.0, 40.0), (50.0, 80.0)]);
        assert_eq!(marks(&piece), [(10.0, Kind::Bookmark), (30.0, Kind::Kill)]);
        assert_eq!(piece.champion, "Rumble");
    }

    /// Shaped like Riot's own sample of the API.
    #[test]
    fn follows_the_players() {
        let player = |name: &str, team: &str, raw: &str, cs: u32, items: Value| {
            json!({
                "riotId": format!("{name}#LAS"), "riotIdGameName": name, "team": team,
                "championName": raw, "rawChampionName": format!("game_character_displayname_{raw}"),
                "position": "MIDDLE", "level": 6, "items": items,
                "runes": {"keystone": {"displayName": "Electrocutar", "id": 8112}},
                "scores": {"kills": 1, "deaths": 2, "assists": 3, "creepScore": cs, "wardScore": 7.5},
                "summonerSpells": {
                    "summonerSpellOne": {"rawDisplayName": "GeneratedTip_SummonerSpell_SummonerFlash_DisplayName"},
                    "summonerSpellTwo": {"rawDisplayName": "GeneratedTip_SummonerSpell_SummonerDot_DisplayName"},
                },
            })
        };
        let item = |id: u32, name: &str, slot: u32, consumable: bool| json!({"itemID": id, "displayName": name, "count": 1, "slot": slot, "consumable": consumable});
        let ring = item(1056, "Anillo de Doran", 0, false);
        let potion = item(2003, "Poción", 1, true);
        let boots = item(1001, "Botas", 2, false);
        let mut t = Tracker::default();
        for (now, cs, items) in [
            (10.0, 0, json!([ring, potion])),
            (15.0, 4, json!([ring])),
            (50.0, 31, json!([boots, ring])),
        ] {
            let players = json!([
                player("Yo", "ORDER", "Ahri", cs, items),
                player("Rival", "CHAOS", "MonkeyKing", 2 * cs, json!([])),
            ]);
            t.set_players(&players, "Yo#LAS");
            t.follow(now);
        }
        let me = t.game.me().unwrap();
        assert_eq!(
            (me.picture.as_str(), me.vision, me.score),
            ("Ahri", 7, (1, 2, 3))
        );
        assert_eq!(me.spells, ["SummonerFlash", "SummonerDot"]);
        assert_eq!(me.items, [1056, 1001]);
        assert_eq!(t.game.opponent().unwrap().picture, "MonkeyKing");
        let bought = t.game.details.purchases.iter().map(|p| (p.time, p.item));
        assert_eq!(bought.collect::<Vec<_>>(), [(10.0, 1056), (50.0, 1001)]);
        assert_eq!(t.game.details.cs, [[10.0, 0.0, 0.0], [50.0, 31.0, 62.0]]);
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
