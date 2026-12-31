//! Optional black-box tests. The encoder crates do not link to either decoder.
use macinencode_apac_io::{CafEncoder, CodingTools, Config, Layout, StreamInfo};
use serde_json::Value;
use std::{f64::consts::TAU, fs, path::Path, process::Command};

fn mapac(root: &Path, args: &[&str]) -> Value {
    let bin =
        std::env::var_os("MAPAC").expect("set MAPAC to the absolute path of the mapac executable");
    let result = Command::new(bin)
        .args(args)
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{args:?}: {} {}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).unwrap()
}

fn unpack(root: &Path, name: &str, cfg: Config, frames: usize) -> Vec<f32> {
    let dir = root.join(name);
    let meta: Value = serde_json::from_slice(&fs::read(dir.join("pcm.json")).unwrap()).unwrap();
    assert_eq!(meta["complete"], true);
    assert_eq!(meta["frames"], frames);
    assert_eq!(
        meta["sample_rate"].as_f64(),
        Some(f64::from(cfg.sample_rate()))
    );
    assert_eq!(meta["layout"]["value"]["tag"], cfg.layout().tag());
    let raw = fs::read(dir.join("pcm.f32le")).unwrap();
    assert_eq!(raw.len(), frames * cfg.layout().channels() * 4);
    raw.as_chunks::<4>()
        .0
        .iter()
        .map(|s| f32::from_le_bytes(*s))
        .collect()
}

fn roundtrip(cfg: Config, pcm: &[f32]) -> (StreamInfo, Vec<f32>) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let frames = pcm.len() / cfg.layout().channels();
    let mut enc =
        CafEncoder::new(fs::File::create_new(root.join("test.caf")).unwrap(), cfg).unwrap();
    for chunk in pcm.chunks(479 * cfg.layout().channels()) {
        enc.push(chunk).unwrap();
    }
    let (_, info) = enc.finish().unwrap();
    mapac(root, &["decode-sq", "test.caf", "--out", "rust"]);
    let decoded = unpack(root, "rust", cfg, frames);
    if cfg!(target_os = "macos") {
        mapac(
            root,
            &[
                "decode",
                "test.caf",
                "--out",
                "native",
                "--frames",
                &(frames + 1024).to_string(),
            ],
        );
        let _native = unpack(root, "native", cfg, frames);
        let report = mapac(root, &["compare", "native/pcm.json", "rust/pcm.json"]);
        assert_eq!(report["layout_verified"], true);
        assert_eq!(report["passed"], true);
    }
    (info, decoded)
}

#[test]
#[ignore = "requires external mapac and, on macOS, AudioToolbox"]
fn stereo() {
    let cfg = Config::new(48000, Layout::Stereo).unwrap();
    for kind in ["silence", "tones", "sweep", "impulses"] {
        let mut pcm = vec![0.; 48000 * 2];
        for (n, frame) in pcm.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let t = n as f64 / 48000.;
            for (ch, sample) in frame.iter_mut().enumerate() {
                *sample = match kind {
                    "tones" => (0.18 * (TAU * t * [997., 1543.][ch]).sin()) as f32,
                    "sweep" => {
                        (0.18 * (TAU * t * [60. + 8970. * t, 18000. - 8970. * t][ch]).sin()) as f32
                    }
                    "impulses" if [ch, 1023 + ch, 15001 + ch, 47999 - ch].contains(&n) => 0.5,
                    _ => 0.,
                };
            }
        }
        let (info, y) = roundtrip(cfg, &pcm);
        assert_eq!(info.valid_frames, 48000);
        assert_eq!(
            info.packets * 1024,
            info.valid_frames + u64::from(info.priming_frames) + u64::from(info.remainder_frames)
        );
        let error: f64 = pcm
            .iter()
            .zip(&y)
            .map(|(&a, &b)| f64::from(a - b).powi(2))
            .sum();
        let energy: f64 = pcm.iter().map(|&z| f64::from(z).powi(2)).sum();
        if energy == 0. {
            assert_eq!(error, 0.);
        } else {
            let snr = 10. * (energy / error).log10();
            eprintln!("{kind}: {snr:.3} dB; {info:?}");
            // Loose guard for gross misalignment, swapped channels or gain errors.
            assert!(snr > 25.);
        }
    }
}

#[test]
#[ignore = "requires external mapac and, on macOS, AudioToolbox"]
fn gapless_boundaries() {
    let cfg = Config::new(48000, Layout::Stereo).unwrap();
    for n in [1, 1023, 1024, 1025, 10781] {
        let mut x = vec![0.; n * 2];
        x[0] = 0.65;
        x[n * 2 - 1] = -0.55;
        let (info, y) = roundtrip(cfg, &x);
        assert_eq!(info.valid_frames, n as u64);
        assert!((y[0] - x[0]).abs() < 0.01, "first impulse at {n}");
        assert!(
            (y[n * 2 - 1] - x[n * 2 - 1]).abs() < 0.01,
            "last impulse at {n}"
        );
    }
}

#[test]
#[ignore = "requires external mapac and, on macOS, AudioToolbox"]
fn seek_inside_stream() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let cfg = Config::new(48000, Layout::Stereo).unwrap();
    let mut enc =
        CafEncoder::new(fs::File::create_new(root.join("test.caf")).unwrap(), cfg).unwrap();
    for j in 0..47 {
        let mut x = [0.; 2048];
        for (i, y) in x.iter_mut().enumerate() {
            *y = (0.12 * (TAU * (j * 2048 + i) as f64 * 493. / 96000.).sin()) as f32;
        }
        enc.push(&x).unwrap();
    }
    enc.finish().unwrap();
    for backend in ["decode-sq", "decode"] {
        if backend == "decode" && !cfg!(target_os = "macos") {
            continue;
        }
        mapac(
            root,
            &[backend, "test.caf", "--out", backend, "--frames", "48128"],
        );
        let all = unpack(root, backend, cfg, 48128);
        for start in [1023, 1024, 20577, 47128] {
            let name = format!("{backend}-{start}");
            mapac(
                root,
                &[
                    backend,
                    "test.caf",
                    "--out",
                    &name,
                    "--start-frame",
                    &start.to_string(),
                    "--frames",
                    "1000",
                ],
            );
            let slice = unpack(root, &name, cfg, 1000);
            assert!(
                slice
                    .iter()
                    .zip(&all[2 * start..])
                    .all(|(x, y)| (x - y).abs() <= 1e-6 + 1e-5 * y.abs()),
                "{backend}: {start}"
            );
        }
    }
}

#[test]
#[ignore = "requires external mapac and, on macOS, AudioToolbox"]
fn layout_solo() {
    for layout in Layout::ALL {
        let n = layout.channels();
        for rate in [44100, 48000] {
            let cfg = Config::new(rate, layout).unwrap();
            let mut pcm = vec![0.; (3072 * n + 147) * n];
            for (ch, &label) in layout.labels().iter().enumerate() {
                let hz = if label == "LFE3" {
                    83.
                } else if label.starts_with("LFE") {
                    53.
                } else {
                    631. + ch as f64 * 176.
                };
                for i in 0..2048 {
                    let fade = (i.min(2047 - i) as f64 / 64.).min(1.);
                    pcm[(ch * 3072 + i) * n + ch] =
                        (0.29 * fade * (TAU * hz * i as f64 / f64::from(rate)).sin()) as f32;
                }
            }
            let (info, y) = roundtrip(cfg, &pcm);
            assert_eq!(info.valid_frames as usize * n, pcm.len());
            for (ch, label) in layout.labels().iter().enumerate() {
                let signal = ch * 3072 * n;
                let mut desired = 0.;
                let mut err = 0.;
                let mut leakage = 0_f32;
                for (a, b) in y[signal..signal + 2048 * n]
                    .chunks_exact(n)
                    .zip(pcm[signal..].chunks_exact(n))
                {
                    desired += b[ch] * b[ch];
                    err += (a[ch] - b[ch]).powi(2);
                    for (i, v) in a.iter().enumerate() {
                        if i != ch {
                            leakage = leakage.max(v.abs());
                        }
                    }
                }
                assert!(
                    err < desired * 1e-3,
                    "{layout} {rate} {label} wrong speaker or level"
                );
                assert_eq!(leakage, 0., "{layout} {rate} {label}");
            }
            eprintln!("verified {layout} at {rate}: {n} isolated signals");
        }
    }
}

#[test]
#[ignore = "requires external mapac and, on macOS, AudioToolbox"]
fn dense_222() {
    let mut seed = 381905777_u32;
    let x: Vec<f32> = (0..24 * 5305)
        .map(|_| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed as i32) as f32 / 2_147_483_648. * 0.32
        })
        .collect();
    let (info, _) = roundtrip(Config::new(48000, Layout::Surround222).unwrap(), &x);
    eprintln!("22.2 maximum packet size: {} bytes", info.max_packet_bytes);
    assert!(info.max_packet_bytes > 16384);
}

#[test]
#[ignore = "requires external mapac and, on macOS, AudioToolbox"]
fn distinct_short_window_content() {
    let n = 13 * 1024 + 77;
    let mut x = vec![0.; n * 2];
    for j in 0..8 {
        // Different position, polarity and level in every 128-sample interval.
        x[2 * (4 * 1024 + 128 * j + 11 * j)] =
            (j + 1) as f32 * if j % 2 == 0 { 0.08 } else { -0.09 };
    }
    for idx in [1023, 1024, 3072, 8000, n - 1] {
        x[2 * idx + 1] = -0.6;
    }
    let (info, y) = roundtrip(Config::new(44100, Layout::Stereo).unwrap(), &x);
    assert!(info.blocks.iter().all(|&n| n > 0));
    assert_eq!(info.blocks.iter().sum::<u64>(), info.packets * 2);
    let max = x
        .iter()
        .zip(&y)
        .map(|(a, b)| (a - b).abs())
        .fold(0., f32::max);
    assert!(max < 0.01, "peak delta {max}");
}

// Found during qualification of the 16-channel downward sweep. An otherwise
// loud penultimate hop can hide a much quieter final partial hop in the
// long-window masking estimate. Retain the exact failure as a regression.
#[test]
#[ignore = "requires external mapac and, on macOS, AudioToolbox"]
fn fading_partial_hop() {
    let n = 18 * 1024 + 3;
    let mut pcm = Vec::with_capacity(n * 16);
    for i in 0..n {
        let t = i as f64 / 48000.;
        let end = (n - 1) as f64 / 48000.;
        let a = (0.22 * (TAU * t * (155. + (19921. - 155.) * t / (2. * end))).sin()) as f32;
        let b = (0.22 * (TAU * t * (19921. + (155. - 19921.) * t / (2. * end))).sin()) as f32;
        for _ in 0..8 {
            pcm.extend([a, b]);
        }
    }
    let (_, decoded) = roundtrip(Config::new(48000, Layout::Surround916).unwrap(), &pcm);
    for channel in 0..16 {
        let mut signal = 0.;
        let mut residual = 0.;
        for i in n - 3..n {
            let j = i * 16 + channel;
            signal += pcm[j] * pcm[j];
            residual += (decoded[j] - pcm[j]).powi(2);
        }
        let db = 10. * (signal / residual).log10();
        assert!(db >= 35., "channel {channel} final 3 samples: {db} dB");
    }
}

#[test]
#[ignore = "requires external mapac and, on macOS, AudioToolbox"]
fn quiet_noise_after_a_level_drop() {
    // Keep the prefix identical while the first quiet hop crosses the
    // partial/full boundary, then move it into the middle of the stream.
    let start = 20 * 1024;
    let mut seed = 22u32;
    let pcm: Vec<_> = (0..start + 3 * 1024)
        .map(|i| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let sample = (seed as i32) as f32 / 2_147_483_648. * 0.85;
            if i < start { sample } else { sample * 0.06 }
        })
        .collect();
    for rate in [44100, 48000] {
        let cfg = Config::new(rate, Layout::Mono).unwrap();
        for tail in [1023, 1024, 1025, 3072] {
            let (_, y) = roundtrip(cfg, &pcm[..start + tail]);
            let range = start..start + tail.min(1024);
            let mut signal = 0.;
            let mut residual = 0.;
            for i in range {
                signal += f64::from(pcm[i]).powi(2);
                residual += f64::from(y[i] - pcm[i]).powi(2);
            }
            let db = 10. * (signal / residual).log10();
            assert!(db >= 35., "{rate} Hz, tail {tail}: {db} dB");
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires mapac dump with AudioToolbox"]
fn parse_every_channel_element() {
    use std::io::{BufRead, BufReader};
    for layout in Layout::ALL {
        for rate in [44100, 48000] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let cfg = Config::new(rate, layout).unwrap();
            let mut enc =
                CafEncoder::new(fs::File::create_new(root.join("test.caf")).unwrap(), cfg).unwrap();
            let channels = layout.channels();
            let mut input = vec![0.; channels * 7000];
            for c in 0..channels {
                for burst in 0..8 {
                    input[(2087 + 128 * burst + c) * channels + c] = (burst + 1) as f32 * 0.07;
                }
            }
            if channels >= 2 {
                for i in 4000..7000 {
                    let x = ((i * 71 % 509) as f32 - 254.) / 512.;
                    input[i * channels] = x;
                    input[i * channels + 1] = -x;
                }
            }
            enc.push(&input).unwrap();
            let info = enc.finish().unwrap().1;
            mapac(root, &["dump", "test.caf", "--out", "packets"]);
            let summary = mapac(
                root,
                &[
                    "parse-packets",
                    "packets",
                    "--depth",
                    "channels",
                    "--output",
                    "scan.jsonl",
                ],
            );
            assert_eq!(summary["channel_packets_complete"], info.packets);
            assert_eq!(summary["complete"], true);
            let mut windows = [0u64; 4];
            let mut omitted = 0;
            let (mut shared, mut active, mut bands) = (0, 0, 0);
            let (mut shaped, mut filtered, mut joint) = (0, 0, 0);
            let mut bytes = 0;
            let reader = BufReader::new(fs::File::open(root.join("scan.jsonl")).unwrap());
            for line in reader.lines() {
                let value: Value = serde_json::from_str(&line.unwrap()).unwrap();
                let report = &value["report"];
                assert_eq!(report["channel_labels"], serde_json::json!(layout.labels()));
                assert_eq!(report["packet_complete"], true);
                let size = report["packet_bytes"].as_u64().unwrap();
                assert_eq!(report["stop_bit_offset"], size * 8);
                bytes += size;
                for element in report["elements"].as_array().unwrap() {
                    assert_eq!(element["element_complete"], true);
                    if element["present"] == false {
                        omitted += 1;
                        assert!(element["coding_type"].is_null());
                        assert!(element["channels"].as_array().unwrap().is_empty());
                        continue;
                    }
                    assert_eq!(element["coding_type"], 0);
                    let mut rotated = false;
                    if element["shared_ics"] == true {
                        shared += 1;
                        let nonzero = element["cac"]["gain_indices"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .flat_map(|g| g.as_array().unwrap())
                            .filter(|gain| gain.as_u64().unwrap() != 0)
                            .count();
                        rotated = nonzero > 0;
                        active += u64::from(rotated);
                        bands += nonzero as u64;
                    } else {
                        assert!(element["cac"].is_null());
                    }
                    let before = shaped;
                    let tns = element["tns"].as_array().unwrap();
                    if element["configuration"]["kind"] == "lfe" {
                        assert!(tns.is_empty());
                    }
                    for f in tns {
                        if f["present"] == true {
                            shaped += 1;
                            for win in f["windows"].as_array().unwrap() {
                                for filter in win["filters"].as_array().unwrap() {
                                    filtered += 1;
                                    assert!(filter["order"].as_u64().unwrap() > 0);
                                    assert!(
                                        filter["start_line"].as_u64() < filter["end_line"].as_u64()
                                    );
                                }
                            }
                        }
                    }
                    joint += u64::from(rotated && shaped > before);
                    if let Some(ext) = element["bwe2"]["channels"].as_array() {
                        assert!(ext.iter().all(|f| f["active"] == false));
                    }
                    for ch in element["channels"].as_array().unwrap() {
                        let block = ch["ics"]["block_type"].as_u64().unwrap();
                        windows[block as usize] += 1;
                    }
                }
            }
            assert!(info.blocks.iter().all(|&n| n > 0));
            assert_eq!(shared, info.tools.shared_pairs);
            assert_eq!(active, info.tools.cac_pairs);
            assert_eq!(bands, info.tools.cac_bands);
            assert_eq!(shaped, info.tools.tns_channels);
            assert_eq!(filtered, info.tools.tns_windows);
            assert_eq!(joint, info.tools.joint_pairs);
            if channels >= 2 {
                assert!(active > 0);
            }
            assert_eq!(omitted, info.tools.omitted_elements);
            for (i, count) in windows.iter().enumerate() {
                assert_eq!(count + info.tools.omitted_blocks[i], info.blocks[i]);
            }
            assert_eq!(bytes, info.payload_bytes);
        }
    }
}

#[test]
#[ignore = "requires external mapac and, on macOS, AudioToolbox"]
fn omitted_elements_keep_tails_and_silent_partners() {
    for layout in Layout::ALL {
        let config = Config::new(48000, layout).unwrap();
        let n = layout.channels();
        let mut x = vec![0.; n * (11 * 1024 + 1)];
        for t in [2047, 8189, 11 * 1024] {
            x[t * n] = 0.47;
        }
        let (explicit, reference) = roundtrip(config.with_tools(CodingTools::INDEPENDENT), &x);
        let mut tools = CodingTools::INDEPENDENT;
        tools.omit_silence = true;
        let (omitted, pcm) = roundtrip(config.with_tools(tools), &x);
        assert_eq!(reference, pcm, "{layout}");
        assert!(omitted.payload_bytes < explicit.payload_bytes);
        assert!(omitted.tools.omitted_elements > 0);
        assert_eq!(omitted.blocks, explicit.blocks);
        assert!(
            pcm.chunks_exact(n)
                .all(|row| row[1..].iter().all(|&s| s == 0.))
        );
    }
}

#[test]
#[ignore = "requires external mapac and, on macOS, AudioToolbox"]
fn shared_ics_cac_saves_bits_and_protects_each_speaker() {
    for rate in [44100, 48000] {
        let base = Config::new(rate, Layout::Stereo)
            .unwrap()
            .with_tools(CodingTools::INDEPENDENT);
        let coupled = base.with_tools(CodingTools {
            cac: true,
            ..CodingTools::INDEPENDENT
        });
        let (empty, zero) = roundtrip(coupled, &vec![0.; 10240]);
        assert_eq!(empty.tools.shared_pairs, empty.packets);
        assert_eq!(empty.tools.cac_bands, 0);
        assert!(zero.iter().all(|x| *x == 0.));
        for multiplier in [1., -1., 0.5, -0.70795, 0.01] {
            let mut seed = 1u32;
            let mut x = Vec::new();
            for i in 0..12541 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let v = (seed as i32 as f32) * 1.3e-10;
                x.extend([v, v * multiplier + if i == 6910 { 0.05 } else { 0. }]);
            }
            let (original, _) = roundtrip(base, &x);
            let (selected, y) = roundtrip(coupled, &x);
            if multiplier == 0.01 {
                assert_eq!(selected.tools.cac_pairs, 0);
            } else {
                assert!(selected.tools.cac_pairs > 0);
                assert!(selected.payload_bytes < original.payload_bytes);
            }
            for ch in 0..2 {
                let (mut signal, mut err) = (0., 0.);
                for j in (ch..x.len()).step_by(2) {
                    signal += f64::from(x[j]).powi(2);
                    err += f64::from(y[j] - x[j]).powi(2);
                }
                let db = 10. * (signal / err).log10();
                assert!(db >= 45., "{rate} {ch} {multiplier} {db}");
            }
        }
    }
}

#[test]
#[ignore = "requires external mapac and, on macOS, AudioToolbox"]
fn tns_alone_and_after_inverse_cac() {
    // Periodic broadband attacks are predictable across adjacent MDCT lines.
    let mut seed = 175u32;
    let mut pcm = Vec::new();
    for t in 0..(24 * 1024 + 413) {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let v = if t % 512 <= 180 {
            (seed as i32 as f32) * 2e-10
        } else {
            0.
        };
        pcm.extend([v, -v]);
    }
    for rate in [44100, 48000] {
        for cac in [false, true] {
            let mut plain = CodingTools::INDEPENDENT;
            plain.cac = cac;
            let base = Config::new(rate, Layout::Stereo).unwrap();
            let (reference, _) = roundtrip(base.with_tools(plain), &pcm);
            let (selected, output) =
                roundtrip(base.with_tools(CodingTools { tns: true, ..plain }), &pcm);
            assert!(selected.tools.tns_windows > 0);
            assert_eq!(selected.tools.joint_pairs > 0, cac);
            assert!(selected.payload_bytes < reference.payload_bytes);
            for ch in 0..2 {
                let power: f64 = pcm
                    .iter()
                    .skip(ch)
                    .step_by(2)
                    .map(|&v| f64::from(v).powi(2))
                    .sum();
                let error: f64 = output
                    .iter()
                    .zip(&pcm)
                    .skip(ch)
                    .step_by(2)
                    .map(|(&v, &x)| f64::from(v - x).powi(2))
                    .sum();
                assert!(10. * (power / error).log10() >= 45.);
            }
            eprintln!(
                "{rate} Hz CAC {cac}: {} -> {} bytes, {} filters",
                reference.payload_bytes, selected.payload_bytes, selected.tools.tns_windows
            );
        }
    }
}

#[path = "interop/preroll.rs"]
mod preroll;

#[test]
#[ignore = "requires external mapac and, on macOS, AudioToolbox"]
fn variable_bitrate_dual_decode_across_layouts() {
    use macinencode_apac_core::TargetBitrate;
    let mut state = 42u32;
    for layout in Layout::ALL {
        let n = layout.channels();
        let mut x = Vec::new();
        for t in 0..(48000 + 19) {
            for j in 0..n {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                let base = 0.28 * (TAU * (175. + 60. * j as f64) * t as f64 / 48000.).sin() as f32;
                let value = base + state as i32 as f32 * 1.5e-11;
                x.push(if j == 3 { 0. } else { value });
            }
        }
        let bps = 238000 * n as u32;
        let cfg = Config::new(48000, layout)
            .unwrap()
            .with_bitrate(TargetBitrate::new(bps).unwrap());
        let (info, pcm) = roundtrip(cfg, &x);
        let rate = info.bitrate.unwrap();
        assert!(rate.met_target, "{layout} {rate:?}");
        for ch in 0..n {
            let mut signal = 0.;
            let mut residual = 0.;
            for i in (ch..x.len()).step_by(n) {
                signal += f64::from(x[i]).powi(2);
                residual += f64::from(x[i] - pcm[i]).powi(2);
            }
            if ch == 3 {
                assert_eq!(residual, 0.);
            } else {
                assert!(residual < signal * 0.001, "{layout} channel {ch}");
            }
        }
    }
}

#[path = "interop/mp4.rs"]
mod mp4;

#[test]
#[ignore = "requires external mapac and, on macOS, AudioToolbox"]
fn rate_control_retains_detail_below_the_vbr_noise_floor() {
    use macinencode_apac_io::TargetBitrate;
    let cfg = Config::new(48000, Layout::Stereo)
        .unwrap()
        .with_bitrate(TargetBitrate::new(640000).unwrap());
    let mut rng = 851u32;
    let mut pcm = Vec::new();
    for frame in 0..96000 {
        for ch in 0..2 {
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            let scale = match (frame, ch) {
                (0..60000, _) => 1.7e-10,
                (_, 0) => 2.3e-17,
                _ => 0.,
            };
            pcm.push(rng as i32 as f32 * scale);
        }
    }
    let (result, y) = roundtrip(cfg, &pcm);
    assert!(result.bitrate.unwrap().met_target, "{result:?}");
    let mut signal = 0.;
    let mut error = 0.;
    // Skip the overlap at the level change. Check that the added bits
    // encode the very quiet signal without filling its silent partner.
    for i in (64000 * 2..pcm.len()).step_by(2) {
        assert_eq!(y[i + 1], 0.);
        signal += f64::from(pcm[i]).powi(2);
        error += f64::from(pcm[i] - y[i]).powi(2);
    }
    assert!(
        error < signal * 0.001,
        "quiet SNR {}",
        10. * (signal / error).log10()
    );
}

#[test]
#[ignore = "requires external mapac and, on macOS, AudioToolbox"]
fn two_pass_protects_isolated_onsets_at_a_fixed_rate() {
    use macinencode_apac_io::{
        EncoderOptions, InputOptions, TargetBitrate, encode_file_with_options,
    };
    // A single sharp peak has very low hop RMS compared with the dense
    // background that follows it. Verify both the attack and its bit cost.
    let frames = 122 * 1024 + 373;
    let mut samples = vec![0_i16; frames];
    samples[2048] = 20800;
    let mut seed = 66291_u32;
    for sample in &mut samples[6144..] {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        *sample = (seed >> 18) as i16 - 8192;
    }
    for rate in [44100_u32, 48000] {
        let cfg = Config::new(rate, Layout::Mono).unwrap();
        let mut wave = b"RIFF".to_vec();
        let bytes = (2 * frames) as u32;
        wave.extend((36 + bytes).to_le_bytes());
        wave.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        wave.extend(rate.to_le_bytes());
        wave.extend((rate * 2).to_le_bytes());
        wave.extend(b"\x02\0\x10\0data");
        wave.extend(bytes.to_le_bytes());
        wave.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
        for (target, limit) in [(128_000, 0.005), (192_000, 0.001)] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path();
            let src = root.join("source.wav");
            fs::write(&src, &wave).unwrap();
            let opts = EncoderOptions {
                bitrate: TargetBitrate::new(target),
                ..Default::default()
            };
            let (_, info) =
                encode_file_with_options(src, root.join("out.caf"), &InputOptions::default(), opts)
                    .unwrap();
            assert_eq!(info.stream.passes, 2);
            assert!(info.stream.bitrate.unwrap().met_target);
            for mode in ["decode-sq", "decode"] {
                if mode == "decode" && !cfg!(target_os = "macos") {
                    continue;
                }
                mapac(
                    root,
                    &[
                        mode,
                        "out.caf",
                        "--out",
                        mode,
                        "--frames",
                        &frames.to_string(),
                    ],
                );
                let y = unpack(root, mode, cfg, frames);
                let peak = y[1024..2048].iter().map(|v| v.abs()).fold(0., f32::max);
                assert!(peak <= limit, "{mode} {rate} {target} pre-echo {peak}");
                assert!((y[2048] - 20800. / 32768.).abs() <= 0.005);
            }
        }
    }
}
