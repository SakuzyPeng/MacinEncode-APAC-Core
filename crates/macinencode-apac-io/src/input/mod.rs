//! Strict readers for uncompressed, interleaved CAF, RIFF WAVE and RF64.
mod caf;
mod layout;
mod wave;

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use crate::{Config, EncoderOptions, FileInfo, OutputFile, OutputFormat, RateAnalysis};
use layout::Channels;
pub use layout::{InputOptions, InputOrder, LayoutSource};
use macinencode_apac_core::Encoder;

const BLOCK: usize = 2048;
const MAX_CHUNKS: usize = 65536;
const MAX_CHANNELS: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Container {
    Caf,
    Wav,
    Rf64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleFormat {
    Int16,
    Int24,
    Float32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PcmInfo {
    pub container: Container,
    pub config: Config,
    pub format: SampleFormat,
    /// Bytes per stored sample, including any low-order WAVE padding.
    pub slot_bytes: usize,
    pub little_endian: bool,
    pub frames: u64,
    pub layout_source: LayoutSource,
    /// For each output channel, its zero-based source index.
    pub source_indices: Vec<usize>,
}

struct Header {
    container: Container,
    rate: u32,
    count: usize,
    format: SampleFormat,
    slot_bytes: usize,
    little_endian: bool,
    layout: Option<Channels>,
    offset: u64,
    bytes: u64,
}

fn invalid(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

fn read<const N: usize>(source: &mut impl Read) -> io::Result<[u8; N]> {
    let mut v = [0; N];
    source.read_exact(&mut v)?;
    Ok(v)
}

fn end_of(start: u64, length: u64, end: u64) -> io::Result<u64> {
    start
        .checked_add(length)
        .filter(|&pos| pos <= end)
        .ok_or_else(|| invalid("chunk extends past input"))
}
fn once<T>(slot: &mut Option<T>, value: T, field: &str) -> io::Result<()> {
    if slot.replace(value).is_some() {
        return Err(invalid(format!("duplicate {field}")));
    }
    Ok(())
}
fn sample_format(bits: u32, float: bool) -> io::Result<SampleFormat> {
    match (bits, float) {
        (16, false) => Ok(SampleFormat::Int16),
        (24, false) => Ok(SampleFormat::Int24),
        (32, true) => Ok(SampleFormat::Float32),
        _ => Err(invalid(
            "expected signed Int16, packed Int24 or Float32 PCM",
        )),
    }
}

impl SampleFormat {
    pub const fn width(self) -> usize {
        match self {
            Self::Int16 => 2,
            Self::Int24 => 3,
            Self::Float32 => 4,
        }
    }
    fn decode(self, s: &[u8], le: bool) -> f32 {
        // Integer conversion is exact: normalized 24-bit PCM fits in f32.
        match (self, le) {
            (Self::Int16, true) => f32::from(i16::from_le_bytes([s[0], s[1]])) / 32768.,
            (Self::Int16, false) => f32::from(i16::from_be_bytes([s[0], s[1]])) / 32768.,
            (Self::Int24, true) => i32::from_le_bytes([0, s[0], s[1], s[2]]) as f32 / 2147483648.,
            (Self::Int24, false) => i32::from_be_bytes([s[0], s[1], s[2], 0]) as f32 / 2147483648.,
            (Self::Float32, true) => f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
            (Self::Float32, false) => f32::from_be_bytes([s[0], s[1], s[2], s[3]]),
        }
    }
}

/// Reads bounded blocks in APAC speaker order. Format is identified by content.
pub struct PcmReader<R> {
    source: R,
    info: PcmInfo,
    position: u64,
    bytes: Vec<u8>,
    pcm: Vec<f32>,
    failed: bool,
}

impl<R: Read + Seek> PcmReader<R> {
    pub fn new(mut source: R, options: &InputOptions) -> io::Result<Self> {
        let end = source.seek(SeekFrom::End(0))?;
        source.rewind()?;
        let magic = read::<4>(&mut source)?;
        let h = match &magic {
            b"caff" => caf::parse(&mut source, end)?,
            b"RIFF" | b"RF64" => wave::parse(&mut source, end, &magic == b"RF64")?,
            _ => {
                return Err(invalid(
                    "unrecognized audio file; expected LPCM CAF, WAV or RF64",
                ));
            }
        };
        if !(1..=MAX_CHANNELS).contains(&h.count) {
            return Err(invalid("invalid channel count"));
        }
        let (channels, layout_source) = layout::resolve(h.container, h.count, h.layout, options)?;
        let config = Config::new(h.rate, channels.layout).map_err(|e| invalid(e.to_string()))?;
        let width = h.slot_bytes;
        let frame_bytes = (width * h.count) as u64;
        if h.bytes == 0 || !h.bytes.is_multiple_of(frame_bytes) {
            return Err(invalid("empty or partial PCM frame data"));
        }
        let info = PcmInfo {
            container: h.container,
            config,
            format: h.format,
            slot_bytes: width,
            little_endian: h.little_endian,
            frames: h.bytes / frame_bytes,
            layout_source,
            source_indices: channels.indices,
        };
        source.seek(SeekFrom::Start(h.offset))?;
        Ok(Self {
            source,
            info,
            position: 0,
            bytes: vec![0; BLOCK * h.count * width],
            pcm: vec![0.; BLOCK * h.count],
            failed: false,
        })
    }

    pub fn info(&self) -> &PcmInfo {
        &self.info
    }

    /// Returns an empty slice only at the end of valid input. A read failure
    /// leaves this reader unusable.
    pub fn read_block(&mut self) -> io::Result<&[f32]> {
        if self.failed {
            return Err(invalid("PCM reader previously failed"));
        }
        let n = (self.info.frames - self.position).min(BLOCK as u64) as usize;
        if n == 0 {
            return Ok(&[]);
        }
        self.failed = true;
        let format = self.info.format;
        let width = self.info.slot_bytes;
        let pad = width - format.width();
        let indices = &self.info.source_indices;
        let channels = indices.len();
        let used = n * channels;
        self.source.read_exact(&mut self.bytes[..used * width])?;
        for (i, (input, output)) in self.bytes[..used * width]
            .chunks_exact(channels * width)
            .zip(self.pcm[..used].chunks_exact_mut(channels))
            .enumerate()
        {
            for (&channel, v) in indices.iter().zip(output) {
                let slot = &input[channel * width..(channel + 1) * width];
                if pad != 0 && slot[..pad].iter().any(|&v| v != 0) {
                    return Err(invalid(format!(
                        "nonzero WAVE padding at frame {}, source channel {channel}",
                        self.position + i as u64
                    )));
                }
                *v = format.decode(&slot[pad..], self.info.little_endian);
                if !v.is_finite() {
                    return Err(invalid(format!(
                        "non-finite PCM at frame {}, source channel {channel}",
                        self.position + i as u64
                    )));
                }
            }
        }
        self.position += n as u64;
        self.failed = false;
        Ok(&self.pcm[..used])
    }
}

/// Encode PCM to CAF, M4A or MP4 according to the output extension.
pub fn encode_file(
    input: impl AsRef<Path>,
    output: impl AsRef<Path>,
    options: &InputOptions,
) -> io::Result<(PcmInfo, FileInfo)> {
    encode_file_with_options(input, output, options, EncoderOptions::default())
}

/// Encode from a file with explicit bitstream options. The layout and
/// sample rate still come from the validated input.
pub fn encode_file_with_options(
    input: impl AsRef<Path>,
    output: impl AsRef<Path>,
    options: &InputOptions,
    encoding: EncoderOptions,
) -> io::Result<(PcmInfo, FileInfo)> {
    encode(input.as_ref(), output.as_ref(), options, encoding, false)
}

/// Encode a regular PCM file into an M4A or MP4 with the index first.
/// This only changes the container. Existing destinations are never replaced.
pub fn encode_file_fast_start(
    input: impl AsRef<Path>,
    output: impl AsRef<Path>,
    options: &InputOptions,
    encoding: EncoderOptions,
) -> io::Result<(PcmInfo, FileInfo)> {
    encode(input.as_ref(), output.as_ref(), options, encoding, true)
}

fn encode(
    input: &Path,
    output: &Path,
    options: &InputOptions,
    encoding: EncoderOptions,
    fast_start: bool,
) -> io::Result<(PcmInfo, FileInfo)> {
    let format = OutputFormat::from_path(output)?;
    if fast_start && format == OutputFormat::Caf {
        return Err(invalid("fast-start requires M4A or MP4 output"));
    }
    let source = File::open(input)?;
    let before = source.metadata()?;
    if !before.is_file() {
        return Err(invalid("source must be a regular file"));
    }
    let path = crate::output::destination(output)?;
    let (mut pcm, encoder) = prepare(source, options, encoding)?;
    let mut writer =
        OutputFile::with_layout(path, encoder, format, fast_start.then_some(pcm.info.frames))?;
    loop {
        let buf = pcm.read_block()?;
        if buf.is_empty() {
            break;
        }
        writer.push(buf)?;
    }
    let after = pcm.source.metadata()?;
    if before.len() != after.len() || before.modified().ok() != after.modified().ok() {
        return Err(invalid("source changed while encoding"));
    }
    Ok((pcm.info, writer.finish()?))
}

/// Rewind the same handle after the scan. Reparse layout and trim, and
/// let the encoder verify the second pass's actual PCM at finish.
fn prepare<R: Read + Seek>(
    source: R,
    options: &InputOptions,
    encoding: EncoderOptions,
) -> io::Result<(PcmReader<R>, Encoder)> {
    let mut pcm = PcmReader::new(source, options)?;
    let cfg = pcm.info.config.with_options(encoding);
    let encoder = if let Some(target) = encoding.bitrate {
        let mut analysis = RateAnalysis::new(cfg, target);
        loop {
            let block = pcm.read_block()?;
            if block.is_empty() {
                break;
            }
            analysis.push(block).map_err(io::Error::other)?;
        }
        let second = PcmReader::new(pcm.source, options)?;
        if second.info != pcm.info {
            return Err(invalid("input format changed between encoding passes"));
        }
        pcm = second;
        analysis.finish().map_err(io::Error::other)?
    } else {
        Encoder::new(cfg)
    };
    pcm.info.config = cfg;
    Ok((pcm, encoder))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TargetBitrate;
    use std::io::Cursor;

    fn wav() -> Vec<u8> {
        let bytes = 10240u32;
        let mut file = b"RIFF".to_vec();
        file.extend((36 + bytes).to_le_bytes());
        file.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        file.extend(48000u32.to_le_bytes());
        file.extend(96000u32.to_le_bytes());
        file.extend(b"\x02\0\x10\0data");
        file.extend(bytes.to_le_bytes());
        file.resize(44 + bytes as usize, 0);
        file
    }

    #[test]
    fn changed_second_pass_never_publishes_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("out.caf");
        let options = EncoderOptions {
            bitrate: TargetBitrate::new(100000),
            ..Default::default()
        };
        let (mut input, encoder) =
            prepare(Cursor::new(wav()), &InputOptions::default(), options).unwrap();
        let mut out = OutputFile::with_encoder(dest.clone(), encoder, OutputFormat::Caf).unwrap();
        input.source.get_mut()[512] ^= 1;
        while input.position < input.info.frames {
            out.push(input.read_block().unwrap()).unwrap();
        }
        assert!(
            out.finish()
                .unwrap_err()
                .to_string()
                .contains("PCM changed")
        );
        assert!(!dest.exists());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn layout_and_format_are_checked_again_after_analysis() {
        struct Replacing(Cursor<Vec<u8>>, u32);
        impl Read for Replacing {
            fn read(&mut self, x: &mut [u8]) -> io::Result<usize> {
                self.0.read(x)
            }
        }
        impl Seek for Replacing {
            fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
                if pos == SeekFrom::End(0) {
                    self.1 += 1;
                    if self.1 == 2 {
                        self.0.get_mut()[24..28].copy_from_slice(&44100u32.to_le_bytes());
                        self.0.get_mut()[28..32].copy_from_slice(&88200u32.to_le_bytes());
                    }
                }
                self.0.seek(pos)
            }
        }
        let source = Replacing(Cursor::new(wav()), 0);
        let options = EncoderOptions {
            bitrate: TargetBitrate::new(123456),
            ..Default::default()
        };
        let e = prepare(source, &InputOptions::default(), options)
            .err()
            .unwrap();
        assert!(e.to_string().contains("format changed"), "{e}");
    }
}
