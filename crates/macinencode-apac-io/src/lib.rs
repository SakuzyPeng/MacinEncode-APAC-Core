//! Streaming PCM input and APAC CAF/M4A/MP4 output. [encode_file] uses the same
//! layout checks, conversion, packet encoder and atomic file publication as
//! the CLI.
//!
//! ```no_run
//! use macinencode_apac_io::{encode_file, InputOptions};
//! # fn main() -> std::io::Result<()> {
//! let (source, output) = encode_file("input.wav", "result.caf", &InputOptions::default())?;
//! assert_eq!(source.frames, output.stream.valid_frames);
//! # Ok(()) }
//! ```
mod caf;
mod input;
mod mp4;
mod output;
pub use caf::CafEncoder;
pub use input::{
    Container, InputOptions, InputOrder, LayoutSource, PcmInfo, PcmReader, SampleFormat,
    encode_file, encode_file_fast_start, encode_file_with_options,
};
pub use macinencode_apac_core::{
    BitrateReport, CodingTools, Config, EncoderOptions, Layout, PREROLL_INTERVAL, PrerollInfo,
    RateAnalysis, StreamInfo, TargetBitrate, ToolCounts,
};
pub use mp4::Mp4Encoder;
pub use output::{CafFile, FileInfo, OutputFile, OutputFormat};
