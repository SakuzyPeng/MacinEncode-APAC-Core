//! Independent input writers. Compare every CLI output byte with the same
//! waveform sent directly to the library in the intended APAC order.
use macinencode_apac_io::{CafEncoder, Config, InputOptions, Layout, PcmReader};
use serde_json::Value;
use std::{fs, io::Cursor, process::Command};
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_mapac-enc");

fn wave(n: u16, bits: u16, rate: u32, rf64: bool, mask: u32, x: &[u8]) -> Vec<u8> {
    let stride = n * bits / 8;
    let mut v = Vec::new();
    let size = x.len() as u64 + (x.len() % 2) as u64 + if rf64 { 104 } else { 68 } - 8;
    if rf64 {
        v.extend(b"RF64");
        v.extend(u32::MAX.to_le_bytes());
        v.extend(b"WAVEds64");
        v.extend(28u32.to_le_bytes());
        v.extend(size.to_le_bytes());
        v.extend((x.len() as u64).to_le_bytes());
        v.extend((x.len() as u64 / u64::from(stride)).to_le_bytes());
        v.extend(0u32.to_le_bytes());
    } else {
        v.extend(b"RIFF");
        v.extend((size as u32).to_le_bytes());
        v.extend(b"WAVE");
    }
    v.extend(b"fmt ");
    v.extend(40u32.to_le_bytes());
    v.extend(0xfffeu16.to_le_bytes());
    v.extend(n.to_le_bytes());
    v.extend(rate.to_le_bytes());
    v.extend((rate * u32::from(stride)).to_le_bytes());
    v.extend(stride.to_le_bytes());
    v.extend(bits.to_le_bytes());
    v.extend(22u16.to_le_bytes());
    v.extend(bits.to_le_bytes());
    v.extend(mask.to_le_bytes());
    v.extend([
        if bits == 32 { 3 } else { 1 },
        0,
        0,
        0,
        0,
        0,
        16,
        0,
        128,
        0,
        0,
        170,
        0,
        56,
        155,
        113,
    ]);
    v.extend(b"data");
    v.extend(if rf64 { u32::MAX } else { x.len() as u32 }.to_le_bytes());
    v.extend(x);
    if x.len() % 2 == 1 {
        v.push(0);
    }
    v
}
fn caf(n: u32, bits: u32, rate: u32, le: bool, tag: Option<u32>, x: &[u8]) -> Vec<u8> {
    let mut v = b"caff\0\x01\0\0desc".to_vec();
    v.extend(32i64.to_be_bytes());
    v.extend(f64::from(rate).to_be_bytes());
    v.extend(b"lpcm");
    for field in [
        u32::from(bits == 32) | u32::from(le) << 1,
        n * (bits / 8),
        1,
        n,
        bits,
    ] {
        v.extend(field.to_be_bytes());
    }
    if let Some(tag) = tag {
        v.extend(b"chan");
        v.extend(12i64.to_be_bytes());
        v.extend(tag.to_be_bytes());
        v.extend([0; 8]);
    }
    v.extend(b"data");
    v.extend((4 + x.len() as i64).to_be_bytes());
    v.extend([0; 4]);
    v.extend(x);
    v
}

fn samples(bits: u16, order: &[usize], little: bool) -> (Vec<u8>, Vec<f32>) {
    let mut raw = Vec::new();
    let mut pcm = vec![0.; 1027 * order.len()];
    for (frame, block) in pcm.chunks_exact_mut(order.len()).enumerate() {
        for &channel in order {
            let value = ((frame * 127 + channel * 521) % 8192) as i32 - 4096;
            block[channel] = match bits {
                16 => value as f32 / 32768.,
                24 => (value * 253 + 7) as f32 / 8388608.,
                32 if frame == 1024 && channel == 0 => 1.25,
                32 => value as f32 / 32145.,
                _ => unreachable!(),
            };
            let start = raw.len();
            match bits {
                16 => raw.extend((value as i16).to_le_bytes()),
                24 => raw.extend(&(value * 253 + 7).to_le_bytes()[..3]),
                _ => raw.extend(block[channel].to_le_bytes()),
            }
            if !little {
                raw[start..].reverse();
            }
        }
    }
    (raw, pcm)
}

#[test]
fn cli_matches_library_for_all_102_input_combinations() {
    let mut cases = 0;
    for (layout, mask) in [
        (Layout::Mono, 4),
        (Layout::Stereo, 3),
        (Layout::Surround51, 0x3f),
        (Layout::Surround71, 0x63f),
        (Layout::Surround714, 0x2d63f),
        (Layout::Surround916, 0),
        (Layout::Surround222, 0),
    ] {
        let n = layout.channels();
        for kind in ["caf", "wav", "rf64"] {
            if mask == 0 && kind != "caf" {
                continue;
            }
            let mut order: Vec<usize> = (0..n).collect();
            if kind != "caf" && n >= 8 {
                order[4..8].copy_from_slice(&[6, 7, 4, 5]);
            }
            for rate in [44100, 48000] {
                for bits in [16, 24, 32] {
                    let le = kind != "caf" || rate == 48000;
                    let (x, pcm) = samples(bits, &order, le);
                    let data = if kind == "caf" {
                        caf(n as u32, bits.into(), rate, le, Some(layout.tag()), &x)
                    } else {
                        wave(n as u16, bits, rate, kind == "rf64", mask, &x)
                    };
                    let mut reader =
                        PcmReader::new(Cursor::new(&data), &InputOptions::default()).unwrap();
                    assert_eq!(reader.read_block().unwrap(), pcm);
                    assert!(reader.read_block().unwrap().is_empty());

                    let root = tempdir().unwrap();
                    fs::write(root.path().join("in.bin"), &data).unwrap();
                    let r = Command::new(BIN)
                        .current_dir(root.path())
                        .args(["in.bin", "-o", "out.caf"])
                        .output()
                        .unwrap();
                    assert!(
                        r.status.success(),
                        "{kind}/{layout}/{rate}/{bits}: {}",
                        String::from_utf8_lossy(&r.stderr)
                    );
                    let report: Value = serde_json::from_slice(&r.stdout).unwrap();
                    assert_eq!(report["input"]["container"], kind);
                    assert_eq!(report["layout"], layout.name());
                    assert_eq!(report["output"]["valid_frames"], 1027);
                    if bits == 32 {
                        assert_eq!(report["input"]["peak"], 1.25);
                    }
                    let mut w = CafEncoder::new(
                        Cursor::new(Vec::new()),
                        Config::new(rate, layout).unwrap(),
                    )
                    .unwrap();
                    w.push(&pcm).unwrap();
                    let (expected, info) = w.finish().unwrap();
                    assert_eq!(report["output"]["payload_bytes"], info.payload_bytes);
                    let actual = fs::read(root.path().join("out.caf")).unwrap();
                    assert_eq!(
                        actual.len() as u64,
                        report["output"]["file_bytes"].as_u64().unwrap()
                    );
                    assert!(
                        actual == expected.into_inner(),
                        "{kind}/{layout}/{rate}/{bits}"
                    );
                    cases += 1;
                }
            }
        }
    }
    assert_eq!(cases, 102);
}

fn invoke(data: &[u8], args: &[&str], ok: bool) -> Value {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("source"), data).unwrap();
    let r = Command::new(BIN)
        .current_dir(dir.path())
        .args(["source", "-o", "dest.caf"])
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        r.status.success(),
        ok,
        "{args:?} {}",
        String::from_utf8_lossy(&r.stderr)
    );
    assert_eq!(dir.path().join("dest.caf").exists(), ok);
    assert_eq!(
        fs::read_dir(dir.path()).unwrap().count(),
        1 + usize::from(ok)
    );
    serde_json::from_slice(if ok { &r.stdout } else { &r.stderr }).unwrap()
}

#[test]
fn metadata_and_manual_orders() {
    let missing = wave(8, 16, 48000, false, 0, &[0; 16]);
    let args = ["--input-layout", "7.1", "--input-order", "wave"];
    invoke(&missing, &[], false);
    invoke(&missing, &args[..2], false);
    let r = invoke(&missing, &args, true);
    assert_eq!(
        r["output"]["source_channel_indices"],
        serde_json::json!([0, 1, 2, 3, 6, 7, 4, 5])
    );
    let declared = wave(8, 16, 48000, true, 0x63f, &[0; 16]);
    invoke(
        &declared,
        &["--input-layout", "7.1", "--input-order", "apac"],
        false,
    );
    invoke(&declared, &["--input-layout", "5.1"], false);
    let explicit = caf(6, 24, 44100, true, None, &[0; 18]);
    let r = invoke(
        &explicit,
        &["--input-layout", "5.1", "--input-order", "C,L,R,Ls,Rs,LFE"],
        true,
    );
    assert_eq!(
        r["output"]["source_channel_indices"],
        serde_json::json!([1, 2, 0, 5, 3, 4])
    );
    invoke(
        &explicit,
        &["--input-layout", "5.1", "--input-order", "C,L,L,Ls,Rs,LFE"],
        false,
    );
    let hoa = caf(16, 32, 48000, true, Some((190 << 16) | 16), &[0; 64]);
    invoke(
        &hoa,
        &["--input-layout", "9.1.6", "--input-order", "apac"],
        false,
    );
    let mut invalid = wave(6, 16, 48000, true, 0x60f, &[0; 12]);
    invoke(&invalid, &[], true);
    invalid[28] ^= 1;
    invoke(&invalid, &[], false);
}

#[test]
fn caf_bitmaps_follow_core_audio_speaker_labels() {
    // Equivalent Core Audio bitmaps and channel descriptions must agree.
    for (mask, labels, accepted) in [
        (0x4u32, &[3u32][..], true),
        (0x3, &[1, 2], true),
        (0x3f, &[1, 2, 3, 4, 5, 6], true),
        (0x60f, &[1, 2, 3, 4, 10, 11], false),
        (0x63f, &[1, 2, 3, 4, 5, 6, 10, 11], false),
        (0x2d63f, &[1, 2, 3, 4, 5, 6, 10, 11, 13, 15, 16, 18], false),
    ] {
        let n = labels.len();
        let (raw, expected) = samples(16, &(0..n).collect::<Vec<_>>(), true);
        let mut bitmap = caf(n as u32, 16, 48000, true, Some(0x10000), &raw);
        bitmap[68..72].copy_from_slice(&mask.to_be_bytes());
        let mut described = caf(n as u32, 16, 48000, true, None, &raw);
        described.extend(b"chan");
        described.extend((12 + 20 * n as i64).to_be_bytes());
        described.extend([0; 8]);
        described.extend((n as u32).to_be_bytes());
        for label in labels {
            described.extend(label.to_be_bytes());
            described.extend([0; 16]);
        }
        for file in [bitmap, described] {
            let r = PcmReader::new(Cursor::new(&file), &InputOptions::default());
            assert_eq!(r.is_ok(), accepted, "CAF bitmap {mask:#x}");
            if accepted {
                assert_eq!(r.unwrap().read_block().unwrap(), expected);
            } else {
                // An explicit order cannot override a conflicting declaration.
                invoke(&file, &["--input-order", "wave"], false);
            }
        }
    }
}

#[test]
fn descriptions_and_pcm_trim() {
    // A reversed stereo CAF with one padding frame at each end.
    let mut v = caf(
        2,
        16,
        48000,
        true,
        None,
        &[0, 0, 0, 0, 0, 64, 0, 32, 0, 0, 0, 0],
    );
    v.extend(b"chan");
    v.extend(52i64.to_be_bytes());
    v.extend([0; 8]);
    v.extend(2u32.to_be_bytes());
    for label in [2u32, 1] {
        v.extend(label.to_be_bytes());
        v.extend([0; 16]);
    }
    v.extend(b"pakt");
    v.extend(24i64.to_be_bytes());
    v.extend(3u64.to_be_bytes());
    v.extend(1u64.to_be_bytes());
    v.extend(1u32.to_be_bytes());
    v.extend(1u32.to_be_bytes());
    let mut r = PcmReader::new(Cursor::new(&v), &InputOptions::default()).unwrap();
    assert_eq!(r.info().frames, 1);
    assert_eq!(r.read_block().unwrap(), &[0.25, 0.5]);
    let n = v.len();
    v[n - 1] = 2;
    invoke(&v, &[], false);
}

#[test]
fn reject_damaged_and_nonfinite_data() {
    for rate in [96000, 0, 32000] {
        invoke(&wave(2, 16, rate, false, 3, &[0; 4]), &[], false);
    }
    for f in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut raw = vec![0; 20000];
        raw.extend(f.to_le_bytes());
        invoke(&caf(1, 32, 48000, true, None, &raw), &[], false);
    }
    for frame in [
        wave(2, 24, 48000, false, 3, &[0; 5]),
        wave(2, 16, 48000, true, 3, &[]),
        caf(1, 16, 48000, false, Some(Layout::Stereo.tag()), &[0; 4]),
    ] {
        invoke(&frame, &[], false);
    }
    // All proper prefixes of independently written headers/payloads must fail.
    for data in [
        wave(2, 16, 48000, true, 3, &[0; 8]),
        wave(2, 16, 48000, false, 3, &[0; 8]),
        caf(2, 32, 48000, true, Some(Layout::Stereo.tag()), &[0; 8]),
    ] {
        for i in 0..data.len() {
            assert!(
                PcmReader::new(Cursor::new(&data[..i]), &InputOptions::default()).is_err(),
                "prefix {i}"
            );
        }
    }
}

#[test]
fn int24_in_wave_32_is_left_aligned() {
    let mut wav = wave(
        2,
        32,
        48000,
        false,
        3,
        &[0, 0xff, 0xff, 0x7f, 0, 0, 0, 0x80],
    );
    wav[38..40].copy_from_slice(&24u16.to_le_bytes());
    wav[44..46].copy_from_slice(&1u16.to_le_bytes());
    let mut reader = PcmReader::new(Cursor::new(&wav), &InputOptions::default()).unwrap();
    assert_eq!(reader.info().slot_bytes, 4);
    assert_eq!(reader.read_block().unwrap(), &[8388607. / 8388608., -1.]);
    wav[68] = 1;
    invoke(&wav, &[], false);
    wav[38..40].copy_from_slice(&32u16.to_le_bytes());
    invoke(&wav, &[], false);
}

#[test]
fn named_permutations_and_untagged_discrete_caf() {
    let order = serde_json::json!([0, 1, 6, 7, 4, 5, 2, 3, 8, 9, 10, 11]);
    let logic = caf(12, 32, 48000, true, Some((202 << 16) | 12), &[0; 48]);
    assert_eq!(
        invoke(&logic, &[], true)["output"]["source_channel_indices"],
        order
    );
    let anonymous = caf(12, 32, 48000, true, Some((147 << 16) | 12), &[0; 48]);
    invoke(&anonymous, &[], false);
    let args = [
        "--input-layout",
        "7.1.4",
        "--input-order",
        "L,R,Rls,Rrs,Ls,Rs,C,LFE,Vhl,Vhr,Ltr,Rtr",
    ];
    assert_eq!(
        invoke(&anonymous, &args, true)["output"]["source_channel_indices"],
        order
    );
    // An explicit 8-speaker height layout cannot be relabeled as 7.1.
    let height = caf(8, 32, 48000, true, Some((194 << 16) | 8), &[0; 32]);
    invoke(
        &height,
        &["--input-layout", "7.1", "--input-order", "apac"],
        false,
    );
}

#[test]
fn optional_preroll_is_accounted_without_extra_frames() {
    let dir = tempdir().unwrap();
    let input = dir.path().join("in.wav");
    let n = 152 * 1024;
    fs::write(&input, wave(2, 16, 48000, false, 3, &vec![0; 4 * n])).unwrap();
    for enabled in [false, true] {
        let mut cmd = Command::new(BIN);
        let out = dir.path().join(format!("{enabled}.caf"));
        if enabled {
            cmd.arg("--preroll");
        }
        let result = cmd.arg(&input).arg("-o").arg(&out).output().unwrap();
        assert!(result.status.success());
        let r: Value = serde_json::from_slice(&result.stdout).unwrap();
        let report = &r["output"];
        let pre = &report["preroll"];
        assert_eq!(report["valid_frames"], n);
        assert_eq!(report["packets"], 153);
        assert_eq!(pre["enabled"], enabled);
        assert_eq!(pre["refreshes"], if enabled { 2 } else { 0 });
        assert_eq!(pre["embedded_bytes"], if enabled { 4 } else { 0 });
        if enabled {
            assert_eq!(pre["first_packet"], 75);
            assert_eq!(pre["last_packet"], 150);
            assert_eq!(pre["min_interval"], 75);
        } else {
            assert!(pre["last_packet"].is_null());
        }
        let mut enc = CafEncoder::new(
            Cursor::new(Vec::new()),
            Config::new(48000, Layout::Stereo)
                .unwrap()
                .with_preroll(enabled),
        )
        .unwrap();
        enc.push(&vec![0.; 2 * n]).unwrap();
        let (file, info) = enc.finish().unwrap();
        assert_eq!(report["payload_bytes"], info.payload_bytes);
        assert_eq!(file.into_inner(), fs::read(out).unwrap());
    }
}

fn caf_payload(file: &[u8]) -> u64 {
    let mut at = 8;
    while at < file.len() {
        let kind = &file[at..at + 4];
        let len = u64::from_be_bytes(file[at + 4..at + 12].try_into().unwrap());
        if kind == b"data" {
            return len - 4;
        }
        at += 12 + len as usize;
    }
    panic!("missing data")
}

#[test]
fn cli_reports_target_independently_of_output_success() {
    use macinencode_apac_io::{EncoderOptions, TargetBitrate, encode_file_with_options};
    let dir = tempdir().unwrap();
    let input = dir.path().join("in.wav");
    let mut seed = 558_u32;
    let mut samples = Vec::new();
    for _ in 0..2 * 48000 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        samples.extend(((seed >> 17) as i16 - 16384).to_le_bytes());
    }
    // Realistic packet costs with a long silent tail.
    samples.resize(2 * 3 * 48000, 0);
    fs::write(&input, wave(1, 16, 48000, false, 4, &samples)).unwrap();
    for (rate, should_meet) in [("0.184321M", true), ("100M", false), ("1", false)] {
        let dest = dir.path().join(format!("{rate}.caf"));
        let cmd = Command::new(BIN)
            .arg(&input)
            .arg("-o")
            .arg(&dest)
            .args(["--preroll", "--bitrate", rate])
            .output()
            .unwrap();
        assert_eq!(cmd.status.code(), Some(0));
        let r: Value = serde_json::from_slice(&cmd.stdout).unwrap();
        assert_eq!(r["complete"], true);
        let mode = &r["output"]["bitrate"];
        assert_eq!(mode["mode"], "target_average");
        assert_eq!(mode["passes"], 2);
        assert_eq!(mode["met_target"], should_meet);
        assert_eq!(mode["reason"].is_null(), should_meet);
        assert_eq!(cmd.stderr.is_empty(), should_meet);
        if !should_meet {
            assert!(String::from_utf8_lossy(&cmd.stderr).contains("Warning: bitrate outside"));
        }
        let file = fs::read(&dest).unwrap();
        let payload = caf_payload(&file);
        let actual = payload as f64 * 8. / 3.;
        assert_eq!(r["output"]["payload_bytes"], payload);
        assert!((actual - mode["actual_bps"].as_f64().unwrap()).abs() < 1e-6);
        let target = rate.parse::<TargetBitrate>().unwrap();
        let error = 100. * (actual / f64::from(target.bps()) - 1.);
        assert!((error - mode["deviation_percent"].as_f64().unwrap()).abs() < 1e-6);
        let library = dest.with_extension("other.caf");
        let options = EncoderOptions {
            bitrate: Some(target),
            preroll: true,
            ..Default::default()
        };
        let (_, result) =
            encode_file_with_options(&input, &library, &InputOptions::default(), options).unwrap();
        assert_eq!(result.stream.passes, 2);
        assert_eq!(result.stream.bitrate.unwrap().met_target, should_meet);
        assert!(fs::read(library).unwrap() == file);
    }
    for bad in ["0", "-450", "2.3.4", "1.1kZ", "4294967296"] {
        let dest = dir.path().join("invalid.caf");
        let cmd = Command::new(BIN)
            .arg(&input)
            .arg("-o")
            .arg(&dest)
            .args(["--bitrate", bad])
            .output()
            .unwrap();
        assert_eq!(cmd.status.code(), Some(2));
        assert!(!dest.exists());
    }
}

#[test]
fn silent_or_short_target_misses_are_explicit() {
    let dir = tempdir().unwrap();
    let input = dir.path().join("source.wav");
    for (samples, reason) in [
        (vec![0; 40960], "silent_input"),
        (vec![5, 7], "short_input"),
    ] {
        fs::write(&input, wave(1, 16, 48000, false, 4, &samples)).unwrap();
        let dest = dir.path().join(format!("{reason}.caf"));
        let cmd = Command::new(BIN)
            .arg(&input)
            .arg("-o")
            .arg(&dest)
            .args(["--bitrate", "192k"])
            .output()
            .unwrap();
        let r: Value = serde_json::from_slice(&cmd.stdout).unwrap();
        assert!(cmd.status.success() && dest.is_file());
        assert_eq!(r["output"]["bitrate"]["reason"], reason);
        assert!(String::from_utf8_lossy(&cmd.stderr).contains(reason));
    }
}

#[test]
fn audio_only_mp4_and_m4a_keep_identical_packets_in_both_modes() {
    use macinencode_apac_io::{EncoderOptions, encode_file_with_options};
    let dir = tempdir().unwrap();
    let input = dir.path().join("in.wav");
    let pcm: Vec<u8> = (0..(2 * 1024 * 78 + 10))
        .flat_map(|t| (((t * 131) % 515 - 257) as i16 * 100).to_le_bytes())
        .collect();
    fs::write(&input, wave(2, 16, 44100, false, 3, &pcm)).unwrap();
    for (i, target) in [None, Some("437k")].into_iter().enumerate() {
        let mut previous = None;
        for ext in ["m4a", "MP4"] {
            let dest = dir.path().join(format!("{i}.{ext}"));
            let mut cmd = Command::new(BIN);
            cmd.arg(&input).arg("-o").arg(&dest).arg("--preroll");
            if let Some(rate) = target {
                cmd.args(["--bitrate", rate]);
            }
            let result = cmd.output().unwrap();
            assert!(result.status.success());
            let rep: Value = serde_json::from_slice(&result.stdout).unwrap();
            assert_eq!(rep["output"]["container"], ext.to_lowercase());
            assert_eq!(rep["output"]["bitrate"]["passes"], i + 1);
            let file = fs::read(&dest).unwrap();
            assert_eq!(&file[4..12], b"ftypmp42");
            if let Some(other) = previous {
                assert!(file == other);
            }
            let out = dir.path().join(format!("lib-{i}.{ext}"));
            let options = EncoderOptions {
                bitrate: target.map(|v| v.parse().unwrap()),
                preroll: true,
                ..Default::default()
            };
            let (_, info) =
                encode_file_with_options(&input, &out, &InputOptions::default(), options).unwrap();
            assert_eq!(info.stream.passes as usize, i + 1);
            assert_eq!(file.len() as u64, info.file_bytes);
            assert!(file == fs::read(out).unwrap());
            previous = Some(file);
        }
    }
}

#[test]
fn fast_start_is_explicit_and_only_available_for_mp4() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("source.wav");
    fs::write(&path, wave(2, 16, 48000, false, 3, &[0; 4096])).unwrap();
    for ext in ["caf", "m4a", "mp4"] {
        let dest = dir.path().join(format!("test.{ext}"));
        let result = Command::new(BIN)
            .arg(&path)
            .arg("-o")
            .arg(&dest)
            .args(["--fast-start", "--preroll", "--bitrate", "256k"])
            .output()
            .unwrap();
        if ext == "caf" {
            assert!(!result.status.success());
            assert!(String::from_utf8_lossy(&result.stderr).contains("fast-start"));
            assert!(!dest.exists());
        } else {
            assert!(result.status.success());
            let meta: Value = serde_json::from_slice(&result.stdout).unwrap();
            assert_eq!(meta["output"]["fast_start"], true);
            assert_eq!(meta["output"]["bitrate"]["passes"], 2);
            let bytes = fs::read(&dest).unwrap();
            assert_eq!(&bytes[28..32], b"moov");
            assert_eq!(meta["output"]["file_bytes"], bytes.len());
        }
    }
}
