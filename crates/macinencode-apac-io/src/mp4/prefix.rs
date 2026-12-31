//! A bounded seekable view of a newly reserved file prefix. The movie
//! writer can backpatch its own boxes without seeking into audio.
use super::{boxes, index};
use crate::{Config, StreamInfo};
use macinencode_apac_core::FRAME;
use std::io::{self, Cursor, Seek, SeekFrom, Write};

pub(super) fn reservation(config: Config, frames: u64) -> io::Result<u64> {
    let packets = frames.div_ceil(FRAME as u64) + 1;
    let count = u32::try_from(packets).map_err(|_| boxes::size_error())?;
    let info = StreamInfo {
        packets,
        valid_frames: frames,
        priming_frames: FRAME as u32,
        remainder_frames: ((packets - 1) * FRAME as u64 - frames) as u32,
        ..Default::default()
    };
    // Only the fixed boxes and cookie go into the cursor. Its duration
    // and header widths are the exact ones used by the final writer.
    let mut fixed = Cursor::new(Vec::new());
    boxes::movie(&mut fixed, config, &info, |_| Ok(()))?;
    // Always leave room for a complete free box, even with all wide offsets.
    Ok(fixed.position() + index::reserved_bytes(count, config.options().preroll) + 8)
}

pub(super) struct Prefix<'a, W> {
    dst: &'a mut W,
    start: u64,
    capacity: u64,
    pos: u64,
    end: u64,
}

impl<'a, W: Write + Seek> Prefix<'a, W> {
    pub fn new(dst: &'a mut W, start: u64, end: u64) -> io::Result<Self> {
        dst.seek(SeekFrom::Start(start))?;
        Ok(Self {
            dst,
            start,
            capacity: end.checked_sub(start).ok_or_else(boxes::size_error)?,
            pos: 0,
            end: 0,
        })
    }

    pub fn finish(mut self, payload: u64) -> io::Result<()> {
        let header = if payload <= u64::from(u32::MAX) - 8 {
            8
        } else {
            16
        };
        let space = self
            .capacity
            .checked_sub(self.end + header)
            .ok_or_else(boxes::size_error)?;
        // This single free box absorbs both unused index bytes and any
        // space left by the short mdat header. Unwritten gaps are zero.
        let body = space.checked_sub(8).ok_or_else(boxes::size_error)?;
        if space > u64::from(u32::MAX) || self.pos != self.end {
            return Err(boxes::size_error());
        }
        boxes::start(&mut self, b"free", body)?;
        self.seek(SeekFrom::Start(self.capacity - header))?;
        boxes::start(&mut self, b"mdat", payload)?;
        if self.pos != self.capacity {
            return Err(boxes::size_error());
        }
        Ok(())
    }
}

impl<W: Write> Write for Prefix<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() as u64 > self.capacity - self.pos {
            return Err(boxes::size_error());
        }
        let n = self.dst.write(bytes)?;
        self.pos += n as u64;
        self.end = self.end.max(self.pos);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.dst.flush()
    }
}
impl<W: Seek> Seek for Prefix<'_, W> {
    fn seek(&mut self, at: SeekFrom) -> io::Result<u64> {
        let pos = match at {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::Current(n) => self.pos.checked_add_signed(n),
            SeekFrom::End(n) => self.end.checked_add_signed(n),
        }
        .filter(|n| *n <= self.capacity)
        .ok_or_else(boxes::size_error)?;
        if self.dst.seek(SeekFrom::Start(self.start + pos))? != self.start + pos {
            return Err(boxes::size_error());
        }
        self.pos = pos;
        Ok(pos)
    }
    fn stream_position(&mut self) -> io::Result<u64> {
        Ok(self.pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Layout;
    #[test]
    fn cannot_overwrite_the_first_packet() {
        let mut dst = Cursor::new(vec![0xaa; 80]);
        let mut head = Prefix::new(&mut dst, 8, 40).unwrap();
        assert!(head.seek(SeekFrom::Start(33)).is_err());
        assert!(head.write_all(&[0; 33]).is_err());
        head.write_all(&[0; 26]).unwrap();
        assert!(head.finish(40).is_err());
        assert_eq!(&dst.into_inner()[40..], &[0xaa; 40]);
    }
    #[test]
    fn reserve_without_allocating_per_sample() {
        let cfg = Config::new(48000, Layout::Surround714)
            .unwrap()
            .with_preroll(true);
        assert!(reservation(cfg, 0).is_err());
        assert!(reservation(cfg, u64::MAX).is_err());
        let bytes = reservation(cfg, 48000 * 3600).unwrap();
        assert!((700000..800000).contains(&bytes));
        assert!(reservation(cfg, (u64::from(u32::MAX) - 1) * 1024).is_ok());
    }
}
