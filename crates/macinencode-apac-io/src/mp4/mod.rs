//! Bounded-memory, non-fragmented, single-track APAC in ISO BMFF.
mod boxes;
mod index;
mod prefix;

use crate::{Config, StreamInfo, caf::INDEX_BYTES};
use index::Index;
use macinencode_apac_core::{Encoder, Error};
use std::io::{self, Seek, SeekFrom, Write};
use tempfile::SpooledTempFile;

struct Payload<W> {
    writer: W,
    mdat: u64,
    front: Option<(u64, u64)>,
    index: Index,
}
impl<W: Write + Seek> Payload<W> {
    fn packet(&mut self, p: &[u8]) -> io::Result<()> {
        self.index.record(p.len(), p[0] >> 6 == 2)?;
        self.writer.write_all(p)
    }
    fn finish(mut self, config: Config, info: &StreamInfo) -> io::Result<W> {
        let w = &mut self.writer;
        let moov = w.stream_position()?;
        if moov.checked_sub(self.mdat + 16) != Some(info.payload_bytes) {
            return Err(io::Error::other("inconsistent MP4 payload size"));
        }
        if let Some((start, frames)) = self.front {
            if frames != info.valid_frames {
                return Err(io::Error::other("fast-start input duration changed"));
            }
            let mut prefix = prefix::Prefix::new(w, start, self.mdat + 16)?;
            boxes::movie(&mut prefix, config, info, |out| self.index.write(out))?;
            prefix.finish(info.payload_bytes)?;
            crate::output::finish_patch(w, moov)?;
        } else {
            w.seek(SeekFrom::Start(self.mdat))?;
            boxes::mdat(w, info.payload_bytes)?;
            crate::output::finish_patch(w, moov)?;
            boxes::movie(w, config, info, |out| self.index.write(out))?;
        }
        w.flush()?;
        Ok(self.writer)
    }
}

/// Single-pass encoder for an empty, seekable destination opened without append mode. The movie
/// metadata is appended after the audio. Discard partial output on error.
pub struct Mp4Encoder<W> {
    encoder: Encoder,
    payload: Payload<W>,
}
impl<W: Write + Seek> Mp4Encoder<W> {
    pub fn new(writer: W, config: Config) -> io::Result<Self> {
        Self::with_index(
            writer,
            Encoder::new(config),
            SpooledTempFile::new(INDEX_BYTES),
            SpooledTempFile::new(INDEX_BYTES),
            None,
        )
    }

    pub(crate) fn with_index(
        mut writer: W,
        encoder: Encoder,
        sizes: SpooledTempFile,
        sync: SpooledTempFile,
        frames: Option<u64>,
    ) -> io::Result<Self> {
        if writer.stream_position()? != 0 || writer.seek(SeekFrom::End(0))? != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "writer must be empty and start at zero",
            ));
        }
        // Match APAC audio-only files. On macOS 27.3 the presence of
        // "M4A " even as a compatible brand selected a reader which
        // rejected APAC. Both .m4a and .mp4 use the mp42 file type.
        boxes::atom(&mut writer, b"ftyp", b"mp42\0\0\0\0mp42isom")?;
        let start = writer.stream_position()?;
        let front = frames.map(|n| (start, n));
        let mdat = if let Some(n) = frames {
            let offset = start
                .checked_add(prefix::reservation(encoder.config(), n)?)
                .ok_or_else(boxes::size_error)?;
            writer.seek(SeekFrom::Start(offset))?
        } else {
            start
        };
        writer.write_all(&[0; 16])?;
        let index = Index::new(mdat + 16, sizes, sync);
        Ok(Self {
            encoder,
            payload: Payload {
                writer,
                mdat,
                front,
                index,
            },
        })
    }
    pub fn push(&mut self, pcm: &[f32]) -> Result<(), Error> {
        self.encoder.push(pcm, |p| self.payload.packet(p))
    }
    pub fn finish(mut self) -> Result<(W, StreamInfo), Error> {
        let cfg = self.encoder.config();
        let info = self.encoder.finish(|p| self.payload.packet(p))?;
        Ok((self.payload.finish(cfg, &info).map_err(Error::Sink)?, info))
    }
}
