use super::{CafEncoder, Config, Layout, mapac, unpack};
use macinencode_apac_io::Mp4Encoder;
use std::{fs, io::Cursor};

#[test]
#[ignore = "requires external mapac and, on macOS, AudioToolbox"]
fn same_audio_across_caf_m4a_and_mp4() {
    for layout in Layout::ALL {
        let n = layout.channels();
        for rate in [44100, 48000] {
            let cfg = Config::new(rate, layout).unwrap().with_preroll(true);
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let frames = 79 * 1024 + 17;
            let mut pcm = vec![0f32; frames * n];
            for t in 0..frames {
                for c in 0..n {
                    if t % (1000 + c) < 175 || (70 * 1024..77 * 1024).contains(&t) {
                        pcm[t * n + c] = ((t * (173 + 2 * c) % 127) as f32 - 63.) / 384.;
                    }
                }
            }
            pcm[0] = 0.6;
            *pcm.last_mut().unwrap() = -0.5;
            let mut caf = CafEncoder::new(Cursor::new(Vec::new()), cfg).unwrap();
            caf.push(&pcm).unwrap();
            let (out, info) = caf.finish().unwrap();
            fs::write(root.join("in.caf"), out.into_inner()).unwrap();
            mapac(root, &["decode-sq", "in.caf", "--out", "ref"]);
            let reference = unpack(root, "ref", cfg, frames);
            for name in ["in.m4a", "in.mp4"] {
                let mut encoder =
                    Mp4Encoder::new(fs::File::create_new(root.join(name)).unwrap(), cfg).unwrap();
                for chunk in pcm.chunks(157 * n) {
                    encoder.push(chunk).unwrap();
                }
                let (_, actual) = encoder.finish().unwrap();
                assert_eq!(actual, info);
                assert_eq!(info.preroll.refreshes, 1);
                for decoder in ["decode-sq", "decode"] {
                    if decoder == "decode" && !cfg!(target_os = "macos") {
                        continue;
                    }
                    let folder = format!("{decoder}-{name}");
                    mapac(
                        root,
                        &[
                            decoder,
                            name,
                            "--out",
                            &folder,
                            "--frames",
                            &(frames + 1024).to_string(),
                        ],
                    );
                    let samples = unpack(root, &folder, cfg, frames);
                    for (i, (&x, &y)) in samples.iter().zip(&reference).enumerate() {
                        if decoder == "decode-sq" {
                            assert_eq!(x.to_bits(), y.to_bits());
                        } else {
                            assert!(
                                (x - y).abs() <= 1e-6 + 1e-5 * x.abs(),
                                "{layout} {rate} {name} {i}: {x} {y}"
                            );
                        }
                    }
                }
            }
            eprintln!("CAF, M4A, MP4 {rate} {layout} passed");
        }
    }
}

#[test]
#[ignore = "requires external mapac and, on macOS, AudioToolbox"]
fn mp4_edits_start_and_end_on_the_exact_frame() {
    let cfg = Config::new(44100, Layout::Stereo).unwrap();
    for frames in [1, 1023, 1024, 1025, 75 * 1024] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut x = vec![0.; 2 * frames];
        x[0] = 0.56;
        x[2 * frames - 1] = -0.53;
        let mut writer = Mp4Encoder::new(
            fs::File::create_new(root.join("audio.m4a")).unwrap(),
            cfg.with_preroll(frames == 75 * 1024),
        )
        .unwrap();
        writer.push(&x).unwrap();
        writer.finish().unwrap();
        for backend in ["decode-sq", "decode"] {
            if backend == "decode" && !cfg!(target_os = "macos") {
                continue;
            }
            mapac(
                root,
                &[
                    backend,
                    "audio.m4a",
                    "--out",
                    backend,
                    "--frames",
                    &(frames + 1024).to_string(),
                ],
            );
            let y = unpack(root, backend, cfg, frames);
            for i in [0, 2 * frames - 1] {
                assert!((y[i] - x[i]).abs() < 0.01, "{backend} {frames}");
            }
        }
    }
}
