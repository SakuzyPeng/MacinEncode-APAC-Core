//! Each refresh is decoded from a new, self-contained CAF as well as in
//! sequence. This prevents reads from packet zero from masking a bad copy.
use super::{Config, Layout, StreamInfo, mapac, unpack};
use macinencode_apac_core::{Encoder, FRAME};
use std::fs;

fn packets(cfg: Config, x: &[f32]) -> (Vec<Vec<u8>>, StreamInfo) {
    encode(Encoder::new(cfg), x)
}

fn encode(mut enc: Encoder, x: &[f32]) -> (Vec<Vec<u8>>, StreamInfo) {
    let mut data = Vec::new();
    let mut sink = |p: &[u8]| {
        data.push(p.to_owned());
        Ok(())
    };
    enc.push(x, &mut sink).unwrap();
    let info = enc.finish(sink).unwrap();
    (data, info)
}

// Minimal independent remux with explicit priming for the three timelines.
fn caf(cfg: Config, packets: &[Vec<u8>], skip: usize, frames: usize) -> Vec<u8> {
    let mut file = b"caff\0\x01\0\0".to_vec();
    let mut chunk = |tag: &[u8; 4], body: &[u8]| {
        file.extend(tag);
        file.extend((body.len() as u64).to_be_bytes());
        file.extend(body);
    };
    let mut desc = f64::from(cfg.sample_rate()).to_be_bytes().to_vec();
    desc.extend(b"apac");
    for v in [0, 0, 1024, cfg.layout().channels() as u32, 0] {
        desc.extend(v.to_be_bytes());
    }
    chunk(b"desc", &desc);
    let mut chan = cfg.layout().tag().to_be_bytes().to_vec();
    chan.extend([0; 8]);
    chunk(b"chan", &chan);
    chunk(b"kuki", &cfg.cookie());
    let mut table = (packets.len() as u64).to_be_bytes().to_vec();
    table.extend((frames as u64).to_be_bytes());
    table.extend((skip as u32).to_be_bytes());
    table.extend(((packets.len() * FRAME - skip - frames) as u32).to_be_bytes());
    let mut data = vec![0; 4];
    for p in packets {
        let n = p.len();
        assert!(n < 1 << 21);
        if n >= 1 << 14 {
            table.push((n >> 14) as u8 | 128);
        }
        if n >= 1 << 7 {
            table.push((n >> 7) as u8 | 128);
        }
        table.push((n & 127) as u8);
        data.extend(p);
    }
    chunk(b"pakt", &table);
    chunk(b"data", &data);
    file
}

fn source(n: usize, frames: usize) -> Vec<f32> {
    let mut rng = 2026u32;
    (0..n * frames)
        .map(|i| {
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            let t = i / n;
            if (73 * FRAME..75 * FRAME).contains(&t) {
                // A sudden drop protects this exact pair of overlapping hops.
                (rng as i32 as f32) * 2e-12
            } else {
                (rng as i32 as f32) * 1.5e-10
            }
        })
        .collect()
}

#[test]
fn selected_packets_embed_the_actual_predecessor() {
    let cfg = Config::new(48000, Layout::Stereo)
        .unwrap()
        .with_preroll(true);
    let (stream, s) = packets(cfg, &source(2, 162 * FRAME + 149));
    let mut last = 0;
    let mut count = 0;
    let mut delayed = 0;
    for (i, p) in stream.iter().enumerate() {
        let due = i - last >= 75;
        let fits = due && stream[i - 1].len() <= 4096;
        assert_eq!(p[0] >> 6, if fits { 2 } else { 1 }, "packet {i}");
        if fits {
            let n = (u32::from_be_bytes([0, p[0], p[1], p[2]]) >> 3 & 65535) as usize;
            assert_eq!(&p[3..3 + n], stream[i - 1]);
            last = i;
            count += 1;
        } else if due {
            delayed += 1;
        }
    }
    assert_eq!(s.preroll.refreshes, count);
    assert_eq!(s.preroll.skipped_packets, delayed);
    assert_eq!(s.preroll.last_packet, Some(last as u64));
    assert_eq!(count, 2);
}

#[test]
#[ignore = "requires external mapac and, on macOS, AudioToolbox"]
fn terminal_refresh_preserves_the_last_active_hop() {
    use macinencode_apac_core::{RateAnalysis, TargetBitrate};
    let cfg = Config::new(48000, Layout::Mono).unwrap().with_preroll(true);
    let mut pcm = vec![0.; 75 * FRAME];
    let mut seed = 42_u32;
    for sample in &mut pcm[50 * FRAME..] {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        *sample = seed as i32 as f32 * 1.4e-10;
    }
    let mut scan = RateAnalysis::new(cfg, TargetBitrate::new(256000).unwrap());
    scan.push(&pcm).unwrap();
    let (packets, info) = encode(scan.finish().unwrap(), &pcm);
    assert!(info.bitrate.unwrap().met_target);
    assert_eq!(info.preroll.last_packet, Some(75));
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("tail.caf"), caf(cfg, &packets, FRAME, pcm.len())).unwrap();
    for backend in ["decode-sq", "decode"] {
        if backend == "decode" && !cfg!(target_os = "macos") {
            continue;
        }
        mapac(
            root,
            &[
                backend,
                "tail.caf",
                "--out",
                backend,
                "--frames",
                &pcm.len().to_string(),
            ],
        );
        let y = unpack(root, backend, cfg, pcm.len());
        let mut signal = 0.;
        let mut error = 0.;
        for (&original, &decoded) in pcm.iter().zip(&y).rev().take(FRAME) {
            signal += f64::from(original).powi(2);
            error += f64::from(original - decoded).powi(2);
        }
        let snr = 10. * (signal / error).log10();
        assert!(snr > 35., "{backend} last hop SNR {snr}");
    }
}

#[test]
#[ignore = "requires external mapac and, on macOS, AudioToolbox"]
fn start_on_refresh_matches_actual_previous_hop_and_continuous_decoding() {
    let frames = 158 * FRAME + 17;
    for (rate, layout) in [
        (44100, Layout::Stereo),
        (48000, Layout::Stereo),
        (48000, Layout::Surround714),
    ] {
        let n = layout.channels();
        let cfg = Config::new(rate, layout).unwrap();
        let mut x = source(n, frames);
        if rate == 44100 {
            x.fill(0.);
            for t in (0..frames).step_by(547) {
                x[t * n] = 0.3;
            }
        }
        let (regular, _) = packets(cfg, &x);
        let (stream, info) = packets(cfg.with_preroll(true), &x);
        let stats = info.preroll;
        eprintln!("{rate} {layout}: {stats:?}");
        assert_eq!(stats.refreshes, 2);
        assert_eq!(stats.last_interval, Some(75));
        if rate == 44100 {
            assert_eq!(
                (stats.first_packet, stats.last_packet),
                (Some(75), Some(150))
            );
        } else {
            assert!(stats.skipped_packets > 0);
            assert_eq!(stats.delayed_refreshes, 1);
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("all.caf"), caf(cfg, &stream, FRAME, frames)).unwrap();
        fs::write(root.join("plain.caf"), caf(cfg, &regular, FRAME, frames)).unwrap();
        mapac(root, &["decode-sq", "plain.caf", "--out", "plain"]);
        let reference = unpack(root, "plain", cfg, frames);
        for (i, p) in stream.iter().enumerate() {
            if p[0] >> 6 != 2 {
                continue;
            }
            let cold = format!("cold{i}.caf");
            let warm = format!("warm{i}.caf");
            let span = 3 * FRAME;
            fs::write(root.join(&cold), caf(cfg, &stream[i..i + 3], 0, span)).unwrap();
            fs::write(
                root.join(&warm),
                caf(cfg, &regular[i - 1..i + 3], FRAME, span),
            )
            .unwrap();
        }
        #[cfg(target_os = "macos")]
        mapac(
            root,
            &[
                "dump",
                "all.caf",
                "--out",
                "packet-data",
                "--packets",
                &stream.len().to_string(),
            ],
        );
        #[cfg(target_os = "macos")]
        for i in [stats.first_packet.unwrap(), stats.last_packet.unwrap()] {
            let output = format!("scan{i}.jsonl");
            mapac(
                root,
                &[
                    "parse-packets",
                    "packet-data",
                    "--depth",
                    "channels",
                    "--output",
                    &output,
                    "--start-packet",
                    &(i - 1).to_string(),
                    "--packets",
                    "3",
                ],
            );
            let lines = fs::read_to_string(root.join(&output)).unwrap();
            assert_eq!(lines.lines().count(), 3);
            for (j, line) in lines.lines().enumerate() {
                let row: serde_json::Value = serde_json::from_str(line).unwrap();
                let r = &row["report"];
                assert_eq!(r["packet_complete"], true);
                assert_eq!(r["embedded_preroll"].is_object(), j == 1);
                if j == 1 {
                    let inner = &r["embedded_preroll"]["report"];
                    assert_eq!(inner["packet_complete"], true);
                    assert_eq!(inner["packet_bytes"], regular[i as usize - 1].len());
                }
            }
        }
        for backend in ["decode-sq", "decode"] {
            if backend == "decode" && !cfg!(target_os = "macos") {
                continue;
            }
            let check = |name: &str, start: usize, len: usize| {
                let folder = format!("{name}-{backend}");
                let file = format!("{name}.caf");
                mapac(
                    root,
                    &[
                        backend,
                        &file,
                        "--out",
                        &folder,
                        "--frames",
                        &len.to_string(),
                    ],
                );
                let got = unpack(root, &folder, cfg, len);
                for (j, (&x, &y)) in got.iter().zip(&reference[start * n..]).enumerate() {
                    if backend == "decode-sq" {
                        assert_eq!(x.to_bits(), y.to_bits(), "{name} {j}");
                    } else {
                        assert!(
                            (x - y).abs() <= 1e-6 + 1e-5 * x.abs(),
                            "{name} {j}: {x} {y}"
                        );
                    }
                }
            };
            check("all", 0, frames);
            for i in [
                stats.first_packet.unwrap() as usize,
                stats.last_packet.unwrap() as usize,
            ] {
                for kind in ["cold", "warm"] {
                    check(&format!("{kind}{i}"), (i - 1) * FRAME, 3 * FRAME);
                }
            }
        }
    }
}

#[test]
#[ignore = "requires external mapac and, on macOS, AudioToolbox"]
fn mp4_random_access_uses_actual_refresh_after_a_delay() {
    use macinencode_apac_io::OutputFile;
    let cfg = Config::new(48000, Layout::Surround714)
        .unwrap()
        .with_preroll(true);
    let frames = 158 * FRAME + 17;
    let n = cfg.layout().channels();
    let pcm = source(n, frames);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut out = OutputFile::create(root.join("in.m4a"), cfg).unwrap();
    out.push(&pcm).unwrap();
    let stats = out.finish().unwrap().stream.preroll;
    let first = stats.first_packet.unwrap() as usize;
    let last = stats.last_packet.unwrap() as usize;
    assert!(first > 75 && last == first + 75);
    mapac(root, &["decode-sq", "in.m4a", "--out", "linear"]);
    let reference = unpack(root, "linear", cfg, frames);
    for packet in [75, first, last] {
        #[cfg(target_os = "macos")]
        {
            let folder = format!("deps-{packet}");
            mapac(
                root,
                &[
                    "dump",
                    "in.m4a",
                    "--out",
                    &folder,
                    "--start-packet",
                    &packet.to_string(),
                    "--packets",
                    "1",
                ],
            );
            let desc: serde_json::Value =
                serde_json::from_slice(&fs::read(root.join(folder).join("packets.jsonl")).unwrap())
                    .unwrap();
            let external = u32::from(packet == 75);
            assert_eq!(desc["roll_distance"]["value"], external);
            assert_eq!(
                desc["dependency"]["value"]["preroll_packet_count"],
                external
            );
        }
        for backend in ["decode-sq", "decode"] {
            if backend == "decode" && !cfg!(target_os = "macos") {
                continue;
            }
            let valid = (packet - 1) * FRAME;
            for start in [valid - 17, valid, valid + 19] {
                let folder = format!("{backend}-{start}");
                let at = start.to_string();
                let mut args = vec![
                    backend,
                    "in.m4a",
                    "--out",
                    &folder,
                    "--start-frame",
                    &at,
                    "--frames",
                    "1227",
                ];
                if backend == "decode-sq" {
                    args.extend(["--access", "fast"]);
                }
                mapac(root, &args);
                let got = unpack(root, &folder, cfg, 1227);
                for (&x, &y) in got.iter().zip(&reference[start * n..]) {
                    if backend == "decode-sq" {
                        assert_eq!(x.to_bits(), y.to_bits());
                    } else {
                        assert!((x - y).abs() <= 1e-6 + 1e-5 * x.abs(), "{start}: {x} {y}");
                    }
                }
            }
        }
    }
}
