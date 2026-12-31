//! ISO BMFF boxes for a single, self-contained APAC sound track.
//! Only fixed-size headers use Vec. The potentially large tables are
//! written straight to the output and the enclosing boxes are backpatched.
use crate::{Config, StreamInfo};
use macinencode_apac_core::FRAME;
use std::io::{self, Seek, SeekFrom, Write};

pub(super) fn size_error() -> io::Error {
    io::Error::other("MP4 size or sample count overflow")
}

fn header(w: &mut impl Write, tag: &[u8; 4], size: u64, wide: bool) -> io::Result<()> {
    if wide {
        w.write_all(&1u32.to_be_bytes())?;
        w.write_all(tag)?;
        w.write_all(&size.to_be_bytes())
    } else {
        let n = u32::try_from(size).map_err(|_| size_error())?;
        w.write_all(&n.to_be_bytes())?;
        w.write_all(tag)
    }
}

pub(super) fn start(w: &mut impl Write, tag: &[u8; 4], body: u64) -> io::Result<()> {
    let wide = body > u64::from(u32::MAX) - 8;
    let len = body
        .checked_add(if wide { 16 } else { 8 })
        .ok_or_else(size_error)?;
    header(w, tag, len, wide)
}

pub(super) fn atom(w: &mut impl Write, tag: &[u8; 4], body: &[u8]) -> io::Result<()> {
    start(w, tag, body.len() as u64)?;
    w.write_all(body)
}

/// Reserve 16 bytes in both cases so the first payload never moves.
pub(super) fn mdat(w: &mut impl Write, bytes: u64) -> io::Result<()> {
    if bytes <= u64::from(u32::MAX) - 8 {
        atom(w, b"free", &[])?;
    }
    start(w, b"mdat", bytes)
}

fn group<W: Write + Seek>(
    w: &mut W,
    tag: &[u8; 4],
    wide: bool,
    content: impl FnOnce(&mut W) -> io::Result<()>,
) -> io::Result<()> {
    let position = w.stream_position()?;
    header(w, tag, 0, wide)?;
    content(w)?;
    let end = w.stream_position()?;
    w.seek(SeekFrom::Start(position))?;
    header(
        w,
        tag,
        end.checked_sub(position).ok_or_else(size_error)?,
        wide,
    )?;
    crate::output::finish_patch(w, end)
}

pub(super) fn words(data: &[u32]) -> Vec<u8> {
    data.iter().flat_map(|v| v.to_be_bytes()).collect()
}
fn duration(out: &mut Vec<u8>, value: u64, long: bool) {
    if long {
        out.extend(value.to_be_bytes())
    } else {
        debug_assert!(value < u64::from(u32::MAX));
        out.extend((value as u32).to_be_bytes())
    }
}

// Movie, track and media share the sampling clock, but the media includes
// encoder delay and padding. Version 0 reserves all ones for unknown duration.
struct Timeline {
    rate: u32,
    long: bool,
    media: u64,
    valid: u64,
    priming: u32,
}
impl Timeline {
    fn new(config: Config, info: &StreamInfo) -> io::Result<Self> {
        let media = info
            .packets
            .checked_mul(FRAME as u64)
            .ok_or_else(size_error)?;
        let valid = info.valid_frames;
        if valid == 0
            || media.checked_sub(u64::from(info.priming_frames) + u64::from(info.remainder_frames))
                != Some(valid)
        {
            return Err(io::Error::other("inconsistent MP4 gapless timeline"));
        }
        Ok(Self {
            rate: config.sample_rate(),
            long: media >= u64::from(u32::MAX),
            media,
            valid,
            priming: info.priming_frames,
        })
    }

    fn write(&self, w: &mut impl Write, tag: &[u8; 4]) -> io::Result<()> {
        let mut out = vec![u8::from(self.long), 0, 0, 0];
        if tag == b"elst" {
            out.extend(1u32.to_be_bytes());
            duration(&mut out, self.valid, self.long);
            duration(&mut out, u64::from(self.priming), self.long);
            out.extend(0x10000u32.to_be_bytes()); // media rate 1.0
            return atom(w, tag, &out);
        }
        // Use a deterministic creation and modification time.
        out.resize(if self.long { 20 } else { 12 }, 0);
        match tag {
            b"tkhd" => {
                out[3] = 7; // enabled, in movie and preview
                out.extend(words(&[1, 0]));
                duration(&mut out, self.valid, self.long);
                out.extend(words(&[0, 0, 0, 0x0100_0000])); // layer 0, volume 1
            }
            b"mvhd" => {
                out.extend(self.rate.to_be_bytes());
                duration(&mut out, self.valid, self.long);
                out.extend(words(&[0x10000, 0x0100_0000, 0, 0]));
            }
            b"mdhd" => {
                out.extend(self.rate.to_be_bytes());
                duration(&mut out, self.media, self.long);
                out.extend([0x55, 0xc4, 0, 0]); // language "und"
                return atom(w, tag, &out);
            }
            _ => unreachable!(),
        }
        out.extend(words(&[65536, 0, 0, 0, 65536, 0, 0, 0, 0x4000_0000]));
        if tag == b"tkhd" {
            out.extend([0; 8]);
        }
        // no video dimensions
        else {
            out.extend([0; 24]);
            out.extend(2u32.to_be_bytes());
        }
        atom(w, tag, &out)
    }
}

fn description(w: &mut impl Write, config: Config) -> io::Result<()> {
    // As on the compatible version-0 sample entries, 2/16 are placeholders.
    // The full dapa box, including its header, carries the actual layout.
    let mut entry = words(&[0, 1, 0, 0, 0x0002_0010, 0, config.sample_rate() << 16]);
    entry.extend(config.cookie());
    let mut stsd = words(&[0, 1]);
    atom(&mut stsd, b"apac", &entry)?;
    atom(w, b"stsd", &stsd)
}

pub(super) fn movie<W: Write + Seek>(
    out: &mut W,
    config: Config,
    info: &StreamInfo,
    tables: impl FnOnce(&mut W) -> io::Result<()>,
) -> io::Result<()> {
    let clock = Timeline::new(config, info)?;
    // Conservative bound for stsz, chunk offsets, sync and group tables.
    let wide = info.packets > (u64::from(u32::MAX) - 4096) / 24;
    group(out, b"moov", wide, |out| {
        clock.write(out, b"mvhd")?;
        group(out, b"trak", wide, |out| {
            clock.write(out, b"tkhd")?;
            group(out, b"edts", false, |out| clock.write(out, b"elst"))?;
            group(out, b"mdia", wide, |out| {
                clock.write(out, b"mdhd")?;
                let mut hdlr = words(&[0, 0]);
                hdlr.extend(b"soun");
                hdlr.extend([0; 12]);
                hdlr.extend(b"APAC\0");
                atom(out, b"hdlr", &hdlr)?;
                group(out, b"minf", wide, |out| {
                    atom(out, b"smhd", &[0; 8])?;
                    group(out, b"dinf", false, |out| {
                        let mut dref = words(&[0, 1]);
                        atom(&mut dref, b"url ", &1u32.to_be_bytes())?;
                        atom(out, b"dref", &dref)
                    })?;
                    group(out, b"stbl", wide, |out| {
                        description(out, config)?;
                        tables(out)
                    })
                })
            })
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Layout;

    #[test]
    fn reserved_data_header_handles_both_sides_of_four_gib() {
        for bytes in [
            1,
            u64::from(u32::MAX) - 8,
            u64::from(u32::MAX) - 7,
            1 << 32,
            (1 << 40) + 131,
        ] {
            let mut header = Vec::new();
            mdat(&mut header, bytes).unwrap();
            assert_eq!(header.len(), 16);
            if bytes + 8 <= u64::from(u32::MAX) {
                assert_eq!(&header[4..8], b"free");
                assert_eq!(&header[12..16], b"mdat");
                assert_eq!(
                    u32::from_be_bytes(header[8..12].try_into().unwrap()) as u64,
                    bytes + 8
                );
            } else {
                assert_eq!(&header[..8], b"\0\0\0\x01mdat");
                assert_eq!(
                    u64::from_be_bytes(header[8..16].try_into().unwrap()),
                    bytes + 16
                );
            }
        }
        assert!(mdat(&mut Vec::new(), u64::MAX).is_err());
    }

    #[test]
    fn long_durations_switch_to_v1_without_rounding() {
        for packets in [
            2,
            (1 << 22) - 1,
            1 << 22,
            (1 << 22) + 13,
            u64::from(u32::MAX),
        ] {
            let media = packets * 1024;
            let valid = media - 1024 - 139;
            let info = StreamInfo {
                packets,
                valid_frames: valid,
                priming_frames: 1024,
                remainder_frames: 139,
                ..Default::default()
            };
            let clock = Timeline::new(Config::new(44100, Layout::Stereo).unwrap(), &info).unwrap();
            let long = media >= u64::from(u32::MAX);
            for (tag, short_offset) in [(b"mvhd", 16), (b"tkhd", 20), (b"mdhd", 16), (b"elst", 8)] {
                let mut data = Vec::new();
                clock.write(&mut data, tag).unwrap();
                assert_eq!(data[8], u8::from(long));
                let at = 8 + short_offset + if long && tag != b"elst" { 8 } else { 0 };
                let n = if long {
                    u64::from_be_bytes(data[at..at + 8].try_into().unwrap())
                } else {
                    u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as u64
                };
                assert_eq!(n, if tag == b"mdhd" { media } else { valid });
                if tag == b"elst" {
                    assert_eq!(&data[data.len() - 8..], &[0, 0, 4, 0, 0, 1, 0, 0]);
                }
            }
        }
    }
}
