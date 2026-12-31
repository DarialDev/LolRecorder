//! Cuts pieces out of an MP4 without encoding them again.
//!
//! The samples are copied as they are, so a piece starts at a keyframe. Sound
//! is lined up with the first through an edit list, and with the others to
//! within half a packet, about 10 ms.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};

use crate::mp4::{
    Chunk, MATRIX, MOVIE_TIMESCALE, Sample, boxed, file_type, full, sample_tables, u16s, u32s,
};

/// Nothing we can read has an index larger than this.
const LARGEST_INDEX: u64 = 256 << 20;
/// Bytes after which reading takes another go.
const LARGEST_READ: u64 = 32 << 20;
/// Seconds of each track stored together.
const INTERLEAVE: f64 = 0.5;

#[derive(Clone, Copy)]
struct Packet {
    offset: u64,
    size: u32,
    /// When it is decoded, and how much later it is shown.
    time: i64,
    shift: i32,
    duration: u32,
    key: bool,
}

struct Track {
    video: bool,
    timescale: u32,
    /// Boxes that are copied as they are, or nearly.
    header: Vec<u8>,
    handler: Vec<u8>,
    information: Vec<u8>,
    description: Vec<u8>,
    /// Media time shown at the very start of the file.
    zero: i64,
    packets: Vec<Packet>,
}

impl Track {
    /// Seconds into the video at which a packet is shown.
    fn shown(&self, p: &Packet) -> f64 {
        (p.time + p.shift as i64 - self.zero) as f64 / self.timescale as f64
    }
}

/// A finished video to cut from.
pub struct Source {
    file: File,
    tracks: Vec<Track>,
}

/// What a clip takes from one track.
struct Part<'a> {
    track: &'a Track,
    /// Their times start at zero and leave no gaps.
    packets: Vec<Packet>,
    /// Seconds without anything at the start.
    delay: f64,
    /// Media time to skip at the start.
    skip: i64,
    chunks: Vec<Chunk>,
}

impl Source {
    pub fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path)?;
        let index = read_index(&mut file)?;
        let mut movie_timescale = MOVIE_TIMESCALE;
        let mut tracks: Vec<Track> = Vec::new();
        for (kind, _, body) in boxes(&index)? {
            match &kind {
                b"mvhd" => {
                    let at = if byte(body, 0)? == 1 { 20 } else { 12 };
                    movie_timescale = number(body, at)?.max(1);
                }
                b"mvex" => bail!("the recording was never completed"),
                b"trak" => {
                    let track = read_track(body, movie_timescale)?;
                    // One picture and all of the sound.
                    tracks.extend(
                        track.filter(|t| !t.video || tracks.iter().all(|other| !other.video)),
                    );
                }
                _ => {}
            }
        }
        ensure!(tracks.iter().any(|t| t.video), "no video track");
        let length = file.metadata()?.len();
        let inside = |p: &Packet| {
            let end = p.offset.checked_add(p.size as u64);
            end.is_some_and(|end| end <= length)
        };
        let mut packets = tracks.iter().flat_map(|t| &t.packets);
        ensure!(packets.all(inside), "damaged index");
        Ok(Self { file, tracks })
    }

    fn video(&self) -> &Track {
        self.tracks.iter().find(|t| t.video).unwrap()
    }

    /// The times at which a clip can start, in order.
    pub fn starts(&self) -> Vec<f64> {
        let video = self.video();
        let keys = video.packets.iter().filter(|p| p.key);
        keys.map(|p| video.shown(p).max(0.0)).collect()
    }

    /// The last possible start up to `time`.
    fn start_before(&self, time: f64) -> f64 {
        let video = self.video();
        let keys = video.packets.iter().filter(|p| p.key);
        keys.map(|p| video.shown(p))
            // Times may come from the player, which rounds them.
            .take_while(|t| *t <= time + 0.001)
            .last()
            .unwrap_or(0.0)
    }

    /// Writes the pieces between pairs of times, in seconds, one after the
    /// other to a new file. Returns them as they really are: each starts at
    /// the last possible point.
    pub fn cut(&self, pieces: &[(f64, f64)], output: &Path) -> Result<Vec<(f64, f64)>> {
        let mut real: Vec<(f64, f64)> = Vec::new();
        for (from, to) in pieces {
            let from = self.start_before(*from);
            match real.last_mut() {
                // It would repeat the end of the one before.
                Some(last) if from < last.1 => last.1 = last.1.max(*to),
                _ => real.push((from, *to)),
            }
        }
        let video = select_video(self.video(), &mut real);
        ensure!(!video.packets.is_empty(), "nothing to cut");
        let length: f64 = real.iter().map(|(from, to)| to - from).sum();
        let mut parts = vec![video];
        let sound = self.tracks.iter().filter(|t| !t.video);
        parts.extend(sound.filter_map(|t| select_sound(t, &real)));

        let mut offset = 0;
        let mut next = vec![0; parts.len()];
        for (i, count) in layout(&parts) {
            let part = &mut parts[i];
            part.chunks.push(Chunk {
                offset,
                samples: count as u32,
            });
            let packets = &part.packets[next[i]..next[i] + count];
            offset += packets.iter().map(|p| p.size as u64).sum::<u64>();
            next[i] += count;
        }

        // The index goes first, so that the clip plays while it downloads.
        let mut head = Vec::new();
        file_type(&mut head);
        let start = head.len();
        write_index(&mut head, &parts, length);
        let base = head.len() as u64 + 16;
        for chunk in parts.iter_mut().flat_map(|p| &mut p.chunks) {
            chunk.offset += base;
        }
        head.truncate(start);
        write_index(&mut head, &parts, length);
        u32s(&mut head, &[1]);
        head.extend(b"mdat");
        head.extend((offset + 16).to_be_bytes());

        let mut out = File::create(output)?;
        let written = out
            .write_all(&head)
            .map_err(anyhow::Error::from)
            .and_then(|()| self.copy(&parts, &mut out));
        if written.is_err() {
            drop(out);
            _ = std::fs::remove_file(output);
        }
        written.map(|()| real)
    }

    /// Copies the samples in the order given by `layout`.
    fn copy(&self, parts: &[Part], out: &mut File) -> Result<()> {
        let mut next = vec![0; parts.len()];
        let mut data = Vec::new();
        for (part, count) in layout(parts) {
            let first = next[part];
            next[part] += count;
            let mut packets = parts[part].packets[first..first + count].iter().peekable();
            while let Some(packet) = packets.next() {
                // Read in one go what is stored in one piece.
                let mut size = packet.size as u64;
                while let Some(p) =
                    packets.next_if(|p| p.offset == packet.offset + size && size < LARGEST_READ)
                {
                    size += p.size as u64;
                }
                data.resize(size as usize, 0);
                let mut file = &self.file;
                file.seek(SeekFrom::Start(packet.offset))?;
                file.read_exact(&mut data)?;
                out.write_all(&data)?;
            }
        }
        // The original may be deleted right after this.
        out.sync_all()?;
        Ok(())
    }
}

/// The pictures of every piece. Pieces end up as long as their pictures.
fn select_video<'a>(track: &'a Track, pieces: &mut Vec<(f64, f64)>) -> Part<'a> {
    let mut packets: Vec<Packet> = Vec::new();
    let mut time = 0;
    pieces.retain_mut(|(from, to)| {
        let start = |p: &Packet| p.key && track.shown(p) >= *from - 1e-6;
        let first = track.packets.iter().position(start);
        let last = track.packets.iter().rposition(|p| track.shown(p) < *to);
        let (Some(first), Some(last)) = (first, last) else {
            return false;
        };
        let piece = track.packets.get(first..=last).unwrap_or_default();
        let before = time;
        for packet in piece {
            packets.push(Packet { time, ..*packet });
            time += packet.duration as i64;
        }
        *to = to.min(*from + (time - before) as f64 / track.timescale as f64);
        time > before
    });
    Part {
        track,
        delay: 0.0,
        skip: packets.first().map_or(0, |p| p.shift.max(0) as i64),
        packets,
        chunks: Vec::new(),
    }
}

/// `None` when there is no sound in any piece.
fn select_sound<'a>(track: &'a Track, pieces: &[(f64, f64)]) -> Option<Part<'a>> {
    let seconds = |time: i64| time as f64 / track.timescale as f64;
    let ends = |p: &Packet| track.shown(p) + seconds(p.duration as i64);
    let (from, to) = *pieces.first()?;
    // The packet before is needed to decode the first cleanly.
    let first = track.packets.iter().position(|p| ends(p) > from)?;
    let first = first.saturating_sub(1);
    let ahead = from - track.shown(&track.packets[first]);
    let (delay, skip) = ((-ahead).max(0.0), ahead.max(0.0));

    let mut packets: Vec<Packet> = Vec::new();
    let mut time = 0;
    let mut add = |all: &[Packet], until: f64| {
        for packet in all {
            // Where it would be heard in the clip.
            if seconds(time) - skip + delay >= until {
                break;
            }
            packets.push(Packet { time, ..*packet });
            time += packet.duration as i64;
        }
        seconds(time) - skip + delay
    };
    let mut length = to - from;
    let mut heard = add(&track.packets[first..], length);
    for (from, to) in &pieces[1..] {
        // What is left over from the piece before is made up for here.
        let next = from + heard - length;
        let half = |p: &Packet| track.shown(p) + seconds(p.duration as i64) / 2.0;
        let at = track.packets.partition_point(|p| half(p) < next);
        length += to - from;
        heard = add(&track.packets[at..], length);
    }
    (!packets.is_empty()).then_some(Part {
        track,
        packets,
        delay,
        skip: (skip * track.timescale as f64).round() as i64,
        chunks: Vec::new(),
    })
}

/// How the samples are interleaved: which part, and how many of its samples.
fn layout(parts: &[Part]) -> Vec<(usize, usize)> {
    let mut next = vec![0; parts.len()];
    let mut order = Vec::new();
    let time = |part: &Part, p: &Packet| p.time as f64 / part.track.timescale as f64 + part.delay;
    let mut until = INTERLEAVE;
    loop {
        let waiting = parts.iter().zip(&next);
        let times = waiting.filter_map(|(part, n)| Some(time(part, part.packets.get(*n)?)));
        let Some(first) = times.min_by(f64::total_cmp) else {
            return order;
        };
        // Skips ahead when nothing happens for a while.
        if first >= until {
            until = (first + INTERLEAVE).max(first.next_up());
        }
        for (i, part) in parts.iter().enumerate() {
            let early = |p: &&Packet| time(part, p) < until;
            let count = part.packets[next[i]..].iter().take_while(early).count();
            if count > 0 {
                order.push((i, count));
                next[i] += count;
            }
        }
        until += INTERLEAVE;
    }
}

fn write_index(out: &mut Vec<u8>, parts: &[Part], length: f64) {
    let movie = |seconds: f64| (seconds * MOVIE_TIMESCALE as f64).round() as u64;
    boxed(out, b"moov", |b| {
        full(b, b"mvhd", 1, 0, |b| {
            b.extend([0; 16]);
            u32s(b, &[MOVIE_TIMESCALE]);
            b.extend(movie(length).to_be_bytes());
            u32s(b, &[0x10000, 0x0100_0000, 0, 0]);
            u32s(b, &MATRIX);
            u32s(b, &[0; 6]);
            u32s(b, &[parts.len() as u32 + 1]);
        });
        for (id, part) in (1..).zip(parts) {
            let track = part.track;
            let samples: Vec<Sample> = part
                .packets
                .iter()
                .map(|p| Sample {
                    size: p.size,
                    duration: p.duration,
                    key: p.key,
                })
                .collect();
            let duration: u64 = samples.iter().map(|s| s.duration as u64).sum();
            let playable = (duration as i64 - part.skip).max(0) as f64 / track.timescale as f64;
            let shown = movie(playable.min(length - part.delay));
            boxed(b, b"trak", |b| {
                b.extend(track_header(&track.header, id, movie(part.delay) + shown));
                boxed(b, b"edts", |b| {
                    full(b, b"elst", 1, 0, |b| {
                        let delayed = part.delay > 0.0;
                        u32s(b, &[1 + delayed as u32]);
                        if delayed {
                            b.extend(movie(part.delay).to_be_bytes());
                            b.extend((-1i64).to_be_bytes());
                            u16s(b, &[1, 0]);
                        }
                        b.extend(shown.to_be_bytes());
                        b.extend(part.skip.to_be_bytes());
                        u16s(b, &[1, 0]);
                    });
                });
                boxed(b, b"mdia", |b| {
                    full(b, b"mdhd", 1, 0, |b| {
                        b.extend([0; 16]);
                        u32s(b, &[track.timescale]);
                        b.extend(duration.to_be_bytes());
                        u16s(b, &[0x55c4, 0]); // language: und
                    });
                    b.extend(&track.handler);
                    boxed(b, b"minf", |b| {
                        b.extend(&track.information);
                        boxed(b, b"stbl", |b| {
                            b.extend(&track.description);
                            sample_tables(b, &samples, &part.chunks, track.video);
                            if part.packets.iter().any(|p| p.shift != 0) {
                                full(b, b"ctts", 1, 0, |b| {
                                    u32s(b, &[part.packets.len() as u32]);
                                    for p in &part.packets {
                                        u32s(b, &[1, p.shift as u32]);
                                    }
                                });
                            }
                        });
                    });
                });
            });
        }
    });
}

/// The original `tkhd`, with its picture size, for a new number and duration.
fn track_header(original: &[u8], id: u32, duration: u64) -> Vec<u8> {
    let mut header = original.to_vec();
    if original[8] == 1 {
        header[28..32].copy_from_slice(&id.to_be_bytes());
        header[36..44].copy_from_slice(&duration.to_be_bytes());
    } else {
        header[20..24].copy_from_slice(&id.to_be_bytes());
        header[28..32].copy_from_slice(&(duration as u32).to_be_bytes());
    }
    header
}

// ---- Reading ----

/// The contents of `moov`.
fn read_index(file: &mut File) -> Result<Vec<u8>> {
    let end = file.seek(SeekFrom::End(0))?;
    let mut at = 0;
    while at + 8 <= end {
        let mut header = [0; 16];
        file.seek(SeekFrom::Start(at))?;
        file.read_exact(&mut header[..8])?;
        let mut size = u32::from_be_bytes(header[..4].try_into()?) as u64;
        let mut inside = 8;
        if size == 1 {
            file.read_exact(&mut header[8..])?;
            size = u64::from_be_bytes(header[8..].try_into()?);
            inside = 16;
        } else if size == 0 {
            size = end - at;
        }
        ensure!(size >= inside && size <= end - at, "damaged file");
        if &header[4..8] == b"moov" {
            ensure!(size <= LARGEST_INDEX, "the index is too large");
            let mut index = vec![0; (size - inside) as usize];
            file.read_exact(&mut index)?;
            return Ok(index);
        }
        at += size;
    }
    bail!("the file has no index")
}

type Atom<'a> = ([u8; 4], &'a [u8], &'a [u8]);

/// The boxes in a row: name, everything, and only what is inside.
fn boxes(mut data: &[u8]) -> Result<Vec<Atom<'_>>> {
    let mut found = Vec::new();
    while data.len() >= 8 {
        let size = match number(data, 0)? as usize {
            0 => data.len(),
            size => size,
        };
        ensure!(size >= 8 && size <= data.len(), "damaged index");
        found.push((data[4..8].try_into()?, &data[..size], &data[8..size]));
        data = &data[size..];
    }
    Ok(found)
}

fn find<'a>(boxes: &[Atom<'a>], kind: &[u8; 4]) -> Option<Atom<'a>> {
    boxes.iter().find(|b| &b.0 == kind).copied()
}

fn byte(data: &[u8], at: usize) -> Result<u8> {
    data.get(at).copied().context("damaged index")
}

fn number(data: &[u8], at: usize) -> Result<u32> {
    let bytes = data.get(at..at + 4).context("damaged index")?;
    Ok(u32::from_be_bytes(bytes.try_into()?))
}

fn long(data: &[u8], at: usize) -> Result<u64> {
    Ok((number(data, at)? as u64) << 32 | number(data, at + 4)? as u64)
}

/// The rows of a table with this many numbers in each, after its count.
fn rows<const N: usize>(body: &[u8]) -> Result<Vec<[u32; N]>> {
    let count = number(body, 4)? as usize;
    let table = body.get(8..).unwrap_or_default();
    ensure!(count <= table.len() / (4 * N), "damaged index");
    (0..count)
        .map(|row| {
            let mut values = [0; N];
            for (column, value) in values.iter_mut().enumerate() {
                *value = number(table, (row * N + column) * 4)?;
            }
            Ok(values)
        })
        .collect()
}

/// `None` for anything but picture and sound.
fn read_track(body: &[u8], movie_timescale: u32) -> Result<Option<Track>> {
    let parts = boxes(body)?;
    let header = find(&parts, b"tkhd").context("no track header")?.1;
    let least = if byte(header, 8)? == 1 { 104 } else { 92 };
    ensure!(header.len() >= least, "damaged index");
    let media = boxes(find(&parts, b"mdia").context("no media")?.2)?;
    let handler = find(&media, b"hdlr").context("no handler")?;
    let video = match handler.2.get(8..12) {
        Some(b"vide") => true,
        Some(b"soun") => false,
        _ => return Ok(None),
    };
    let about = find(&media, b"mdhd").context("no media header")?.2;
    let at = if byte(about, 0)? == 1 { 20 } else { 12 };
    let timescale = number(about, at)?.max(1);

    let information = boxes(find(&media, b"minf").context("no media information")?.2)?;
    let tables = boxes(find(&information, b"stbl").context("no samples")?.2)?;
    let others = information.iter().filter(|b| &b.0 != b"stbl");

    let mut zero = 0;
    if let Some(edits) = find(&parts, b"edts") {
        let edits = boxes(edits.2)?;
        if let Some((_, _, list)) = find(&edits, b"elst") {
            zero = start_of(list, timescale, movie_timescale)?;
        }
    }
    Ok(Some(Track {
        video,
        timescale,
        header: header.to_vec(),
        handler: handler.1.to_vec(),
        information: others.flat_map(|b| b.1).copied().collect(),
        description: find(&tables, b"stsd").context("no format")?.1.to_vec(),
        zero,
        packets: read_packets(&tables)?,
    }))
}

/// Media time at the start of the video, according to an edit list. Negative
/// when the track begins later.
fn start_of(list: &[u8], timescale: u32, movie_timescale: u32) -> Result<i64> {
    let wide = byte(list, 0)? == 1;
    let mut delay = 0;
    for i in 0..number(list, 4)? as usize {
        let (length, time) = if wide {
            (long(list, 8 + i * 20)?, long(list, 16 + i * 20)? as i64)
        } else {
            let time = number(list, 12 + i * 12)? as i32;
            (number(list, 8 + i * 12)? as u64, time as i64)
        };
        if time >= 0 {
            return Ok(time - delay);
        }
        delay += (length as f64 * timescale as f64 / movie_timescale as f64) as i64;
    }
    Ok(-delay)
}

fn read_packets(tables: &[Atom]) -> Result<Vec<Packet>> {
    let table = |kind: &[u8; 4]| find(tables, kind).map(|b| b.2);

    let sizes = table(b"stsz").context("no sample sizes")?;
    let (same, count) = (number(sizes, 4)?, number(sizes, 8)? as usize);
    let sizes: Vec<u32> = match same {
        0 => rows::<1>(&sizes[4..])?.into_iter().map(|r| r[0]).collect(),
        // As many as the durations below, at most.
        _ => vec![same; count.min(LARGEST_INDEX as usize / 16)],
    };

    let mut packets: Vec<Packet> = Vec::with_capacity(sizes.len());
    let mut time = 0;
    for [count, duration] in rows::<2>(table(b"stts").context("no sample times")?)? {
        for _ in 0..count {
            let Some(&size) = sizes.get(packets.len()) else {
                break;
            };
            packets.push(Packet {
                offset: 0,
                size,
                time,
                shift: 0,
                duration,
                key: true,
            });
            time += duration as i64;
        }
    }
    ensure!(!packets.is_empty(), "the recording was never completed");

    if let Some(shifts) = table(b"ctts") {
        let mut left = packets.iter_mut();
        for [count, shift] in rows::<2>(shifts)? {
            for packet in left.by_ref().take(count as usize) {
                packet.shift = shift as i32;
            }
        }
    }
    if let Some(keys) = table(b"stss") {
        packets.iter_mut().for_each(|p| p.key = false);
        for [n] in rows::<1>(keys)? {
            if let Some(packet) = packets.get_mut((n as usize).wrapping_sub(1)) {
                packet.key = true;
            }
        }
    }

    let chunks: Vec<u64> = match table(b"co64") {
        Some(wide) => rows::<2>(wide)?
            .into_iter()
            .map(|[high, low]| (high as u64) << 32 | low as u64)
            .collect(),
        None => rows::<1>(table(b"stco").context("no chunks")?)?
            .into_iter()
            .map(|[at]| at as u64)
            .collect(),
    };
    let runs = rows::<3>(table(b"stsc").context("no chunk sizes")?)?;
    let mut run = 0;
    let mut left = packets.iter_mut();
    for (n, offset) in (1..).zip(chunks) {
        while runs.get(run + 1).is_some_and(|r| r[0] <= n) {
            run += 1;
        }
        let samples = runs.get(run).context("damaged index")?[1];
        let mut at = offset;
        for packet in left.by_ref().take(samples as usize) {
            packet.offset = at;
            at = at.saturating_add(packet.size as u64);
        }
    }
    ensure!(left.next().is_none(), "damaged index");
    Ok(packets)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::encoder::Codec;
    use crate::mp4::{self, Media, Muxer};

    fn temp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("lolrec-{name}-{}.mp4", std::process::id()))
    }

    /// Ten seconds: 10 frames a second with a keyframe every two seconds, and
    /// 50 packets of sound a second. Each sample holds its own number.
    fn video(path: &Path, priming: u32) {
        let tracks = vec![
            mp4::Track {
                media: Media::Video {
                    codec: Codec::H264,
                    width: 64,
                    height: 64,
                    config: vec![1, 2, 3],
                },
                name: String::new(),
                timescale: 90_000,
                priming: 0,
            },
            mp4::Track {
                media: Media::Audio {
                    sample_rate: 48_000,
                    channels: 2,
                    bitrate: 1,
                    config: vec![0x11, 0x90],
                },
                name: "Audio".into(),
                timescale: 48_000,
                priming,
            },
        ];
        let mut m = Muxer::new(File::create(path).unwrap(), tracks).unwrap();
        for i in 0..500u64 {
            if i % 5 == 0 {
                let n = i / 5;
                m.push(0, n * 9000, 9000, n % 20 == 0, vec![n as u8; 7]);
            }
            m.push(1, i * 960, 960, true, (i as u16).to_be_bytes().to_vec());
            if i % 60 == 0 {
                m.flush().unwrap();
            }
        }
        m.finish().unwrap();
    }

    fn contents(source: &Source, track: usize) -> Vec<Vec<u8>> {
        let read = |p: &Packet| {
            let mut data = vec![0; p.size as usize];
            let mut file = &source.file;
            file.seek(SeekFrom::Start(p.offset)).unwrap();
            file.read_exact(&mut data).unwrap();
            data
        };
        source.tracks[track].packets.iter().map(read).collect()
    }

    #[test]
    fn cuts_from_the_keyframe_before() {
        let (whole, clip) = (temp("whole"), temp("clip"));
        for priming in [0, 1200] {
            video(&whole, priming);
            let source = Source::open(&whole).unwrap();
            assert_eq!(source.starts(), [0.0, 2.0, 4.0, 6.0, 8.0]);
            let cut = source.cut(&[(4.7, 7.25)], &clip).unwrap();
            assert_eq!(cut[0].0, 4.0);

            let cut = Source::open(&clip).unwrap();
            assert_eq!(cut.starts(), [0.0, 2.0]);
            let frames: Vec<u8> = contents(&cut, 0).iter().map(|f| f[0]).collect();
            assert_eq!(frames, (40..73).collect::<Vec<u8>>());

            // Every sound is as far from the picture as it was.
            let sounds = contents(&cut, 1);
            let audio = &cut.tracks[1];
            let original = &source.tracks[1];
            for (packet, data) in audio.packets.iter().zip(&sounds) {
                let n = u16::from_be_bytes([data[0], data[1]]) as usize;
                let before = original.shown(&original.packets[n]) - 4.0;
                assert!((audio.shown(packet) - before).abs() < 1e-3, "{n}");
            }
            // One packet more than what is heard, and nothing after the end.
            assert!((-0.041..=-0.02).contains(&audio.shown(&audio.packets[0])));
            assert!(audio.shown(audio.packets.last().unwrap()) < 3.3);
        }
        for path in [whole, clip] {
            std::fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn joins_pieces_with_the_sound_in_step() {
        let (whole, clip) = (temp("long"), temp("joined"));
        video(&whole, 1200);
        let source = Source::open(&whole).unwrap();
        // The second overlaps the first once it starts at a keyframe.
        let pieces = [(0.5, 2.33), (2.4, 3.05), (6.1, 7.37), (8.0, 9.0)];
        let real = source.cut(&pieces, &clip).unwrap();
        let starts: Vec<f64> = real.iter().map(|p| p.0).collect();
        assert_eq!(starts, [0.0, 6.0, 8.0]);

        let cut = Source::open(&clip).unwrap();
        let frames: Vec<u8> = contents(&cut, 0).iter().map(|f| f[0]).collect();
        let expected = (0..31).chain(60..74).chain(80..90);
        assert_eq!(frames, expected.collect::<Vec<u8>>());
        let (audio, original) = (&cut.tracks[1], &source.tracks[1]);
        for (packet, data) in audio.packets.iter().zip(contents(&cut, 1)) {
            let n = u16::from_be_bytes([data[0], data[1]]) as usize;
            // Where this moment of the game is in the clip.
            let mut before = 0.0;
            let time = original.shown(&original.packets[n]);
            for (from, to) in &real {
                if time > to + 0.03 {
                    before += to - from;
                } else {
                    before += time - from;
                    break;
                }
            }
            let off = audio.shown(packet) - before;
            assert!(off.abs() <= 0.0101, "{n} is off by {off}");
        }
        for path in [whole, clip] {
            std::fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn rejects_what_it_cannot_cut() {
        let path = temp("odd");
        for data in [
            &b""[..],
            b"not a video at all",
            &[0, 0, 0, 8, b'm', b'o', b'o', b'v'],
        ] {
            std::fs::write(&path, data).unwrap();
            assert!(Source::open(&path).is_err());
        }
        // Cut short, as after a crash.
        video(&path, 0);
        let data = std::fs::read(&path).unwrap();
        std::fs::write(&path, &data[..data.len() - 100]).unwrap();
        assert!(Source::open(&path).is_err());
        // Samples that say they are larger than the file.
        let mut data = data;
        let sizes = data.windows(4).rposition(|w| w == b"stsz").unwrap();
        data[sizes + 16..sizes + 20].copy_from_slice(&[0x7f; 4]);
        std::fs::write(&path, &data).unwrap();
        assert!(Source::open(&path).is_err());
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn skips_what_lasts_forever() {
        let (path, clip) = (temp("slow"), temp("slow-clip"));
        video(&path, 0);
        let mut source = Source::open(&path).unwrap();
        for track in &mut source.tracks {
            track.timescale = 1;
            for (i, packet) in track.packets.iter_mut().enumerate() {
                packet.duration = u32::MAX;
                packet.time = i as i64 * u32::MAX as i64;
            }
        }
        source.cut(&[(0.0, 1e15)], &clip).unwrap();
        assert_eq!(contents(&Source::open(&clip).unwrap(), 0).len(), 100);
        for path in [path, clip] {
            std::fs::remove_file(path).unwrap();
        }
    }
}
