//! Keeps recordings within the space the user allows.

use std::fs;
use std::path::{Path, PathBuf};

use crate::config::data_folder;
use crate::game::Game;
use crate::library::Moment;

/// As Windows counts them.
pub const GB: u64 = 1 << 30;

#[derive(Clone, Debug, PartialEq)]
pub struct Saved {
    path: PathBuf,
    pub bytes: u64,
    /// Stays until the user deletes it.
    favorite: bool,
}

/// Whether we gave this name to a recording, as in `2026-12-28 18-05-33`.
/// Anything else in the folder, renamed recordings included, is not ours to
/// delete.
pub fn is_ours(stem: &str) -> bool {
    let shape = b"0000-00-00 00-00-00";
    stem.len() == shape.len()
        && stem.bytes().zip(shape).all(|(c, s)| match s {
            b'0' => c.is_ascii_digit(),
            _ => c == *s,
        })
}

/// Our recordings, oldest first.
pub fn saved(folder: &Path, skip: Option<&Path>) -> Vec<Saved> {
    let mut found: Vec<Saved> = fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let ours = path.extension()? == "mp4" && is_ours(path.file_stem()?.to_str()?);
            let meta = entry.metadata().ok()?;
            (ours && meta.is_file() && Some(path.as_path()) != skip).then(|| Saved {
                // Better safe than sorry when it cannot be read.
                favorite: Game::read(&path).map_or(true, |g| g.is_some_and(|g| g.favorite)),
                path,
                bytes: meta.len(),
            })
        })
        .collect();
    found.sort_by(|a, b| a.path.cmp(&b.path));
    found
}

pub fn total(saved: &[Saved]) -> u64 {
    saved.iter().map(|s| s.bytes).sum()
}

/// Which of the oldest have to go. The newest always stays.
pub fn excess(saved: &[Saved], limit: u64) -> Vec<usize> {
    let mut left = total(saved);
    let older = &saved[..saved.len().saturating_sub(1)];
    let mut gone = Vec::new();
    for (i, s) in older.iter().enumerate().filter(|(_, s)| !s.favorite) {
        if left <= limit {
            break;
        }
        left -= s.bytes;
        gone.push(i);
    }
    gone
}

/// Deletes the oldest recordings until the rest fit in `limit`, and those from
/// more than `days` ago, except `keep`. Returns the names of the deleted ones.
/// One that is being watched cannot be deleted and waits for the next time.
pub fn trim(folder: &Path, limit: Option<u64>, days: Option<u32>, keep: &Path) -> Vec<String> {
    let all = saved(folder, None);
    let excess = limit.map_or(Vec::new(), |limit| excess(&all, limit));
    let today = Moment::now();
    let old = |s: &Saved| {
        let start = s
            .path
            .file_stem()
            .and_then(|n| n.to_str())
            .and_then(Moment::from_name);
        let age = start.map_or(0, |start| start.days_until(&today));
        !s.favorite && days.is_some_and(|days| age > days as i64)
    };
    let gone = all.iter().enumerate().filter(|(i, s)| {
        s.path != keep && (excess.contains(i) || old(s)) && remove(&s.path).is_ok()
    });
    gone.filter_map(|(_, s)| Some(s.path.file_stem()?.to_str()?.to_owned()))
        .collect()
}

/// Deletes a video and what was saved about it.
pub fn remove(video: &Path) -> std::io::Result<()> {
    fs::remove_file(video)?;
    _ = fs::remove_file(video.with_extension("json"));
    if let Some(name) = video.file_stem() {
        forget_waves(&[name.to_string_lossy().into_owned()]);
    }
    Ok(())
}

pub fn forget_waves(names: &[String]) {
    let Some(waves) = data_folder().and_then(|f| fs::read_dir(f.join("waves")).ok()) else {
        return;
    };
    for wave in waves.flatten() {
        let file = wave.file_name();
        let file = file.to_string_lossy();
        if names.iter().any(|n| file.starts_with(&format!("{n}-"))) {
            _ = fs::remove_file(wave.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sizes(bytes: &[u64]) -> Vec<Saved> {
        let make = |b: &u64| Saved {
            path: PathBuf::new(),
            bytes: *b,
            favorite: false,
        };
        bytes.iter().map(make).collect()
    }

    #[test]
    fn counts_the_oldest_that_do_not_fit() {
        let mut all = sizes(&[5, 3, 4]);
        for (limit, expected) in [(12, 0), (11, 1), (7, 1), (6, 2), (0, 2)] {
            assert_eq!(excess(&all, limit).len(), expected, "limit {limit}");
        }
        assert!(excess(&[], 0).is_empty());
        assert!(excess(&sizes(&[9]), 1).is_empty());
        all[0].favorite = true;
        assert_eq!(excess(&all, 11), [1]);
    }

    #[test]
    fn deletes_only_our_oldest_recordings() {
        let folder = std::env::temp_dir().join(format!("lolrec-trim-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let write = |name: &str| fs::write(folder.join(name), [0; 10]).unwrap();
        for name in [
            "2026-01-01 10-00-00.mp4",
            "2026-01-01 10-00-00.json",
            "2026-01-02 10-00-00.mp4",
            "2026-01-03 10-00-00.mp4",
            "2026-01-04 10-00-00.mp4",
            // Not ours, older than everything.
            "01-01-2025-10-00.mp4",
            "2025-01-01 10-00-00 pentakill.mp4",
            "2025-01-01 10-00-00.mkv",
            "vacaciones.mp4",
        ] {
            write(name);
        }
        fs::write(folder.join("2026-01-01 10-00-00.json"), "{}").unwrap();
        let newest = folder.join("2026-01-04 10-00-00.mp4");
        assert_eq!(total(&saved(&folder, None)), 40);
        assert_eq!(saved(&folder, Some(&newest)).len(), 3);
        assert!(trim(&folder, Some(40), None, &newest).is_empty());

        // The oldest is being watched.
        let watched = fs::OpenOptions::new();
        let watched = std::os::windows::fs::OpenOptionsExt::share_mode(&mut { watched }, 1)
            .read(true)
            .open(folder.join("2026-01-01 10-00-00.mp4"))
            .unwrap();
        assert_eq!(
            trim(&folder, Some(20), None, &newest),
            ["2026-01-02 10-00-00"]
        );
        assert!(folder.join("2026-01-01 10-00-00.json").exists());
        drop(watched);
        assert_eq!(
            trim(&folder, Some(20), None, &newest),
            ["2026-01-01 10-00-00"]
        );

        assert_eq!(
            trim(&folder, Some(0), None, &newest),
            ["2026-01-03 10-00-00"]
        );
        // By age: everything here is from long ago, but one is a favourite.
        write("2020-01-05 10-00-00.mp4");
        write("2020-01-06 10-00-00.mp4");
        Game::update(&folder.join("2020-01-05 10-00-00.mp4"), |g| {
            g.favorite = true
        })
        .unwrap();
        assert!(trim(&folder, None, None, &newest).is_empty());
        assert_eq!(
            trim(&folder, Some(0), Some(7), &newest),
            ["2020-01-06 10-00-00"]
        );
        remove(&folder.join("2020-01-05 10-00-00.mp4")).unwrap();
        // Nobody knows whether this one is, so it stays, and so does its file.
        let odd = folder.join("2020-01-07 10-00-00.mp4");
        write("2020-01-07 10-00-00.mp4");
        fs::write(odd.with_extension("json"), "{\"favorite\": tr").unwrap();
        assert!(trim(&folder, Some(0), Some(7), &newest).is_empty());
        assert!(Game::update(&odd, |g| g.favorite = false).is_err());
        assert!(
            fs::read_to_string(odd.with_extension("json"))
                .unwrap()
                .ends_with("tr")
        );
        remove(&odd).unwrap();

        let mut left: Vec<_> = fs::read_dir(&folder)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(
            left,
            [
                "01-01-2025-10-00.mp4",
                "2025-01-01 10-00-00 pentakill.mp4",
                "2025-01-01 10-00-00.mkv",
                "2026-01-04 10-00-00.mp4",
                "vacaciones.mp4",
            ]
        );
        fs::remove_dir_all(&folder).unwrap();
    }
}
