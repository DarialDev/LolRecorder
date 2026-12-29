//! What changed in each version, from `CHANGELOG.md`.

use crate::update::Version;

const TEXT: &str = include_str!("../../../CHANGELOG.md");

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub version: String,
    pub lines: Vec<String>,
}

fn parse(text: &str) -> Vec<Entry> {
    let mut entries: Vec<Entry> = Vec::new();
    for line in text.lines() {
        if let Some(version) = line.strip_prefix("## ") {
            entries.push(Entry {
                version: version.trim().to_owned(),
                lines: Vec::new(),
            });
        } else if let (Some(line), Some(entry)) = (line.strip_prefix("- "), entries.last_mut()) {
            entry.lines.push(line.trim().to_owned());
        }
    }
    entries
}

/// The points in a release's notes, written like an entry of the changelog.
pub fn points(notes: &str) -> Vec<String> {
    let points = notes.lines().filter_map(|l| l.strip_prefix("- "));
    points
        .take(20)
        .map(|l| l.trim().chars().take(300).collect())
        .collect()
}

pub fn of(version: &str) -> Option<Entry> {
    parse(TEXT).into_iter().find(|e| e.version == version)
}

/// Everything newer than `version`, newest first.
pub fn since(version: &str) -> Vec<Entry> {
    let last = Version::parse(version);
    let mut entries = parse(TEXT);
    entries.retain(|e| Version::parse(&e.version) > last && !e.lines.is_empty());
    entries
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::CURRENT;

    #[test]
    fn describes_this_version() {
        assert!(of(CURRENT).is_some_and(|e| !e.lines.is_empty()));
        assert!(
            parse(TEXT)
                .iter()
                .all(|e| Version::parse(&e.version).is_some())
        );
        assert!(since(CURRENT).is_empty());
        assert_eq!(since("0.0.1").len(), parse(TEXT).len());
        assert_eq!(since("0.1.0").last().unwrap().version, "0.1.1");
    }

    #[test]
    fn reads_release_notes() {
        let notes = "Hola\r\n- Uno\r\n- Dos \r\n\r\n**Full Changelog**: x";
        assert_eq!(points(notes), ["Uno", "Dos"]);
    }
}
