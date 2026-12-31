//! Crash-safe MP4 muxer.
//!
//! While recording, the file is a fragmented MP4: killing the process loses at
//! most the current fragment. On a clean finish a complete index is appended
//! and the fragments are wrapped in one big `mdat`, which leaves an ordinary
//! MP4 that seeks instantly everywhere.

use std::io::{Seek, SeekFrom, Write};

use anyhow::Result;

use crate::encoder::Codec;

pub enum Media {
    Video {
        codec: Codec,
        width: u32,
        height: u32,
        config: Vec<u8>,
    },
    Audio {
        sample_rate: u32,
        channels: u16,
        bitrate: u32,
        config: Vec<u8>,
    },
}

pub struct Track {
    pub media: Media,
    /// For video editors to tell tracks apart.
    pub name: String,
    pub timescale: u32,
    /// Encoder delay to skip at the start, in timescale units.
    pub priming: u32,
}

#[derive(Clone, Copy)]
pub struct Sample {
    pub size: u32,
    pub duration: u32,
    pub key: bool,
}

/// Samples of one track stored contiguously in the file.
pub struct Chunk {
    pub offset: u64,
    pub samples: u32,
}

struct Pending {
    time: u64,
    nominal: u32,
    key: bool,
    data: Vec<u8>,
}

#[derive(Default)]
struct TrackState {
    pending: Vec<Pending>,
    samples: Vec<Sample>,
    chunks: Vec<Chunk>,
}

pub struct Muxer<W> {
    out: W,
    tracks: Vec<Track>,
    state: Vec<TrackState>,
    pos: u64,
    placeholder: u64,
    sequence: u32,
}

pub const MOVIE_TIMESCALE: u32 = 1000;
pub const MATRIX: [u32; 9] = [0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x4000_0000];

impl<W: Write + Seek> Muxer<W> {
    pub fn new(out: W, tracks: Vec<Track>) -> Result<Self> {
        let state = tracks.iter().map(|_| TrackState::default()).collect();
        let mut muxer = Self {
            out,
            tracks,
            state,
            pos: 0,
            placeholder: 0,
            sequence: 0,
        };
        let mut head = Vec::new();
        file_type(&mut head);
        muxer.placeholder = head.len() as u64;
        // Becomes the 16-byte header of the final `mdat`.
        boxed(&mut head, b"free", |b| b.extend([0; 8]));
        muxer.moov(&mut head, false);
        muxer.write(&head)?;
        Ok(muxer)
    }

    /// Queues a sample. `time` and `duration` are in the track's timescale; the
    /// duration only matters for the last sample.
    pub fn push(&mut self, track: usize, time: u64, duration: u32, key: bool, data: Vec<u8>) {
        self.state[track].pending.push(Pending {
            time,
            nominal: duration,
            key,
            data,
        });
    }

    /// Seconds of the given track not yet on disk.
    pub fn buffered(&self, track: usize) -> f64 {
        match &self.state[track].pending[..] {
            [first, .., last] => {
                (last.time - first.time) as f64 / self.tracks[track].timescale as f64
            }
            _ => 0.0,
        }
    }

    /// Writes out everything queued, except each track's newest sample: its
    /// duration is unknown until the next one arrives.
    pub fn flush(&mut self) -> Result<()> {
        self.write_fragment(false)
    }

    /// Writes the remaining samples and turns the file into a regular MP4.
    pub fn finish(mut self) -> Result<W> {
        self.write_fragment(true)?;
        let end = self.pos;
        let mut index = Vec::new();
        self.moov(&mut index, true);
        self.write(&index)?;
        self.out.flush()?;
        // Last step: until here the file is still a valid fragmented MP4.
        let mut header = Vec::with_capacity(16);
        header.extend(1u32.to_be_bytes());
        header.extend(b"mdat");
        header.extend((end - self.placeholder).to_be_bytes());
        self.out.seek(SeekFrom::Start(self.placeholder))?;
        self.out.write_all(&header)?;
        self.out.flush()?;
        Ok(self.out)
    }

    fn write(&mut self, data: &[u8]) -> Result<()> {
        self.out.write_all(data)?;
        self.pos += data.len() as u64;
        Ok(())
    }

    fn write_fragment(&mut self, all: bool) -> Result<()> {
        // (track, start time, samples, payload)
        let mut runs: Vec<(usize, u64, Vec<Sample>, Vec<u8>)> = Vec::new();
        for (index, state) in self.state.iter_mut().enumerate() {
            let count = state.pending.len().saturating_sub(!all as usize);
            if count == 0 {
                continue;
            }
            let next: Vec<u64> = state.pending.iter().skip(1).map(|p| p.time).collect();
            let start = state.pending[0].time;
            let (mut samples, mut payload) = (Vec::with_capacity(count), Vec::new());
            for (i, p) in state.pending.drain(..count).enumerate() {
                let duration = next.get(i).map_or(p.nominal, |n| (n - p.time) as u32);
                samples.push(Sample {
                    size: p.data.len() as u32,
                    duration,
                    key: p.key,
                });
                payload.extend(p.data);
            }
            runs.push((index, start, samples, payload));
        }
        if runs.is_empty() {
            return Ok(());
        }

        self.sequence += 1;
        let mut out = Vec::new();
        let mut patches = Vec::new();
        boxed(&mut out, b"moof", |b| {
            full(b, b"mfhd", 0, 0, |b| u32s(b, &[self.sequence]));
            for (index, start, samples, _) in &runs {
                boxed(b, b"traf", |b| {
                    // Offsets relative to the moof.
                    full(b, b"tfhd", 0, 0x02_0000, |b| u32s(b, &[*index as u32 + 1]));
                    full(b, b"tfdt", 1, 0, |b| b.extend(start.to_be_bytes()));
                    full(b, b"trun", 0, 0x701, |b| {
                        u32s(b, &[samples.len() as u32]);
                        patches.push(b.len());
                        u32s(b, &[0]);
                        for s in samples {
                            let flags = if s.key { 0x0200_0000 } else { 0x0101_0000 };
                            u32s(b, &[s.duration, s.size, flags]);
                        }
                    });
                });
            }
        });
        let payload_size: usize = runs.iter().map(|r| r.3.len()).sum();
        u32s(&mut out, &[payload_size as u32 + 8]);
        out.extend(b"mdat");
        for ((index, _, samples, payload), patch) in runs.into_iter().zip(patches) {
            let offset = (out.len() as u32).to_be_bytes();
            out[patch..patch + 4].copy_from_slice(&offset);
            let state = &mut self.state[index];
            state.chunks.push(Chunk {
                offset: self.pos + out.len() as u64,
                samples: samples.len() as u32,
            });
            state.samples.extend(samples);
            out.extend(payload);
        }
        self.write(&out)
    }

    /// `complete`: with full sample tables, or empty ones for fragmented mode.
    fn moov(&self, out: &mut Vec<u8>, complete: bool) {
        let media_duration = |i: usize| -> u64 {
            if !complete {
                return 0;
            }
            self.state[i]
                .samples
                .iter()
                .map(|s| s.duration as u64)
                .sum()
        };
        let shown = |i: usize| -> u64 {
            let t = &self.tracks[i];
            media_duration(i).saturating_sub(t.priming as u64) * MOVIE_TIMESCALE as u64
                / t.timescale as u64
        };
        let longest = (0..self.tracks.len()).map(shown).max().unwrap_or(0);

        boxed(out, b"moov", |b| {
            full(b, b"mvhd", 1, 0, |b| {
                b.extend([0; 16]);
                u32s(b, &[MOVIE_TIMESCALE]);
                b.extend(longest.to_be_bytes());
                u32s(b, &[0x10000, 0x0100_0000, 0, 0]);
                u32s(b, &MATRIX);
                u32s(b, &[0; 6]);
                u32s(b, &[self.tracks.len() as u32 + 1]);
            });
            for (i, track) in self.tracks.iter().enumerate() {
                self.trak(b, i, track, complete, media_duration(i), shown(i));
            }
            if !complete {
                boxed(b, b"mvex", |b| {
                    for i in 0..self.tracks.len() as u32 {
                        full(b, b"trex", 0, 0, |b| u32s(b, &[i + 1, 1, 0, 0, 0]));
                    }
                });
            }
        });
    }

    fn trak(
        &self,
        out: &mut Vec<u8>,
        index: usize,
        track: &Track,
        complete: bool,
        duration: u64,
        shown: u64,
    ) {
        let (volume, width, height) = match track.media {
            Media::Video { width, height, .. } => (0u16, width, height),
            Media::Audio { .. } => (0x0100, 0, 0),
        };
        boxed(out, b"trak", |b| {
            // Only one track of sound plays by default: the last.
            let plays = index == 0 || index + 1 == self.tracks.len();
            full(b, b"tkhd", 1, if plays { 3 } else { 2 }, |b| {
                b.extend([0; 16]);
                u32s(b, &[index as u32 + 1, 0]);
                b.extend(shown.to_be_bytes());
                b.extend([0; 8]);
                // Sound tracks are alternatives to each other.
                u16s(b, &[0, (volume > 0) as u16]);
                u16s(b, &[volume, 0]);
                u32s(b, &MATRIX);
                u32s(b, &[width << 16, height << 16]);
            });
            if track.priming > 0 {
                boxed(b, b"edts", |b| {
                    full(b, b"elst", 1, 0, |b| {
                        u32s(b, &[1]);
                        b.extend(shown.to_be_bytes());
                        b.extend((track.priming as i64).to_be_bytes());
                        u16s(b, &[1, 0]);
                    });
                });
            }
            boxed(b, b"mdia", |b| {
                full(b, b"mdhd", 1, 0, |b| {
                    b.extend([0; 16]);
                    u32s(b, &[track.timescale]);
                    b.extend(duration.to_be_bytes());
                    u16s(b, &[0x55c4, 0]); // language: und
                });
                let video = matches!(track.media, Media::Video { .. });
                full(b, b"hdlr", 0, 0, |b| {
                    u32s(b, &[0]);
                    b.extend(if video { b"vide" } else { b"soun" });
                    b.extend([0; 12]);
                    b.extend(track.name.as_bytes());
                    b.push(0);
                });
                boxed(b, b"minf", |b| {
                    if video {
                        full(b, b"vmhd", 0, 1, |b| b.extend([0; 8]));
                    } else {
                        full(b, b"smhd", 0, 0, |b| b.extend([0; 4]));
                    }
                    boxed(b, b"dinf", |b| {
                        full(b, b"dref", 0, 0, |b| {
                            u32s(b, &[1]);
                            full(b, b"url ", 0, 1, |_| {});
                        });
                    });
                    boxed(b, b"stbl", |b| {
                        full(b, b"stsd", 0, 0, |b| {
                            u32s(b, &[1]);
                            sample_entry(b, &track.media);
                        });
                        if complete {
                            let state = &self.state[index];
                            sample_tables(b, &state.samples, &state.chunks, video);
                        } else {
                            full(b, b"stts", 0, 0, |b| u32s(b, &[0]));
                            full(b, b"stsc", 0, 0, |b| u32s(b, &[0]));
                            full(b, b"stsz", 0, 0, |b| u32s(b, &[0, 0]));
                            full(b, b"stco", 0, 0, |b| u32s(b, &[0]));
                        }
                    });
                });
            });
        });
    }
}

fn sample_entry(out: &mut Vec<u8>, media: &Media) {
    match media {
        Media::Video {
            codec,
            width,
            height,
            config,
        } => {
            let (entry, config_box) = match codec {
                Codec::H264 => (b"avc1", b"avcC"),
                Codec::Hevc => (b"hvc1", b"hvcC"),
            };
            boxed(out, entry, |b| {
                u16s(b, &[0, 0, 0, 1]);
                b.extend([0; 16]);
                u16s(b, &[*width as u16, *height as u16]);
                u32s(b, &[0x48_0000, 0x48_0000, 0]);
                u16s(b, &[1]);
                b.extend([0; 32]);
                u16s(b, &[24, 0xffff]);
                boxed(b, config_box, |b| b.extend(config));
                boxed(b, b"colr", |b| {
                    b.extend(b"nclx");
                    u16s(b, &[1, 1, 1]); // BT.709
                    b.push(0); // limited range
                });
            });
        }
        Media::Audio {
            sample_rate,
            channels,
            bitrate,
            config,
        } => {
            boxed(out, b"mp4a", |b| {
                u16s(b, &[0, 0, 0, 1, 0, 0, 0, 0, *channels, 16, 0, 0]);
                u32s(b, &[sample_rate << 16]);
                full(b, b"esds", 0, 0, |b| {
                    let config_len = config.len() as u8;
                    b.extend([3, 23 + config_len, 0, 0, 0]);
                    b.extend([4, 15 + config_len, 0x40, 0x15, 0, 0, 0]);
                    u32s(b, &[*bitrate, *bitrate]);
                    b.extend([5, config_len]);
                    b.extend(config);
                    b.extend([6, 1, 2]);
                });
            });
        }
    }
}

pub fn sample_tables(out: &mut Vec<u8>, samples: &[Sample], chunks: &[Chunk], video: bool) {
    let mut durations: Vec<[u32; 2]> = Vec::new();
    for s in samples {
        match durations.last_mut() {
            Some([count, duration]) if *duration == s.duration => *count += 1,
            _ => durations.push([1, s.duration]),
        }
    }
    full(out, b"stts", 0, 0, |b| {
        u32s(b, &[durations.len() as u32]);
        durations.iter().for_each(|d| u32s(b, d));
    });
    if video {
        let keys: Vec<u32> = (1..)
            .zip(samples)
            .filter(|(_, s)| s.key)
            .map(|(n, _)| n)
            .collect();
        full(out, b"stss", 0, 0, |b| {
            u32s(b, &[keys.len() as u32]);
            u32s(b, &keys);
        });
    }
    let mut runs: Vec<[u32; 3]> = Vec::new();
    for (n, chunk) in (1..).zip(chunks) {
        if runs.last().is_none_or(|r| r[1] != chunk.samples) {
            runs.push([n, chunk.samples, 1]);
        }
    }
    full(out, b"stsc", 0, 0, |b| {
        u32s(b, &[runs.len() as u32]);
        runs.iter().for_each(|r| u32s(b, r));
    });
    full(out, b"stsz", 0, 0, |b| {
        u32s(b, &[0, samples.len() as u32]);
        samples.iter().for_each(|s| u32s(b, &[s.size]));
    });
    full(out, b"co64", 0, 0, |b| {
        u32s(b, &[chunks.len() as u32]);
        chunks.iter().for_each(|c| b.extend(c.offset.to_be_bytes()));
    });
}

pub fn file_type(out: &mut Vec<u8>) {
    boxed(out, b"ftyp", |b| {
        b.extend(b"isom");
        b.extend(0x200u32.to_be_bytes());
        b.extend(b"isomiso6iso2mp41");
    });
}

pub fn boxed(out: &mut Vec<u8>, kind: &[u8; 4], body: impl FnOnce(&mut Vec<u8>)) {
    let start = out.len();
    out.extend([0; 4]);
    out.extend(kind);
    body(out);
    let size = (out.len() - start) as u32;
    out[start..start + 4].copy_from_slice(&size.to_be_bytes());
}

pub fn full(
    out: &mut Vec<u8>,
    kind: &[u8; 4],
    version: u8,
    flags: u32,
    body: impl FnOnce(&mut Vec<u8>),
) {
    boxed(out, kind, |b| {
        u32s(b, &[(version as u32) << 24 | flags]);
        body(b);
    });
}

pub fn u32s(out: &mut Vec<u8>, values: &[u32]) {
    values.iter().for_each(|v| out.extend(v.to_be_bytes()));
}

pub fn u16s(out: &mut Vec<u8>, values: &[u16]) {
    values.iter().for_each(|v| out.extend(v.to_be_bytes()));
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn tracks() -> Vec<Track> {
        let video = Media::Video {
            codec: Codec::H264,
            width: 64,
            height: 64,
            config: vec![1, 2, 3],
        };
        let audio = Media::Audio {
            sample_rate: 48_000,
            channels: 2,
            bitrate: 1,
            config: vec![0x11, 0x90],
        };
        vec![
            Track {
                media: video,
                name: String::new(),
                timescale: 90_000,
                priming: 0,
            },
            Track {
                media: audio,
                name: "Audio".into(),
                timescale: 48_000,
                priming: 1024,
            },
        ]
    }

    fn top_level(data: &[u8]) -> Vec<(String, usize, usize)> {
        let (mut boxes, mut at) = (Vec::new(), 0);
        while at < data.len() {
            let mut size = u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as usize;
            if size == 1 {
                size = u64::from_be_bytes(data[at + 8..at + 16].try_into().unwrap()) as usize;
            }
            boxes.push((
                String::from_utf8_lossy(&data[at + 4..at + 8]).into(),
                at,
                size,
            ));
            at += size;
        }
        assert_eq!(at, data.len(), "boxes must cover the file exactly");
        boxes
    }

    fn names(data: &[u8]) -> Vec<String> {
        top_level(data).into_iter().map(|b| b.0).collect()
    }

    fn fill(m: &mut Muxer<Cursor<Vec<u8>>>) {
        for i in 0..4u8 {
            m.push(0, i as u64 * 1500, 1500, i == 0, vec![i; 5]);
            m.push(1, i as u64 * 1024, 1024, true, vec![0x80 | i; 3]);
            if i == 2 {
                m.flush().unwrap();
            }
        }
    }

    #[test]
    fn unfinished_file_is_fragmented() {
        let mut m = Muxer::new(Cursor::new(Vec::new()), tracks()).unwrap();
        fill(&mut m);
        assert_eq!(
            names(m.out.get_ref()),
            ["ftyp", "free", "moov", "moof", "mdat"]
        );
    }

    #[test]
    fn finished_file_is_regular_with_correct_offsets() {
        let mut m = Muxer::new(Cursor::new(Vec::new()), tracks()).unwrap();
        fill(&mut m);
        let data = m.finish().unwrap().into_inner();
        assert_eq!(names(&data), ["ftyp", "mdat", "moov"]);

        let moov = top_level(&data)[2].1;
        let find = |from: usize, kind: &[u8]| {
            from + data[from..].windows(4).position(|w| w == kind).unwrap()
        };
        let u32_at = |at: usize| u32::from_be_bytes(data[at..at + 4].try_into().unwrap());
        // First track: chunks of 2 and 2 samples (one is held back per flush).
        let co64 = find(moov, b"co64");
        assert_eq!(u32_at(co64 + 8), 2);
        let chunk = |n: usize| u32_at(co64 + 16 + n * 8) as usize;
        assert_eq!(
            data[chunk(0)..chunk(0) + 10],
            [0, 0, 0, 0, 0, 1, 1, 1, 1, 1]
        );
        assert_eq!(
            data[chunk(1)..chunk(1) + 10],
            [2, 2, 2, 2, 2, 3, 3, 3, 3, 3]
        );
        let stts = find(moov, b"stts");
        assert_eq!(
            [u32_at(stts + 8), u32_at(stts + 12), u32_at(stts + 16)],
            [1, 4, 1500]
        );
    }

    #[test]
    fn dropped_frames_stretch_the_previous_one() {
        let mut m = Muxer::new(Cursor::new(Vec::new()), tracks()).unwrap();
        for time in [0, 1500, 6000] {
            m.push(0, time, 1500, true, vec![0]);
        }
        m.write_fragment(true).unwrap();
        let durations: Vec<u32> = m.state[0].samples.iter().map(|s| s.duration).collect();
        assert_eq!(durations, [1500, 4500, 1500]);
    }
}
