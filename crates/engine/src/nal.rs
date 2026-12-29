//! H.264/HEVC bitstream helpers: Annex B parsing and MP4 decoder configuration.

use anyhow::{Context, Result, ensure};

use crate::encoder::Codec;

/// Splits an Annex B stream (start-code separated) into NAL units.
pub fn split(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push(i);
            i += 3;
        } else {
            i += 1;
        }
    }
    let ends = starts.iter().skip(1).copied().chain([data.len()]);
    starts
        .iter()
        .zip(ends)
        .map(|(&start, end)| {
            // Trailing zeros belong to the next (4-byte) start code.
            let nal = &data[start + 3..end];
            let len = nal.iter().rposition(|&b| b != 0).map_or(0, |p| p + 1);
            &nal[..len]
        })
        .filter(|nal| !nal.is_empty())
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Vps,
    Sps,
    Pps,
    Delimiter,
    KeySlice,
    Other,
}

fn kind(codec: Codec, nal: &[u8]) -> Kind {
    match codec {
        Codec::H264 => match nal[0] & 0x1f {
            5 => Kind::KeySlice,
            7 => Kind::Sps,
            8 => Kind::Pps,
            9 => Kind::Delimiter,
            _ => Kind::Other,
        },
        Codec::Hevc => match nal[0] >> 1 & 0x3f {
            16..=21 => Kind::KeySlice,
            32 => Kind::Vps,
            33 => Kind::Sps,
            34 => Kind::Pps,
            35 => Kind::Delimiter,
            _ => Kind::Other,
        },
    }
}

/// Converts an access unit to MP4 form (length-prefixed, parameter sets moved
/// out). Returns the data and whether it is a keyframe.
pub fn to_mp4(codec: Codec, annex_b: &[u8]) -> (Vec<u8>, bool) {
    let mut out = Vec::with_capacity(annex_b.len() + 16);
    let mut key = false;
    for nal in split(annex_b) {
        match kind(codec, nal) {
            Kind::Vps | Kind::Sps | Kind::Pps | Kind::Delimiter => continue,
            Kind::KeySlice => key = true,
            Kind::Other => {}
        }
        out.extend((nal.len() as u32).to_be_bytes());
        out.extend(nal);
    }
    (out, key)
}

/// Builds the `avcC`/`hvcC` payload from a stream carrying parameter sets.
/// Assumes 8-bit 4:2:0, which is all the engine encodes.
pub fn decoder_config(codec: Codec, annex_b: &[u8]) -> Result<Vec<u8>> {
    let nals = split(annex_b);
    let find = |k| nals.iter().copied().find(|n| kind(codec, n) == k);
    let sps = find(Kind::Sps).context("no SPS in the stream")?;
    let pps = find(Kind::Pps).context("no PPS in the stream")?;
    let mut out = Vec::new();
    let put = |out: &mut Vec<u8>, nal: &[u8]| {
        out.extend((nal.len() as u16).to_be_bytes());
        out.extend(nal);
    };
    match codec {
        Codec::H264 => {
            ensure!(sps.len() >= 4, "truncated SPS");
            out.extend([1, sps[1], sps[2], sps[3], 0xff, 0xe1]);
            put(&mut out, sps);
            out.push(1);
            put(&mut out, pps);
            if sps[1] >= 100 {
                out.extend([0xfd, 0xf8, 0xf8, 0]);
            }
        }
        Codec::Hevc => {
            let vps = find(Kind::Vps).context("no VPS in the stream")?;
            let raw = unescape(sps);
            // 2 bytes of NAL header, 1 of ids, then profile/tier/level.
            let ptl = raw.get(3..15).context("truncated SPS")?;
            out.push(1);
            out.extend(ptl);
            out.extend([0xf0, 0, 0xfc, 0xfd, 0xf8, 0xf8, 0, 0, 0x0f, 3]);
            for (id, nal) in [(32, vps), (33, sps), (34, pps)] {
                out.extend([0x80 | id, 0, 1]);
                put(&mut out, nal);
            }
        }
    }
    Ok(out)
}

/// Removes emulation prevention bytes (00 00 03 -> 00 00).
fn unescape(nal: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal.len());
    let mut zeros = 0;
    for &b in nal {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_mixed_start_codes() {
        let data = [0, 0, 0, 1, 0x67, 1, 0, 0, 1, 0x68, 2, 0, 0, 0, 1, 0x65, 3];
        assert_eq!(split(&data), [&[0x67, 1][..], &[0x68, 2], &[0x65, 3]]);
        assert!(split(&[1, 2, 3]).is_empty());
    }

    #[test]
    fn strips_parameter_sets_and_flags_keyframes() {
        let key = [0, 0, 1, 0x67, 1, 0, 0, 1, 0x68, 2, 0, 0, 1, 0x65, 3];
        assert_eq!(to_mp4(Codec::H264, &key), (vec![0, 0, 0, 2, 0x65, 3], true));
        let delta = [0, 0, 1, 0x41, 9];
        assert_eq!(
            to_mp4(Codec::H264, &delta),
            (vec![0, 0, 0, 2, 0x41, 9], false)
        );
    }

    #[test]
    fn hevc_config_uses_unescaped_profile() {
        let mut stream = vec![0, 0, 1, 0x40, 1, 7, 0, 0, 1, 0x42, 1, 1];
        // Profile/tier/level with an escaped run of zeros.
        stream.extend([1, 0x60, 0, 0, 3, 0, 0x90, 0, 0, 3, 0, 0, 3, 0, 153, 0xa0]);
        stream.extend([0, 0, 1, 0x44, 1, 8]);
        let config = decoder_config(Codec::Hevc, &stream).unwrap();
        assert_eq!(
            config[..13],
            [1, 1, 0x60, 0, 0, 0, 0x90, 0, 0, 0, 0, 0, 153]
        );
        assert_eq!(config[22], 3);
    }
}
