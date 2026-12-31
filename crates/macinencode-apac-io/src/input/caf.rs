//! CAF v1 uncompressed PCM. Unlike APAC input there is no secondary cookie
//! with which to repair a missing or contradictory channel declaration.
use super::*;

fn u32be(r: &mut impl Read) -> io::Result<u32> {
    Ok(u32::from_be_bytes(read(r)?))
}
fn i64be(r: &mut impl Read) -> io::Result<i64> {
    Ok(i64::from_be_bytes(read(r)?))
}

fn assignment(r: &mut impl Read, len: u64, count: usize) -> io::Result<Option<Channels>> {
    if len < 12 {
        return Err(invalid("short CAF chan"));
    }
    let tag = u32be(r)?;
    let bitmap = u32be(r)?;
    let n = u32be(r)? as usize;
    if n > MAX_CHANNELS || len != 12 + n as u64 * 20 {
        return Err(invalid("invalid CAF channel description size"));
    }
    match tag {
        0 if bitmap == 0 && n == count => {
            let mut speakers = Vec::with_capacity(n);
            for _ in 0..n {
                speakers.push(u32be(r)?);
                if u32be(r)? != 0 {
                    return Err(invalid("coordinate-based speakers are unsupported"));
                }
                for _ in 0..3 {
                    if !f32::from_bits(u32be(r)?).is_finite() {
                        return Err(invalid("non-finite speaker coordinate"));
                    }
                }
            }
            layout::described(&speakers).map(Some)
        }
        0x10000 if n == 0 && bitmap != 0 => layout::caf_bitmap(bitmap).map(Some),
        _ if bitmap == 0 && n == 0 => {
            // No speaker assignments: empty descriptions, empty bitmap,
            // DiscreteInOrder or Unknown. The caller must supply surround order.
            if matches!(tag, 0 | 0x10000)
                || (matches!(tag >> 16, 147 | 0xffff) && (tag & 65535) as usize == count)
            {
                return Ok(None);
            }
            layout::tagged(tag).map(Some)
        }
        _ => Err(invalid(
            "CAF layout tag, bitmap and channel descriptions conflict",
        )),
    }
}

pub(super) fn parse(r: &mut (impl Read + Seek), end: u64) -> io::Result<Header> {
    if read::<4>(r)? != [0, 1, 0, 0] || &read::<4>(r)? != b"desc" || i64be(r)? != 32 {
        return Err(invalid("expected CAF v1 with a 32-byte desc chunk first"));
    }
    let rate = f64::from_be_bytes(read(r)?);
    if !rate.is_finite() || rate <= 0. || rate != f64::from(rate as u32) {
        return Err(invalid("invalid CAF sample rate"));
    }
    if &read::<4>(r)? != b"lpcm" {
        return Err(invalid("expected LPCM CAF input"));
    }
    let flags = u32be(r)?;
    let stride = u64::from(u32be(r)?);
    let frames_per_packet = u32be(r)?;
    let count = u32be(r)? as usize;
    let format = sample_format(u32be(r)?, flags & 1 != 0)?;
    if flags & !3 != 0
        || frames_per_packet != 1
        || !(1..=MAX_CHANNELS).contains(&count)
        || stride != (count * format.width()) as u64
    {
        return Err(invalid(
            "CAF requires packed, interleaved LPCM with one frame per packet",
        ));
    }
    let mut pos = 52;
    let (mut data, mut channels, mut table) = (None, None, None);
    let mut chunks = 0;
    while pos < end {
        chunks += 1;
        if chunks > MAX_CHUNKS {
            return Err(invalid("too many CAF chunks"));
        }
        r.seek(SeekFrom::Start(pos))?;
        let body = end_of(pos, 12, end)?;
        let id = read::<4>(r)?;
        let signed = i64be(r)?;
        let len = if signed == -1 && &id == b"data" {
            end - body
        } else {
            u64::try_from(signed).map_err(|_| invalid("invalid CAF chunk size"))?
        };
        pos = end_of(body, len, end)?;
        match &id {
            b"chan" => once(&mut channels, assignment(r, len, count)?, "CAF chan")?,
            b"data" => {
                if len < 4 {
                    return Err(invalid("short CAF data"));
                }
                let _edits = u32be(r)?;
                once(&mut data, (body + 4, len - 4), "CAF data")?;
            }
            b"desc" => return Err(invalid("duplicate CAF desc")),
            b"pakt" => {
                if len != 24 {
                    return Err(invalid("invalid fixed PCM packet table"));
                }
                let packets = i64be(r)?;
                let valid = i64be(r)?;
                let start = u32be(r)?;
                let tail = u32be(r)?;
                if packets < 0
                    || valid < 0
                    || start > i32::MAX as u32
                    || tail > i32::MAX as u32
                    || valid as u64 + u64::from(start) + u64::from(tail) != packets as u64
                {
                    return Err(invalid("inconsistent CAF frame counts"));
                }
                once(
                    &mut table,
                    (packets as u64, valid as u64, u64::from(start)),
                    "CAF pakt",
                )?;
            }
            _ => (),
        }
    }
    let (mut offset, mut bytes) = data.ok_or_else(|| invalid("missing CAF data"))?;
    if let Some((packets, valid, start)) = table {
        if packets.checked_mul(stride) != Some(bytes) {
            return Err(invalid("CAF packet table disagrees with data size"));
        }
        offset += start * stride;
        bytes = valid * stride;
    }
    Ok(Header {
        container: Container::Caf,
        rate: rate as u32,
        count,
        format,
        slot_bytes: format.width(),
        little_endian: flags & 2 != 0,
        layout: channels.flatten(),
        offset,
        bytes,
    })
}
