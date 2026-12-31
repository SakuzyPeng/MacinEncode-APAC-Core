//! Independent, bounded-memory encoder for discrete APAC packets.
//!
//! A packet sink receives one access unit at a time. Use [Config::cookie] to
//! initialize it and [Encoder::finish] to retrieve the gapless playback window.
//!
//! ```
//! use macinencode_apac_core::{Config, Encoder, Layout};
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let config = Config::new(48_000, Layout::Stereo)?;
//! let cookie = config.cookie();
//! let mut encoder = Encoder::new(config);
//! let mut packets = Vec::new(); // For this short example only.
//! let mut sink = |packet: &[u8]| {
//!     packets.push(packet.to_vec());
//!     Ok(())
//! };
//! encoder.push(&[0.0; 480 * 2], &mut sink)?;
//! let info = encoder.finish(sink)?;
//! assert_eq!(info.valid_frames, 480);
//! assert_eq!(info.packets as usize, packets.len());
//! assert_eq!(&cookie[4..8], b"dapa");
//! # Ok(()) }
//! ```
#![forbid(unsafe_code)]

mod analysis;
mod bitrate;
mod bits;
mod cac;
mod config;
mod control;
mod mdct;
mod packet;
mod prepass;
mod preroll;
mod psy;
mod sq;
mod tns;
mod window;
mod tables {
    include!(concat!(env!("OUT_DIR"), "/tables.rs"));
}

pub use bitrate::{BitrateReport, TargetBitrate};
use bits::Bits;
pub use config::{CodingTools, Config, EncoderOptions, Layout};
pub use prepass::RateAnalysis;
pub use preroll::{PREROLL_INTERVAL, PrerollInfo};
use std::{fmt, io};
use window::Detector;

/// PCM frames per APAC access unit.
pub const FRAME: usize = 1024;

/// Invalid stream settings, malformed input or failure to deliver a packet.
/// Sample frame, packet and channel locations are zero-based.
#[derive(Debug)]
pub enum Error {
    SampleRate(u32),
    PartialFrame { samples: usize, channels: usize },
    Empty,
    InputChanged,
    NonFinite { frame: u64, channel: usize },
    OutOfRange { packet: u64, channel: usize },
    TooLong,
    Sink(io::Error),
    Failed,
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SampleRate(rate) => write!(f, "unsupported sample rate: {rate} Hz"),
            Self::PartialFrame { samples, channels } => write!(
                f,
                "{samples} samples do not form complete {channels}-channel PCM frames"
            ),
            Self::InputChanged => f.write_str("PCM changed between analysis and encoding"),
            Self::Empty => f.write_str("empty PCM input"),
            Self::NonFinite { frame, channel } => {
                write!(f, "non-finite PCM at frame {frame}, channel {channel}")
            }
            Self::OutOfRange { packet, channel } => write!(
                f,
                "unrepresentable SQ spectrum at packet {packet}, channel {channel}"
            ),
            Self::TooLong => f.write_str("stream exceeds representable length"),
            Self::Sink(e) => write!(f, "packet sink failed: {e}"),
            Self::Failed => f.write_str("encoder previously failed"),
        }
    }
}
impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Sink(e) => Some(e),
            _ => None,
        }
    }
}

/// Counts refer to outer packet decisions. A channel pair is one element.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ToolCounts {
    pub omitted_elements: u64,
    /// Pairs sharing the individual channel stream (ICS) header.
    pub shared_pairs: u64,
    /// Shared pairs using at least one non-identity rotation.
    pub cac_pairs: u64,
    /// Nonzero gain slots across all groups and channel pairs.
    pub cac_bands: u64,
    /// Channels with TNS and the corresponding number of filtered windows.
    pub tns_channels: u64,
    pub tns_windows: u64,
    /// Pairs with both TNS and non-identity CAC in the same element.
    pub joint_pairs: u64,
    /// Analyzed windows not transmitted, in the same order as StreamInfo::blocks.
    pub omitted_blocks: [u64; 4],
}

/// Actual stream measurements. All frame counts are per channel.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StreamInfo {
    /// Total input audio frames (one sample per channel).
    pub valid_frames: u64,
    /// Leading frames to discard once at playback.
    pub priming_frames: u32,
    /// Trailing frames to discard after the last valid frame.
    pub remainder_frames: u32,
    pub packets: u64,
    /// APAC packet bytes only, excluding configuration and container.
    pub payload_bytes: u64,
    pub max_packet_bytes: usize,
    /// Maximum absolute PCM input, possibly above 1.0.
    pub input_peak: f32,
    /// Counts across speakers: long, start, eight-short, stop.
    pub blocks: [u64; 4],
    pub tools: ToolCounts,
    pub preroll: PrerollInfo,
    /// None for unconstrained VBR. Computed only after draining both ends.
    pub bitrate: Option<BitrateReport>,
    /// One for streaming and high-quality VBR, two for preanalyzed encoding.
    pub passes: u8,
}

impl StreamInfo {
    /// A machine-readable diagnostic for a missed bitrate, independent of
    /// successful stream completion. Do not infer a particular speaker
    /// or a numerical failure from a remaining budget discrepancy.
    pub fn bitrate_miss_reason(&self) -> Option<&'static str> {
        let r = self.bitrate?;
        if r.met_target {
            return None;
        }
        Some(if self.input_peak == 0. {
            "silent_input"
        } else if self.valid_frames < (2 * FRAME) as u64 {
            "short_input"
        } else if r.deviation_percent > 0. {
            "budget_exceeded"
        } else {
            "budget_unused"
        })
    }
}

/// A single stream. PCM is interleaved in [Layout::labels] order.
/// Errors during a push are terminal: discard any packets already delivered.
pub struct Encoder {
    config: Config,
    pcm: Vec<[f32; FRAME * 3]>,
    detectors: Vec<Detector>,
    masking: Vec<psy::History>,
    ready: bool,
    filled: usize,
    info: StreamInfo,
    bits: Bits,
    frame: analysis::Frame,
    packet: packet::Packet,
    schedule: preroll::Schedule,
    rate: Option<control::Controller>,
    failed: bool,
}
impl Encoder {
    /// Start an independent stream with zeroed overlap and masking history.
    pub fn new(config: Config) -> Self {
        Self::with_plan(config, None)
    }

    fn with_plan(config: Config, plan: Option<prepass::Plan>) -> Self {
        Self {
            config,
            pcm: vec![[0.; 3 * FRAME]; config.layout().channels()],
            detectors: vec![Detector::default(); config.layout().channels()],
            masking: vec![psy::History::default(); config.layout().channels()],
            ready: false,
            filled: 0,
            info: StreamInfo {
                priming_frames: FRAME as u32,
                passes: if plan.is_some() { 2 } else { 1 },
                ..StreamInfo::default()
            },
            bits: Bits::default(),
            frame: analysis::Frame::new(config.sample_rate(), config.layout().channels()),
            packet: packet::Packet::new(config),
            schedule: preroll::Schedule::new(config),
            rate: config
                .options()
                .bitrate
                .map(|target| control::Controller::new(config, target, plan)),
            failed: false,
        }
    }
    pub fn config(&self) -> Config {
        self.config
    }

    /// Accept zero or more complete audio frames. A single call can deliver
    /// zero, one or many packets. Copy the bytes if they are needed later.
    /// One analysis hop of lookahead delays the first packet until 2,048
    /// frames have arrived or `finish` is called. Inputs retain their gain.
    pub fn push(
        &mut self,
        samples: &[f32],
        mut emit: impl FnMut(&[u8]) -> io::Result<()>,
    ) -> Result<(), Error> {
        if self.failed {
            return Err(Error::Failed);
        }
        self.failed = true;
        let channels = self.pcm.len();
        if !samples.len().is_multiple_of(channels) {
            return Err(Error::PartialFrame {
                samples: samples.len(),
                channels,
            });
        }
        if let Some(plan) = self.rate.as_mut().and_then(|r| r.plan.as_mut()) {
            plan.check_block(self.info.valid_frames, samples, channels)?;
        }
        for input in samples.chunks_exact(channels) {
            for (channel, (&v, x)) in input.iter().zip(&mut self.pcm).enumerate() {
                if !v.is_finite() {
                    return Err(Error::NonFinite {
                        frame: self.info.valid_frames,
                        channel,
                    });
                }
                self.info.input_peak = self.info.input_peak.max(v.abs());
                x[2 * FRAME + self.filled] = v;
            }
            self.filled += 1;
            self.info.valid_frames = self
                .info
                .valid_frames
                .checked_add(1)
                .ok_or(Error::TooLong)?;
            if self.filled == FRAME {
                self.advance(&mut emit)?;
            }
        }
        self.failed = false;
        Ok(())
    }

    /// Finish the sequence, padding a partial hop and draining the overlap.
    /// Even an exact multiple of 1024 input frames needs the last packet.
    /// One hop of lookahead is drained without extending the PCM timeline.
    pub fn finish(
        mut self,
        mut emit: impl FnMut(&[u8]) -> io::Result<()>,
    ) -> Result<StreamInfo, Error> {
        if self.failed {
            return Err(Error::Failed);
        }
        if let Some(plan) = self.rate.as_ref().and_then(|r| r.plan.as_ref()) {
            plan.verify(self.info.valid_frames)?;
        }
        if self.info.valid_frames == 0 {
            return Err(Error::Empty);
        }
        if self.filled != 0 {
            self.info.remainder_frames = (FRAME - self.filled) as u32;
            for pcm in &mut self.pcm {
                pcm[2 * FRAME + self.filled..].fill(0.);
            }
            self.advance(&mut emit)?;
        }
        // Drain the pending hop, then the lapped transform's tail. The
        // lookahead affects delivery time only; it is not extra priming.
        for _ in 0..2 {
            for pcm in &mut self.pcm {
                pcm[2 * FRAME..].fill(0.);
            }
            self.advance(&mut emit)?;
        }
        if let Some(target) = self.config.options().bitrate {
            self.info.bitrate = target.measure(
                self.config.sample_rate(),
                self.info.valid_frames,
                self.info.payload_bytes,
            );
        }
        Ok(self.info)
    }

    fn advance(&mut self, emit: &mut impl FnMut(&[u8]) -> io::Result<()>) -> Result<(), Error> {
        if self.ready {
            self.encode_packet(emit)?;
        } else {
            for (pcm, detector) in self.pcm.iter_mut().zip(&mut self.detectors) {
                detector.advance(&pcm[2 * FRAME..]);
            }
            self.ready = true;
        }
        if let Some(controller) = &mut self.rate {
            controller.advance(&self.pcm, self.filled);
        }
        // The lookahead becomes the right half of the next transform.
        // Measure only real samples, including on the final partial hop.
        for (pcm, state) in self.pcm.iter_mut().zip(&mut self.masking) {
            state.advance(&pcm[2 * FRAME..2 * FRAME + self.filled]);
            pcm.copy_within(FRAME.., 0);
        }
        self.filled = 0;
        Ok(())
    }

    fn encode_packet(
        &mut self,
        emit: &mut impl FnMut(&[u8]) -> io::Result<()>,
    ) -> Result<(), Error> {
        self.frame
            .analyze(&self.pcm, &mut self.detectors, &mut self.masking);
        if let Some(controller) = &mut self.rate {
            controller.choose(&self.frame, &self.info, &mut self.packet)
        } else {
            self.packet.choose(&self.frame)
        }
        .map_err(|channel| Error::OutOfRange {
            packet: self.info.packets,
            channel,
        })?;
        // Check the exact aligned size *after* choosing the main frame.
        let outer_bytes = self.packet.bytes(self.schedule.embedded().len());
        self.packet
            .write(&self.frame, self.schedule.fit(outer_bytes), &mut self.bits);
        for ch in &self.frame.channels {
            self.info.blocks[ch.block as usize] += 1;
        }
        let bytes = self.bits.bytes();
        emit(bytes).map_err(Error::Sink)?;
        self.packet.record(&self.frame, &mut self.info.tools);
        self.schedule
            .record(self.info.packets, bytes, &mut self.info.preroll);
        self.info.packets += 1;
        self.info.payload_bytes = self
            .info
            .payload_bytes
            .checked_add(bytes.len() as u64)
            .ok_or(Error::TooLong)?;
        self.info.max_packet_bytes = self.info.max_packet_bytes.max(bytes.len());
        Ok(())
    }
}
