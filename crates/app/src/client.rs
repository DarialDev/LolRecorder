//! The League of Legends client on this computer: which queue a game is from
//! and, once it ends, its results.
//!
//! Riot does not promise that this keeps working, so everything here may be
//! missing and nothing else depends on it.

use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result};
use lolrec_engine::program_path;
use serde_json::Value;

use crate::game::{Game, text};
use crate::http::{Client, Server, Status};

/// What kinds of games to record.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Queue {
    Ranked,
    Normal,
    Aram,
    /// Custom games and the practice tool.
    Custom,
    Other,
}

pub const QUEUES: [(Queue, &str, &str); 5] = [
    (Queue::Ranked, "ranked", "Clasificatorias"),
    (Queue::Normal, "normal", "Normales"),
    (Queue::Aram, "aram", "ARAM"),
    (Queue::Custom, "custom", "Personalizadas"),
    (Queue::Other, "other", "Otras"),
];

/// How long to look for the results of a game.
const PATIENCE: Duration = Duration::from_secs(14 * 24 * 60 * 60);

pub struct Session {
    pub id: u64,
    pub queue: Queue,
    /// In the language of the client.
    pub name: String,
}

/// The client writes down how to reach it: `name:pid:port:password:protocol`.
fn connect(server: Server) -> Result<Client> {
    // `LOLREC_LOCKFILE` points to a stand-in, to try things out.
    let file = match std::env::var_os("LOLREC_LOCKFILE") {
        Some(file) => PathBuf::from(file),
        None => program_path("LeagueClient.exe")
            .context("the client is not open")?
            .with_file_name("lockfile"),
    };
    let lock = std::fs::read_to_string(file)?;
    let mut parts = lock.trim().split(':').skip(2);
    let port = parts.next().context("odd lockfile")?.parse()?;
    let password = parts.next().context("odd lockfile")?;
    Ok(Client::new("127.0.0.1", port, server)?.with_password("riot", password))
}

fn ask(client: &Client, path: &str) -> Result<Value> {
    Ok(serde_json::from_slice(&client.get(path, |_| ())?)?)
}

/// The game being played.
pub fn session() -> Result<Session> {
    let session = ask(&connect(Server::Game)?, "/lol-gameflow/v1/session")?;
    read_session(&session).context("no game in progress")
}

fn read_session(session: &Value) -> Option<Session> {
    let data = &session["gameData"];
    let queue = &data["queue"];
    let mode = text(&queue["gameMode"]);
    let mode = if mode.is_empty() {
        text(&session["map"]["gameMode"])
    } else {
        mode
    };
    let kind = if data["isCustomGame"] == true || mode == "PRACTICETOOL" {
        Queue::Custom
    } else if queue["isRanked"] == true && mode == "CLASSIC" {
        Queue::Ranked
    } else if queue["mapId"] == 12 {
        Queue::Aram
    } else if mode == "CLASSIC" {
        Queue::Normal
    } else {
        Queue::Other
    };
    let label = QUEUES.iter().find(|q| q.0 == kind).map_or("", |q| q.2);
    Some(Session {
        id: data["gameId"].as_u64()?,
        queue: kind,
        name: match text(&queue["description"]) {
            "" => label.into(),
            name => name.into(),
        },
    })
}

/// Adds the results of a game to what the videos in `folders` know about it.
/// The client takes a while to have them. Returns whether it did.
pub fn complete(id: u64, folders: &[PathBuf], tries: u32) -> bool {
    for left in (0..tries).rev() {
        let results = connect(Server::SlowGame).and_then(|client| {
            let results = ask(&client, &format!("/lol-match-history/v1/games/{id}"))?;
            let path = format!("/lol-match-history/v1/game-timelines/{id}");
            let timeline = match ask(&client, &path) {
                // Some modes have none.
                Err(e) if e.is::<Status>() => Value::Null,
                timeline => timeline?,
            };
            Ok((results, timeline))
        });
        if let Ok((results, timeline)) = results
            && results["gameId"] == id
        {
            for video in videos_of(id, folders) {
                _ = Game::update(&video, |game| add_results(game, &results, &timeline));
            }
            return true;
        }
        if left > 0 {
            thread::sleep(Duration::from_secs(10));
        }
    }
    false
}

/// Looks for the results that are still missing, if the client is open.
/// Returns whether there were any.
pub fn catch_up(folders: &[PathBuf]) -> bool {
    if connect(Server::Game).is_err() {
        return false;
    }
    let ids = incomplete(folders).into_iter().take(20);
    ids.filter(|id| complete(*id, folders, 1)).count() > 0
}

fn videos_of(id: u64, folders: &[PathBuf]) -> Vec<PathBuf> {
    let files = folders.iter().filter_map(|f| std::fs::read_dir(f).ok());
    files
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "mp4"))
        .filter(|path| Game::load(path).is_some_and(|g| g.details.id == id))
        .collect()
}

/// Recent games whose results never arrived, such as when the client was
/// closed. Newest first. Some never have any, so old ones are given up on.
fn incomplete(folders: &[PathBuf]) -> Vec<u64> {
    let files = folders.iter().filter_map(|f| std::fs::read_dir(f).ok());
    let mut ids: Vec<u64> = files
        .flatten()
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|e| e == "mp4"))
        .filter(|entry| {
            let written = entry.metadata().and_then(|m| m.modified());
            let age = written.map(|at| at.elapsed().unwrap_or_default());
            age.is_ok_and(|age| age < PATIENCE)
        })
        .filter_map(|entry| Some(Game::load(&entry.path())?.details))
        .filter(|details| details.id != 0 && !details.complete)
        .map(|details| details.id)
        .collect();
    ids.sort();
    ids.dedup();
    ids.reverse();
    ids
}

fn add_results(game: &mut Game, results: &Value, timeline: &Value) {
    let details = &mut game.details;
    let number = |v: &Value| v.as_u64().unwrap_or(0) as u32;
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    // Who is who: their number in this game, and the team they are on.
    let mut ours = Vec::new();
    let mut theirs = Vec::new();
    let identities = list(&results["participantIdentities"]);
    for participant in list(&results["participants"]) {
        let id = &participant["participantId"];
        let identity = identities.iter().find(|i| &i["participantId"] == id);
        let name = identity.map_or("", |i| text(&i["player"]["gameName"]));
        let known = details
            .players
            .iter()
            .position(|p| !name.is_empty() && p.name == name);
        let Some(index) = known else { continue };
        let stats = &participant["stats"];
        let player = &mut details.players[index];
        player.score = (
            number(&stats["kills"]),
            number(&stats["deaths"]),
            number(&stats["assists"]),
        );
        player.level = number(&stats["champLevel"]);
        player.cs = number(&stats["totalMinionsKilled"]) + number(&stats["neutralMinionsKilled"]);
        player.vision = number(&stats["visionScore"]);
        player.gold = number(&stats["goldEarned"]);
        player.damage = number(&stats["totalDamageDealtToChampions"]);
        let items = (0..7).map(|i| number(&stats[format!("item{i}")]));
        player.items = items.filter(|i| *i != 0).collect();
        let team = if player.ally { &mut ours } else { &mut theirs };
        team.push(id.to_string());
        if details.me == Some(index) {
            game.score = player.score;
            game.won = stats["win"].as_bool().or(game.won);
        }
    }
    if ours.is_empty() {
        return;
    }
    details.complete = true;
    if let Some(seconds) = results["gameDuration"].as_f64().filter(|s| *s > 0.0) {
        details.seconds = seconds;
    }
    let curve = |key: &str| -> Vec<[f64; 3]> {
        let frames = timeline["frames"].as_array().into_iter().flatten();
        let points = frames.map(|frame| {
            let total = |team: &[String]| -> f64 {
                let players = team.iter().map(|id| &frame["participantFrames"][id][key]);
                players.filter_map(Value::as_f64).sum()
            };
            let time = frame["timestamp"].as_f64().unwrap_or(0.0) / 1000.0;
            [time + details.offset, total(&ours), total(&theirs)]
        });
        points.collect()
    };
    if !details.part {
        let (gold, xp) = (curve("totalGold"), curve("xp"));
        (details.gold, details.xp) = (gold, xp);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::game::Player;

    #[test]
    fn tells_queues_apart() {
        let session = |queue: Value, custom: bool| {
            let data = json!({"gameId": 7, "isCustomGame": custom, "queue": queue});
            read_session(&json!({"gameData": data})).unwrap()
        };
        let solo = json!({"gameMode": "CLASSIC", "mapId": 11, "isRanked": true, "description": "Clasificatoria solo/dúo"});
        let ranked = session(solo.clone(), false);
        assert_eq!((ranked.id, ranked.queue), (7, Queue::Ranked));
        assert_eq!(ranked.name, "Clasificatoria solo/dúo");
        assert_eq!(session(solo, true).queue, Queue::Custom);
        for (mode, map, expected) in [
            ("CLASSIC", 11, Queue::Normal),
            ("ARAM", 12, Queue::Aram),
            ("CHERRY", 30, Queue::Other),
            ("TFT", 22, Queue::Other),
            ("PRACTICETOOL", 11, Queue::Custom),
        ] {
            let queue = json!({"gameMode": mode, "mapId": map});
            assert_eq!(session(queue, false).queue, expected, "{mode}");
        }
        assert!(read_session(&json!({"phase": "None"})).is_none());
    }

    #[test]
    fn adds_the_results() {
        let mut game = Game::default();
        let player = |name: &str, ally| Player {
            name: name.into(),
            ally,
            ..Default::default()
        };
        game.details.players = vec![player("Yo", true), player("Rival", false)];
        (game.details.me, game.details.offset) = (Some(0), -20.0);
        let results = json!({
            "gameId": 7, "gameDuration": 1800,
            "participantIdentities": [
                {"participantId": 1, "player": {"gameName": "Rival"}},
                {"participantId": 6, "player": {"gameName": "Yo"}},
            ],
            "participants": [
                {"participantId": 1, "teamId": 100, "stats": {"win": false, "goldEarned": 9000}},
                {"participantId": 6, "teamId": 200, "stats": {
                    "win": true, "kills": 5, "deaths": 1, "assists": 9, "champLevel": 16,
                    "totalMinionsKilled": 150, "neutralMinionsKilled": 12, "visionScore": 21,
                    "goldEarned": 12345, "totalDamageDealtToChampions": 23456,
                    "item0": 3157, "item1": 0, "item6": 3340,
                }},
            ],
        });
        let timeline = json!({"frames": [
            {"timestamp": 0, "participantFrames": {"1": {"totalGold": 500, "xp": 0}, "6": {"totalGold": 500, "xp": 0}}},
            {"timestamp": 60_000, "participantFrames": {"1": {"totalGold": 700, "xp": 90}, "6": {"totalGold": 900, "xp": 120}}},
        ]});
        add_results(&mut game, &results, &timeline);
        let me = game.me().unwrap();
        assert_eq!(
            (me.cs, me.vision, me.gold, me.damage),
            (162, 21, 12345, 23456)
        );
        assert_eq!(me.items, [3157, 3340]);
        assert_eq!((game.score, game.won), ((5, 1, 9), Some(true)));
        assert_eq!(
            game.details.gold,
            [[-20.0, 500.0, 500.0], [40.0, 900.0, 700.0]]
        );
        assert_eq!(game.details.xp[1], [40.0, 120.0, 90.0]);
        assert!(game.details.complete);
        // Someone else's game leaves everything as it was.
        let mut other = Game::default();
        add_results(&mut other, &results, &timeline);
        assert_eq!(other, Game::default());
    }
}
