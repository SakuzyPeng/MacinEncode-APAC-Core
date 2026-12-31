//! Publication is the last operation. A source, encoder or sink failure drops
//! both the unpublished output and its optional spilled indices.
use std::fs;
use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::{CafEncoder, Config, Mp4Encoder, StreamInfo, caf::INDEX_BYTES};
use macinencode_apac_core::Encoder;
use tempfile::{Builder, NamedTempFile, SpooledTempFile};

/// Return to the end of the file after rewriting a reserved header.
/// Append mode accepts seeks but redirects writes to EOF, even through a BufWriter.
pub(crate) fn finish_patch(writer: &mut (impl Write + Seek), end: u64) -> io::Result<()> {
    writer.flush()?;
    if writer.seek(SeekFrom::End(0))? != end {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "writer must support in-place header updates, disable append mode",
        ));
    }
    Ok(())
}

/// Output selected by extension. M4A and MP4 both carry one mp42 APAC track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    Caf,
    M4a,
    Mp4,
}

impl OutputFormat {
    pub fn from_path(path: impl AsRef<Path>) -> io::Result<Self> {
        match path.as_ref().extension().and_then(|s| s.to_str()) {
            Some(ext) if ext.eq_ignore_ascii_case("caf") => Ok(Self::Caf),
            Some(ext) if ext.eq_ignore_ascii_case("m4a") => Ok(Self::M4a),
            Some(ext) if ext.eq_ignore_ascii_case("mp4") => Ok(Self::Mp4),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "output must have a .caf, .m4a or .mp4 extension",
            )),
        }
    }
    pub const fn name(self) -> &'static str {
        match self {
            Self::Caf => "caf",
            Self::M4a => "m4a",
            Self::Mp4 => "mp4",
        }
    }
}

/// A complete output file, including the measured payload and playback window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FileInfo {
    pub format: OutputFormat,
    pub stream: StreamInfo,
    pub file_bytes: u64,
}

pub(crate) fn destination(path: &Path) -> io::Result<PathBuf> {
    let path = std::path::absolute(path)?;
    match fs::symlink_metadata(&path) {
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "output already exists",
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    Ok(path)
}

type Writer = BufWriter<NamedTempFile>;
enum Sink {
    Caf(CafEncoder<Writer>),
    Mp4(Mp4Encoder<Writer>),
}

/// Atomic, streaming CAF or audio-only MP4/M4A writer. With a target
/// bitrate, this incremental API uses the single-pass controller.
pub struct OutputFile {
    path: PathBuf,
    format: OutputFormat,
    sink: Sink,
}
impl OutputFile {
    pub fn create(path: impl AsRef<Path>, config: Config) -> io::Result<Self> {
        let format = OutputFormat::from_path(&path)?;
        Self::with_encoder(destination(path.as_ref())?, Encoder::new(config), format)
    }

    /// Write MP4/M4A with its movie index before the audio. Input is still
    /// single pass. The exact PCM frame count is required before the first
    /// packet and checked before publication.
    pub fn create_fast_start(
        path: impl AsRef<Path>,
        config: Config,
        frames: u64,
    ) -> io::Result<Self> {
        let format = OutputFormat::from_path(&path)?;
        Self::with_layout(
            destination(path.as_ref())?,
            Encoder::new(config),
            format,
            Some(frames),
        )
    }

    pub(crate) fn with_encoder(
        path: PathBuf,
        encoder: Encoder,
        format: OutputFormat,
    ) -> io::Result<Self> {
        Self::with_layout(path, encoder, format, None)
    }
    pub(crate) fn with_layout(
        path: PathBuf,
        encoder: Encoder,
        format: OutputFormat,
        front_frames: Option<u64>,
    ) -> io::Result<Self> {
        if front_frames.is_some() && format == OutputFormat::Caf {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "fast-start requires M4A or MP4 output",
            ));
        }
        let dir = path.parent().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "missing output directory")
        })?;
        let tmp = Builder::new().prefix(".mapac-enc-").tempfile_in(dir)?;
        let writer = BufWriter::with_capacity(64 * 1024, tmp);
        let index = || SpooledTempFile::new_in(INDEX_BYTES, dir);
        let sink = match format {
            OutputFormat::Caf => Sink::Caf(CafEncoder::with_index(writer, encoder, index())?),
            OutputFormat::M4a | OutputFormat::Mp4 => Sink::Mp4(Mp4Encoder::with_index(
                writer,
                encoder,
                index(),
                index(),
                front_frames,
            )?),
        };
        Ok(Self { path, format, sink })
    }
    /// Add complete, interleaved frames in APAC speaker order.
    pub fn push(&mut self, pcm: &[f32]) -> io::Result<()> {
        match &mut self.sink {
            Sink::Caf(e) => e.push(pcm),
            Sink::Mp4(e) => e.push(pcm),
        }
        .map_err(io::Error::other)
    }
    /// Drain pending frames, synchronize, then publish without replacing an
    /// existing destination (even if created after the initial check).
    pub fn finish(self) -> io::Result<FileInfo> {
        let (writer, stream) = match self.sink {
            Sink::Caf(e) => e.finish(),
            Sink::Mp4(e) => e.finish(),
        }
        .map_err(io::Error::other)?;
        let tmp = writer.into_inner().map_err(|e| e.into_error())?;
        tmp.as_file().sync_all()?;
        let file_bytes = tmp.as_file().metadata()?.len();
        tmp.persist_noclobber(self.path).map_err(|e| e.error)?;
        Ok(FileInfo {
            format: self.format,
            stream,
            file_bytes,
        })
    }
}

/// Explicit CAF writer retained for callers that manage their own file names.
pub struct CafFile(OutputFile);
impl CafFile {
    pub fn create(path: impl AsRef<Path>, config: Config) -> io::Result<Self> {
        OutputFile::with_encoder(
            destination(path.as_ref())?,
            Encoder::new(config),
            OutputFormat::Caf,
        )
        .map(Self)
    }
    pub fn push(&mut self, pcm: &[f32]) -> io::Result<()> {
        self.0.push(pcm)
    }
    pub fn finish(self) -> io::Result<FileInfo> {
        self.0.finish()
    }
}
