//! Bounded RIFF and RF64 scanner. All offsets are checked against the file,
//! including skipped chunks. No allocation based on a PCM data size.
use super::*;
use std::collections::{HashMap, VecDeque};

fn u16le(r: &mut impl Read) -> io::Result<u16> {
    Ok(u16::from_le_bytes(read(r)?))
}
fn u32le(r: &mut impl Read) -> io::Result<u32> {
    Ok(u32::from_le_bytes(read(r)?))
}
fn u64le(r: &mut impl Read) -> io::Result<u64> {
    Ok(u64::from_le_bytes(read(r)?))
}

struct Format {
    rate: u32,
    channels: usize,
    layout: Option<Channels>,
    encoding: SampleFormat,
    stride: u64,
}

fn format(r: &mut impl Read, len: u64) -> io::Result<Format> {
    if len < 16 || len == 17 {
        return Err(invalid("truncated WAVE fmt"));
    }
    let mut tag = u16le(r)?;
    let n = u16le(r)?;
    let rate = u32le(r)?;
    let byte_rate = u32le(r)?;
    let stride = u16le(r)?;
    let bits = u16le(r)?;
    let mut layout = None;
    let ext = if len > 16 { u16le(r)? } else { 0 };
    if len > 16 && 18 + u64::from(ext) > len {
        return Err(invalid("truncated WAVE extension"));
    }
    let mut precision = bits;
    if tag == 0xfffe {
        if ext < 22 {
            return Err(invalid("short WAVEFORMATEXTENSIBLE"));
        }
        let valid = u16le(r)?;
        if valid != 0 {
            precision = valid;
        }
        let mask = u32le(r)?;
        if mask != 0 {
            layout = Some(layout::wave_mask(mask)?);
        }
        tag = u16le(r)?;
        if read::<14>(r)? != [0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113] {
            return Err(invalid("unsupported WAVE subtype GUID"));
        }
    }
    if !matches!(tag, 1 | 3) {
        return Err(invalid("expected uncompressed WAVE PCM"));
    }
    if !matches!(bits, 16 | 24 | 32) || precision > bits || (tag == 3 && precision != bits) {
        return Err(invalid("invalid WAVE sample precision"));
    }
    let encoding = sample_format(u32::from(precision), tag == 3)?;
    if n == 0
        || usize::from(n) > MAX_CHANNELS
        || usize::from(stride) != usize::from(n) * usize::from(bits / 8)
        || rate.checked_mul(u32::from(stride)) != Some(byte_rate)
    {
        return Err(invalid("WAVE count, block alignment or byte rate mismatch"));
    }
    Ok(Format {
        rate,
        channels: usize::from(n),
        encoding,
        layout,
        stride: u64::from(stride),
    })
}

#[derive(Default)]
struct Sizes {
    data_bytes: u64,
    frames: u64,
    extra: HashMap<[u8; 4], VecDeque<u64>>,
}
fn ds64(r: &mut impl Read, end: u64) -> io::Result<(Sizes, u64)> {
    if &read::<4>(r)? != b"ds64" {
        return Err(invalid("RF64 must begin with ds64"));
    }
    let size = u64::from(u32le(r)?);
    if size < 28 {
        return Err(invalid("short ds64"));
    }
    let next = end_of(20, size + (size & 1), end)?;
    if u64le(r)?.checked_add(8) != Some(end) {
        return Err(invalid("ds64 size disagrees with file length"));
    }
    let mut sizes = Sizes {
        data_bytes: u64le(r)?,
        frames: u64le(r)?,
        ..Sizes::default()
    };
    let count = u32le(r)?;
    if count > MAX_CHUNKS as u32 || 28 + 12 * u64::from(count) > size {
        return Err(invalid("invalid ds64 table size"));
    }
    for _ in 0..count {
        let id = read(r)?;
        sizes.extra.entry(id).or_default().push_back(u64le(r)?);
    }
    Ok((sizes, next))
}

pub(super) fn parse(r: &mut (impl Read + Seek), end: u64, rf64: bool) -> io::Result<Header> {
    let riff_len = u32le(r)?;
    if &read::<4>(r)? != b"WAVE" {
        return Err(invalid("not a WAVE file"));
    }
    let (mut sizes, mut pos) = if rf64 {
        if riff_len != u32::MAX {
            return Err(invalid("invalid RF64 size marker"));
        }
        ds64(r, end)?
    } else {
        if u64::from(riff_len) + 8 != end {
            return Err(invalid("RIFF size disagrees with file length"));
        }
        (Sizes::default(), 12)
    };
    let (mut fmt, mut data, mut fact) = (None, None, None);
    let mut chunks = 0;
    while pos < end {
        chunks += 1;
        if chunks > MAX_CHUNKS {
            return Err(invalid("too many WAVE chunks"));
        }
        r.seek(SeekFrom::Start(pos))?;
        let body = end_of(pos, 8, end)?;
        let id = read::<4>(r)?;
        let len = u32le(r)?;
        let len = if rf64 && len == u32::MAX {
            if &id == b"data" {
                sizes.data_bytes
            } else {
                sizes
                    .extra
                    .get_mut(&id)
                    .and_then(VecDeque::pop_front)
                    .ok_or_else(|| invalid("chunk missing from ds64"))?
            }
        } else {
            u64::from(len)
        };
        pos = end_of(body, len, end)?;
        match &id {
            b"fmt " => once(&mut fmt, format(r, len)?, "WAVE fmt")?,
            b"data" => once(&mut data, (body, len), "WAVE data")?,
            b"fact" => {
                if len < 4 {
                    return Err(invalid("short WAVE fact"));
                }
                once(&mut fact, u32le(r)?, "WAVE fact")?;
            }
            b"ds64" => return Err(invalid("unexpected ds64")),
            _ => (),
        }
        // Some writers omit the pad byte after an odd terminal data chunk.
        if pos < end {
            pos = end_of(pos, len & 1, end)?;
        }
    }
    let fmt = fmt.ok_or_else(|| invalid("missing WAVE fmt"))?;
    let (offset, bytes) = data.ok_or_else(|| invalid("missing WAVE data"))?;
    let frames = bytes / fmt.stride;
    if rf64
        && (bytes != sizes.data_bytes
            || (sizes.frames != 0 && sizes.frames != frames)
            || sizes.extra.values().any(|s| !s.is_empty()))
    {
        return Err(invalid("RF64 data and ds64 disagree"));
    }
    if let Some(n) = fact
        && n != 0
        && n != u32::MAX
        && u64::from(n) != frames
    {
        return Err(invalid("WAVE fact sample count mismatch"));
    }
    Ok(Header {
        container: if rf64 {
            Container::Rf64
        } else {
            Container::Wav
        },
        rate: fmt.rate,
        count: fmt.channels,
        format: fmt.encoding,
        slot_bytes: fmt.stride as usize / fmt.channels,
        little_endian: true,
        layout: fmt.layout,
        offset,
        bytes,
    })
}
