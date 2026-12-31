//! Command line adapter. All input, speaker mapping and encoding live in the libraries.
use std::{
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
};

use clap::Parser;
use macinencode_apac_io::{
    Container, EncoderOptions, InputOptions, InputOrder, Layout, LayoutSource, PREROLL_INTERVAL,
    SampleFormat, TargetBitrate, encode_file_fast_start, encode_file_with_options,
};
use serde_json::{Value, json};

#[derive(Parser)]
#[command(
    version,
    about,
    after_help = "Examples:\n  mapac-enc input.wav -o track.caf\n  mapac-enc mix.wav -o track.m4a --bitrate 2048k --preroll\n  mapac-enc untagged.rf64 -o track.caf --input-layout 7.1.4 --input-order wave\n  mapac-enc source.caf -o track.caf --input-layout 5.1 --input-order L,R,C,LFE,Ls,Rs\n\nThe layout and order must agree with any existing speaker metadata.\nInput must be Int16, Int24 or Float32 at 44100 or 48000 Hz."
)]
struct Cli {
    /// Interleaved PCM in LPCM CAF, RIFF WAVE or RF64
    input: PathBuf,
    /// New .caf, .m4a or .mp4 file containing APAC audio, never overwritten
    #[arg(short = 'o', long, value_name = "FILE")]
    output: PathBuf,
    /// Layout for untagged input: mono, stereo, 5.1, 7.1, 7.1.4, 9.1.6 or 22.2
    #[arg(long, value_name = "LAYOUT")]
    input_layout: Option<Layout>,
    /// Input order: apac, wave or comma-separated speaker labels in file order
    #[arg(long, value_name = "ORDER")]
    input_order: Option<InputOrder>,
    /// Total average payload rate in bit/s, e.g. 2048000, 2048k or 2.048M (default: high-quality VBR)
    #[arg(long, value_name = "RATE")]
    bitrate: Option<TargetBitrate>,
    /// Embed the preceding packet every 75 packets, deferring oversized copies
    #[arg(long)]
    preroll: bool,
    /// Place the track index before audio without copying the payload (M4A/MP4 only)
    #[arg(long)]
    fast_start: bool,
}

fn run(args: Cli) -> io::Result<Value> {
    let options = InputOptions {
        layout: args.input_layout,
        order: args.input_order,
    };
    let encoding = EncoderOptions {
        bitrate: args.bitrate,
        preroll: args.preroll,
        ..EncoderOptions::default()
    };
    let (input, info) = if args.fast_start {
        encode_file_fast_start(&args.input, &args.output, &options, encoding)?
    } else {
        encode_file_with_options(&args.input, &args.output, &options, encoding)?
    };
    let layout = input.config.layout();
    let rate = input.config.sample_rate();
    let out = info.stream;
    let pre = out.preroll;
    let mut labels = vec![""; layout.channels()];
    for (i, &j) in input.source_indices.iter().enumerate() {
        labels[j] = layout.labels()[i];
    }
    let bps = out.payload_bytes as f64 * 8. * f64::from(rate) / out.valid_frames as f64;
    let reason = out.bitrate_miss_reason();
    if let (Some(r), Some(why)) = (out.bitrate, reason) {
        let _ = writeln!(
            io::stderr().lock(),
            "Warning: bitrate outside ±2% ({why}): target {} bit/s, actual {:.2} bit/s ({:+.3}%). Output saved.",
            r.target,
            r.actual_bps,
            r.deviation_percent
        );
    }
    let bitrate = json!({
        "mode":if out.bitrate.is_some() {"target_average"}else{"quality_vbr"},
        "passes":out.passes,"target_bps":out.bitrate.map(|r|r.target.bps()),
        "actual_bps":bps,"deviation_percent":out.bitrate.map(|r|r.deviation_percent),
        "met_target":out.bitrate.map(|r|r.met_target),"reason":reason
    });
    Ok(json!({
        "schema_version":1, "complete":true, "version":env!("CARGO_PKG_VERSION"),
        "input":{
            "container":match input.container{Container::Wav=>"wav",Container::Rf64=>"rf64",Container::Caf=>"caf"},
            "sample_format":match input.format{SampleFormat::Int16=>"int16",SampleFormat::Int24=>"int24",SampleFormat::Float32=>"float32"},
            "little_endian":input.little_endian,"slot_bytes":input.slot_bytes,"frames":input.frames,
            "layout_source":match input.layout_source{LayoutSource::File=>"file",LayoutSource::Conventional=>"conventional",LayoutSource::Explicit=>"explicit"},
            "labels":labels,"peak":out.input_peak
        },
        "sample_rate":rate,"channels":layout.channels(),"layout":layout.name(),
        "output":{
            "container":info.format.name(),"fast_start":args.fast_start,"codec":"apac","labels":layout.labels(),"layout_tag":layout.tag(),
            "source_channel_indices":input.source_indices,
            "valid_frames":out.valid_frames, "priming_frames":out.priming_frames,"remainder_frames":out.remainder_frames,
            "packets":out.packets,"payload_bytes":out.payload_bytes,"file_bytes":info.file_bytes,
            "window_counts":{"long":out.blocks[0],"start":out.blocks[1],"eight_short":out.blocks[2],"stop":out.blocks[3]},
            "bitrate":bitrate,
            "preroll":{
                "enabled":encoding.preroll,"interval_packets":PREROLL_INTERVAL,
                "refreshes":pre.refreshes,"first_packet":pre.first_packet,"last_packet":pre.last_packet,
                "min_interval":pre.min_interval,"max_interval":pre.max_interval,
                "last_interval":pre.last_interval,"embedded_bytes":pre.embedded_bytes,
                "delayed_refreshes":pre.delayed_refreshes,"skipped_packets":pre.skipped_packets,
                "oversized_outer":pre.oversized_outer,"pending":pre.pending
            },
            "tools":{
                "shared_pairs":out.tools.shared_pairs,"cac_pairs":out.tools.cac_pairs,
                "cac_bands":out.tools.cac_bands,"joint_pairs":out.tools.joint_pairs,
                "tns_channels":out.tools.tns_channels,"tns_windows":out.tools.tns_windows,
                "omitted_elements":out.tools.omitted_elements,
                "omitted_channel_windows":out.tools.omitted_blocks.iter().sum::<u64>()
            },
            "max_packet_bytes":out.max_packet_bytes, "average_payload_bps":bps
        }
    }))
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(value) => {
            if let Err(e) = writeln!(io::stdout().lock(), "{value}") {
                eprintln!("Audio saved but failed to write report: {e}");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            let _ = writeln!(
                io::stderr().lock(),
                "{}",
                json!({"schema_version":1,"complete":false,"error":e.to_string()})
            );
            ExitCode::FAILURE
        }
    }
}
