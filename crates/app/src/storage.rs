//! Keeps recordings within the space the user allows.

use std::fs;
use std::path::{Path, PathBuf};

use crate::config::data_folder;

/// As Windows counts them.
pub const GB: u64 = 1 << 30;

#[derive(Clone, Debug, PartialEq)]
pub struct Saved {
    path: PathBuf,
    pub bytes: u64,
}

/// Whether we gave this name to a recording, as in `2026-12-28 18-05-33`.
/// Anything else in the folder, renamed recordings included, is not ours to
/// delete.
fn is_ours(stem: &str) -> bool {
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
            (ours && meta.is_file() && Some(path.as_path()) != skip).then_some(Saved {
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

/// How many of the oldest have to go. The newest always stays.
pub fn excess(saved: &[Saved], limit: u64) -> usize {
    let mut left = total(saved);
    let older = &saved[..saved.len().saturating_sub(1)];
    let enough = older.iter().position(|s| {
        let fits = left <= limit;
        left -= s.bytes;
        fits
    });
    enough.unwrap_or(older.len())
}

/// Deletes the oldest recordings until the rest fit, except `keep`. Returns
/// the names of the deleted ones. One that is being watched cannot be deleted
/// and waits for the next time.
pub fn trim(folder: &Path, limit: u64, keep: &Path) -> Vec<String> {
    let mut all = saved(folder, None);
    all.truncate(excess(&all, limit));
    all.retain(|s| s.path != keep && fs::remove_file(&s.path).is_ok());
    let names = all.iter().filter_map(|s| {
        _ = fs::remove_file(s.path.with_extension("json"));
        Some(s.path.file_stem()?.to_str()?.to_owned())
    });
    let names: Vec<String> = names.collect();
    forget_waves(&names);
    names
}

fn forget_waves(names: &[String]) {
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
        };
        bytes.iter().map(make).collect()
    }

    #[test]
    fn counts_the_oldest_that_do_not_fit() {
        let all = sizes(&[5, 3, 4]);
        for (limit, expected) in [(12, 0), (11, 1), (7, 1), (6, 2), (0, 2)] {
            assert_eq!(excess(&all, limit), expected, "limit {limit}");
        }
        assert_eq!(excess(&[], 0), 0);
        assert_eq!(excess(&sizes(&[9]), 1), 0);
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
        let newest = folder.join("2026-01-04 10-00-00.mp4");
        assert_eq!(total(&saved(&folder, None)), 40);
        assert_eq!(saved(&folder, Some(&newest)).len(), 3);
        assert!(trim(&folder, 40, &newest).is_empty());

        // The oldest is being watched.
        let watched = fs::OpenOptions::new();
        let watched = std::os::windows::fs::OpenOptionsExt::share_mode(&mut { watched }, 1)
            .read(true)
            .open(folder.join("2026-01-01 10-00-00.mp4"))
            .unwrap();
        assert_eq!(trim(&folder, 20, &newest), ["2026-01-02 10-00-00"]);
        assert!(folder.join("2026-01-01 10-00-00.json").exists());
        drop(watched);
        assert_eq!(trim(&folder, 20, &newest), ["2026-01-01 10-00-00"]);

        assert_eq!(trim(&folder, 0, &newest), ["2026-01-03 10-00-00"]);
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
