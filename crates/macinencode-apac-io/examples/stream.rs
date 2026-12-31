//! Simulate a live PCM source by forwarding blocks without a duration hint.
//! Usage: stream input.caf output.caf 2048k [--preroll]
use macinencode_apac_io::{InputOptions, OutputFile, PcmReader, TargetBitrate};
use std::{env, error::Error, fs::File};

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    let input = args.next().ok_or("missing source file")?;
    let output = args.next().ok_or("missing output CAF")?;
    let rate = args.next().ok_or("missing target bitrate")?;
    let target: TargetBitrate = rate.to_str().ok_or("invalid bitrate")?.parse()?;
    let preroll = match args.next() {
        Some(arg) if arg == "--preroll" => true,
        Some(_) => return Err("expected --preroll".into()),
        None => false,
    };
    if args.next().is_some() {
        return Err("extra argument".into());
    }
    let mut source = PcmReader::new(File::open(input)?, &InputOptions::default())?;
    let config = source
        .info()
        .config
        .with_bitrate(target)
        .with_preroll(preroll);
    let mut encoder = OutputFile::create(output, config)?;
    loop {
        let pcm = source.read_block()?;
        if pcm.is_empty() {
            break;
        }
        encoder.push(pcm)?;
    }
    let file = encoder.finish()?;
    let info = file.stream;
    let rate = info.bitrate.expect("target configured");
    if !rate.met_target {
        eprintln!(
            "Warning: average bitrate deviation {:+.2}%",
            rate.deviation_percent
        );
    }
    println!(
        "{}",
        serde_json::json!({
            "valid_frames":info.valid_frames,
            "packets":info.packets,
            "priming_frames":info.priming_frames,
            "remainder_frames":info.remainder_frames,
            "payload_bytes":info.payload_bytes,
            "average_payload_bps":rate.actual_bps,
            "target_bps":rate.target.bps(),
            "deviation_percent":rate.deviation_percent,
            "met_target":rate.met_target,
            "refreshes":info.preroll.refreshes,
            "cac_pairs":info.tools.cac_pairs,
            "tns_channels":info.tools.tns_channels
        })
    );
    Ok(())
}
