use std::io::{self, Seek, SeekFrom, Write};

use crate::{Config, StreamInfo};
use macinencode_apac_core::{Encoder, Error, FRAME};
use tempfile::SpooledTempFile;

pub(crate) const INDEX_BYTES: usize = 1024 * 1024;

fn chunk(out: &mut impl Write, tag: &[u8; 4], size: u64) -> io::Result<()> {
    let size = i64::try_from(size).map_err(|_| io::Error::other("CAF chunk too large"))?;
    out.write_all(tag)?;
    out.write_all(&size.to_be_bytes())
}

fn header(out: &mut (impl Write + Seek), config: Config) -> io::Result<u64> {
    out.write_all(b"caff\0\x01\0\0")?;
    chunk(out, b"desc", 32)?;
    out.write_all(&f64::from(config.sample_rate()).to_be_bytes())?;
    out.write_all(b"apac")?;
    for value in [0, 0, FRAME as u32, config.layout().channels() as u32, 0] {
        out.write_all(&value.to_be_bytes())?;
    }
    chunk(out, b"chan", 12)?;
    out.write_all(&config.layout().tag().to_be_bytes())?;
    out.write_all(&[0; 8])?;
    let cookie = config.cookie();
    chunk(out, b"kuki", cookie.len() as u64)?;
    out.write_all(&cookie)?;
    let offset = out.stream_position()?;
    chunk(out, b"data", 0)?;
    out.write_all(&[0; 4])?;
    Ok(offset)
}

fn write_size(index: &mut impl Write, size: usize) -> io::Result<()> {
    // CAF uses big-endian base-128 packet lengths, without leading zero groups.
    let mut tmp = [0; 10];
    let mut pos = 9;
    tmp[pos] = (size & 127) as u8;
    let mut n = size >> 7;
    while n != 0 {
        pos -= 1;
        tmp[pos] = 128 | (n & 127) as u8;
        n >>= 7;
    }
    index.write_all(&tmp[pos..])
}

struct Payload<W> {
    writer: W,
    offset: u64,
    sizes: SpooledTempFile,
}
impl<W: Write + Seek> Payload<W> {
    fn packet(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.writer.write_all(bytes)?;
        write_size(&mut self.sizes, bytes.len())
    }
    fn finish(mut self, info: StreamInfo) -> io::Result<W> {
        let out = &mut self.writer;
        let index_bytes = self.sizes.stream_position()?;
        let chunk_len = index_bytes
            .checked_add(24)
            .ok_or_else(|| io::Error::other("packet index overflow"))?;
        chunk(out, b"pakt", chunk_len)?;
        out.write_all(&info.packets.to_be_bytes())?;
        out.write_all(
            &i64::try_from(info.valid_frames)
                .map_err(|_| io::Error::other("CAF duration overflow"))?
                .to_be_bytes(),
        )?;
        out.write_all(&info.priming_frames.to_be_bytes())?;
        out.write_all(&info.remainder_frames.to_be_bytes())?;
        self.sizes.rewind()?;
        if io::copy(&mut self.sizes, out)? != index_bytes {
            return Err(io::Error::other("incomplete packet index"));
        }
        let end = out.stream_position()?;
        out.seek(SeekFrom::Start(self.offset))?;
        chunk(
            out,
            b"data",
            info.payload_bytes
                .checked_add(4)
                .ok_or_else(|| io::Error::other("CAF data length overflow"))?,
        )?;
        crate::output::finish_patch(out, end)?;
        Ok(self.writer)
    }
}

/// APAC encoder coupled to a seekable CAF sink. Until `finish` succeeds the
/// bytes are incomplete. Use an empty writer positioned at byte zero without append mode.
pub struct CafEncoder<W> {
    encoder: Encoder,
    payload: Payload<W>,
}
impl<W: Write + Seek> CafEncoder<W> {
    pub fn new(writer: W, config: Config) -> io::Result<Self> {
        Self::with_index(
            writer,
            Encoder::new(config),
            SpooledTempFile::new(INDEX_BYTES),
        )
    }
    pub(crate) fn with_index(
        mut writer: W,
        encoder: Encoder,
        sizes: SpooledTempFile,
    ) -> io::Result<Self> {
        if writer.stream_position()? != 0 || writer.seek(SeekFrom::End(0))? != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "writer must be empty and start at zero",
            ));
        }
        let offset = header(&mut writer, encoder.config())?;
        Ok(Self {
            encoder,
            payload: Payload {
                writer,
                offset,
                sizes,
            },
        })
    }
    pub fn push(&mut self, pcm: &[f32]) -> Result<(), Error> {
        self.encoder.push(pcm, |p| self.payload.packet(p))
    }
    pub fn finish(mut self) -> Result<(W, StreamInfo), Error> {
        let info = self.encoder.finish(|p| self.payload.packet(p))?;
        Ok((self.payload.finish(info).map_err(Error::Sink)?, info))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lengths() {
        for (n, expected) in [
            (1, &[1][..]),
            (127, &[127]),
            (128, &[129, 0]),
            (16383, &[255, 127]),
            (16384, &[129, 128, 0]),
            (65536, &[132, 128, 0]),
        ] {
            let mut wire = Vec::new();
            write_size(&mut wire, n).unwrap();
            assert_eq!(wire, expected);
        }
    }
}

#[cfg(test)]
mod spill_tests {
    use super::*;
    use crate::Layout;
    use std::io::Cursor;
    fn render(limit: usize) -> (Vec<u8>, bool) {
        let mut w = CafEncoder::with_index(
            Cursor::new(Vec::new()),
            Encoder::new(Config::new(48000, Layout::Stereo).unwrap()),
            SpooledTempFile::new(limit),
        )
        .unwrap();
        w.push(&[0.; 8192]).unwrap();
        let rolled = w.payload.sizes.is_rolled();
        (w.finish().unwrap().0.into_inner(), rolled)
    }
    #[test]
    fn identical_index_in_memory_and_on_disk() {
        let (disk, true) = render(2) else {
            panic!("index did not spill")
        };
        let (mem, false) = render(100) else {
            panic!("unexpected spill")
        };
        assert_eq!(disk, mem);
    }
    #[test]
    fn missing_spill_directory_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let sizes = SpooledTempFile::new_in(0, dir.path().join("no-such-directory"));
        let mut w = CafEncoder::with_index(
            Cursor::new(Vec::new()),
            Encoder::new(Config::new(48000, Layout::Stereo).unwrap()),
            sizes,
        )
        .unwrap();
        assert!(w.push(&[0.; 8192]).is_err());
        assert!(w.finish().is_err());
    }
}
