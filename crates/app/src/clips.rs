//! Clips: pieces of a recording saved as videos of their own.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use lolrec_engine::Source;

use crate::config::{Config, Play};
use crate::game::{Game, Kind, Mark};

/// Between the name of the game and the minute of the clip.
const MIDDLE: &str = " clip ";

/// Where the clips of the recordings in `folder` go.
pub fn folder(folder: &Path) -> PathBuf {
    folder.join("Clips")
}

/// Splits the name of a clip into its game's name and when it starts there,
/// as in `2026-12-28 18-05-33 clip 12-34`.
fn parts(name: &str) -> Option<(&str, u64)> {
    let (game, rest) = name.split_once(MIDDLE)?;
    // A second clip from the same moment has a number after it.
    let (minutes, seconds) = rest.split(' ').next()?.split_once('-')?;
    let (minutes, seconds): (u64, u64) = (minutes.parse().ok()?, seconds.parse().ok()?);
    Some((game, minutes.checked_mul(60)?.checked_add(seconds)?))
}

/// The moment of the game a clip shows, such as `12:34`.
pub fn minute(name: &str) -> Option<String> {
    let (_, seconds) = parts(name)?;
    Some(format!("{}:{:02}", seconds / 60, seconds % 60))
}

/// Name for a clip that starts `from` seconds into a video. A clip of a clip
/// still refers to the game.
fn name(video: &str, from: f64) -> String {
    let (game, before) = parts(video).unwrap_or((video, 0));
    let seconds = before + from.max(0.0) as u64;
    format!("{game}{MIDDLE}{:02}-{:02}", seconds / 60, seconds % 60)
}

/// Saves a piece of `video` in `folder`, along with its events.
pub fn save(video: &Path, folder: &Path, from: f64, to: f64) -> Result<PathBuf> {
    let stem = video.file_stem().context("no name")?.to_string_lossy();
    join(video, folder, &name(&stem, from), "", &[(from, to)])
}

/// Saves several pieces of `video` as a single clip.
pub fn montage(video: &Path, folder: &Path, pieces: &[(f64, f64)]) -> Result<PathBuf> {
    let stem = video.file_stem().context("no name")?.to_string_lossy();
    join(video, folder, &format!("{stem} resumen"), "Resumen", pieces)
}

fn join(
    video: &Path,
    folder: &Path,
    name: &str,
    title: &str,
    pieces: &[(f64, f64)],
) -> Result<PathBuf> {
    let source = Source::open(video)?;
    std::fs::create_dir_all(folder)?;
    let path = free(folder, name, "mp4").context("no free name")?;
    // Appears in the list only when it is complete.
    let unfinished = path.with_extension("part");
    let cut = source.cut(pieces, &unfinished)?;
    if let Some(game) = Game::load(video) {
        let mut game = game.pieces(&cut);
        game.title = title.into();
        _ = game.save(&path);
    }
    if let Err(e) = std::fs::rename(&unfinished, &path) {
        _ = std::fs::remove_file(&unfinished);
        _ = std::fs::remove_file(path.with_extension("json"));
        return Err(e.into());
    }
    Ok(path)
}

/// Copies to share, next to the clips.
pub fn shared(recordings: &Path) -> PathBuf {
    recordings.join("Compartir")
}

/// Deletes what was left halfway when the program closed.
pub fn clean_up(recordings: &Path) {
    for folder in [folder(recordings), shared(recordings)] {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            let name = path.file_stem().unwrap_or_default().to_string_lossy();
            let ours = name.get(..19).is_some_and(crate::storage::is_ours);
            if ours && path.extension().is_some_and(|e| e == "part") {
                _ = std::fs::remove_file(path);
            }
        }
    }
}

/// A path in `folder` that nothing has yet.
pub fn free(folder: &Path, name: &str, extension: &str) -> Option<PathBuf> {
    let path = |n: u32| match n {
        1 => folder.join(format!("{name}.{extension}")),
        n => folder.join(format!("{name} ({n}).{extension}")),
    };
    (1..1000).map(path).find(|p| !p.exists())
}

/// Seconds to show before and after a play.
const AROUND: (f64, f64) = (10.0, 5.0);
/// Bookmarks are made once the play is over.
const AROUND_BOOKMARK: (f64, f64) = (20.0, 5.0);

/// When each run of kills starts and ends, if it reaches `least` kills. The
/// game decides which kills go together: the last ones may be 30 s apart.
fn runs(game: &Game, least: u32) -> Vec<(f64, f64)> {
    let mut runs: Vec<(f64, f64, u32)> = Vec::new();
    for kill in game.marks.iter().filter(|m| m.kind == Kind::Kill) {
        let streak = kill.streak.max(1);
        match runs.last_mut() {
            Some((_, end, last)) if streak > *last => (*end, *last) = (kill.time, streak),
            _ => runs.push((kill.time, kill.time, streak)),
        }
    }
    runs.retain(|r| r.2 >= least);
    runs.into_iter().map(|r| (r.0, r.1)).collect()
}

/// The pieces of a game worth a clip: the chosen plays, the bookmarks and
/// whatever the user `asked` for. Those that touch become one.
pub fn highlights(game: &Game, config: &Config, asked: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let plays = &config.plays;
    let around = |m: &Mark| {
        let (before, after) = match m.kind {
            Kind::Bookmark => AROUND_BOOKMARK,
            // Taken together, below.
            Kind::Kill => return None,
            // The enemy's objectives are not worth keeping.
            kind if Play::of(kind).is_some_and(|p| plays.contains(&p))
                && (m.ally || kind == Kind::Death) =>
            {
                AROUND
            }
            _ => return None,
        };
        Some(((m.time - before).max(0.0), m.time + after))
    };
    let mut all: Vec<(f64, f64)> = game.marks.iter().filter_map(around).collect();
    if plays.contains(&Play::Kills) {
        let runs = runs(game, config.min_kills).into_iter();
        all.extend(runs.map(|(from, to)| ((from - AROUND.0).max(0.0), to + AROUND.1)));
    }
    all.extend(asked);
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut merged: Vec<(f64, f64)> = Vec::new();
    for (from, to) in all {
        match merged.last_mut() {
            Some(last) if from <= last.1 => last.1 = last.1.max(to),
            _ => merged.push((from, to)),
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_say_the_moment() {
        let game = "2026-12-28 18-05-33";
        let clip = name(game, 754.9);
        assert_eq!(clip, "2026-12-28 18-05-33 clip 12-34");
        assert_eq!(minute(&clip).unwrap(), "12:34");
        assert_eq!(minute(&format!("{clip} (2)")).unwrap(), "12:34");
        assert_eq!(name(&clip, 30.0), "2026-12-28 18-05-33 clip 13-04");
        assert_eq!(minute(&name(game, 3725.0)).unwrap(), "62:05");
        assert_eq!(minute(game), None);
        assert_eq!(minute("mi clip favorito"), None);
    }

    #[test]
    fn cleans_up_only_its_own_leftovers() {
        let base = std::env::temp_dir().join(format!("lolrec-parts-{}", std::process::id()));
        std::fs::create_dir_all(folder(&base)).unwrap();
        let file = |name: &str| folder(&base).join(name);
        let kept = [
            "2026-12-28 18-05-33 clip 12-34.mp4",
            "descarga.part",
            "canción larguísima de ñu.part",
        ];
        for name in kept {
            std::fs::write(file(name), "x").unwrap();
        }
        std::fs::write(file("2026-12-28 18-05-33 clip 12-34.part"), "x").unwrap();
        clean_up(&base);
        assert!(kept.iter().all(|name| file(name).exists()));
        assert_eq!(std::fs::read_dir(folder(&base)).unwrap().count(), 3);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn picks_the_plays_worth_a_clip() {
        let mark = |time, kind, ally| Mark {
            time,
            kind,
            ally,
            detail: String::new(),
            streak: 0,
        };
        let game = Game {
            marks: vec![
                mark(4.0, Kind::Kill, true),
                mark(100.0, Kind::Kill, true),
                mark(110.0, Kind::Kill, true),
                mark(200.0, Kind::Death, true),
                mark(300.0, Kind::Baron, false),
                mark(400.0, Kind::Baron, true),
                mark(500.0, Kind::Bookmark, true),
            ],
            ..Default::default()
        };
        let config = Config::default();
        let found = highlights(&game, &config, &[(410.0, 440.0), (380.0, 385.0)]);
        let expected = [(0.0, 9.0), (90.0, 115.0), (380.0, 385.0), (390.0, 405.0)];
        assert_eq!(found[..4], expected);
        assert_eq!(found[4..], [(410.0, 440.0), (480.0, 505.0)]);
        assert!(highlights(&Game::default(), &config, &[]).is_empty());
    }

    #[test]
    fn asks_for_enough_kills_in_a_row() {
        let kill = |(time, streak)| Mark {
            time,
            kind: Kind::Kill,
            ally: true,
            detail: String::new(),
            streak,
        };
        // One alone, a double, and a pentakill whose last kill took a while.
        let kills = [
            (50.0, 1),
            (100.0, 1),
            (108.0, 2),
            (200.0, 1),
            (209.0, 2),
            (218.0, 3),
            (227.0, 4),
            (255.0, 5),
        ];
        let mut game = Game {
            marks: kills.map(kill).to_vec(),
            ..Default::default()
        };
        let found = |game: &Game, min_kills| {
            let config = Config {
                min_kills,
                ..Default::default()
            };
            highlights(game, &config, &[])
        };
        let (one, double, penta) = ((40.0, 55.0), (90.0, 113.0), (190.0, 260.0));
        assert_eq!(found(&game, 1), [one, double, penta]);
        assert_eq!(found(&game, 2), [double, penta]);
        assert_eq!(found(&game, 3), [penta]);
        assert_eq!(found(&game, 5), [penta]);
        game.marks.pop();
        assert_eq!(found(&game, 4), [(190.0, 232.0)]);
        assert!(found(&game, 5).is_empty());
    }
}
