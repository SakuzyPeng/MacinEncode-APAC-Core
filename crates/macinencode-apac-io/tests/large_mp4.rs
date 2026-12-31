//! Opt-in physical test, separate from the normal and black-box suites.
//! One temporary MP4 of about 4.5 GiB, with no PCM source file.
use macinencode_apac_core::FRAME;
use macinencode_apac_io::{Config, Layout, OutputFile};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Seek, SeekFrom},
    process::Command,
};

#[test]
#[ignore = "requires MAPAC, MAPAC_LARGE_SCRATCH with 6 GiB free, and a release build"]
fn decode_after_real_four_gib_chunk_offset() {
    assert_eq!(exercise(false), exercise(true));
}
fn exercise(front: bool) -> [u8; 32] {
    let mapac = std::env::var_os("MAPAC").expect("path to mapac");
    let scratch = std::env::var_os("MAPAC_LARGE_SCRATCH").expect("dedicated temporary directory");
    let tmp = tempfile::tempdir_in(scratch).unwrap();
    let root = tmp.path();
    let path = root.join("large.mp4");
    let cfg = Config::new(48000, Layout::Surround222)
        .unwrap()
        .with_preroll(true);
    const HOPS: usize = 131072;
    let frames = (HOPS + 3) * FRAME + 74;
    let mut encoder = if front {
        OutputFile::create_fast_start(&path, cfg, frames as u64)
    } else {
        OutputFile::create(&path, cfg)
    }
    .unwrap();
    let mut seed = 0x7151_7923u32;
    let mut pcm = vec![0.; FRAME * 24];
    for index in 0..HOPS {
        for v in &mut pcm {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *v = (seed as i32 as f32) * 1.5e-10;
        }
        if index % 16384 == 0 {
            eprintln!("encoded {index}/{HOPS}");
        }
        encoder.push(&pcm).unwrap();
    }
    // A quiet gap and a last-frame marker, on the final speaker.
    pcm.fill(0.);
    for _ in 0..3 {
        encoder.push(&pcm).unwrap();
    }
    pcm[73 * 24 + 23] = 0.625;
    encoder.push(&pcm[..74 * 24]).unwrap();
    let file = encoder.finish().unwrap();
    assert_eq!(file.stream.valid_frames, frames as u64);
    assert!(file.stream.payload_bytes > 1u64 << 32);
    assert_eq!(file.file_bytes, path.metadata().unwrap().len());
    let mut f = fs::File::open(&path).unwrap();
    f.seek(SeekFrom::Start(24)).unwrap();
    let mut metadata = Vec::new();
    if front {
        let mut head = [0; 8];
        f.read_exact(&mut head).unwrap();
        assert_eq!(&head[4..], b"moov");
        let size = u32::from_be_bytes(head[..4].try_into().unwrap());
        assert!(size < 4 << 20);
        metadata.resize(size as usize - 8, 0);
        f.read_exact(&mut metadata).unwrap();
        f.read_exact(&mut head).unwrap();
        assert_eq!(&head[4..], b"free");
        f.seek(SeekFrom::Current(
            i64::from(u32::from_be_bytes(head[..4].try_into().unwrap())) - 8,
        ))
        .unwrap();
    }
    let mut mdat = [0; 16];
    f.read_exact(&mut mdat).unwrap();
    assert_eq!(&mdat[..8], b"\0\0\0\x01mdat");
    assert_eq!(
        u64::from_be_bytes(mdat[8..].try_into().unwrap()),
        file.stream.payload_bytes + 16
    );
    let first = f.stream_position().unwrap();
    let mut hash = Sha256::new();
    let mut buf = vec![0; 256 * 1024];
    let mut remaining = file.stream.payload_bytes;
    while remaining > 0 {
        let take = remaining.min(buf.len() as u64) as usize;
        f.read_exact(&mut buf[..take]).unwrap();
        hash.update(&buf[..take]);
        remaining -= take as u64;
    }
    if front {
        assert_eq!(f.stream_position().unwrap(), file.file_bytes);
    } else {
        f.read_to_end(&mut metadata).unwrap();
    }
    let table = metadata.windows(4).position(|x| x == b"co64").unwrap();
    let count = u32::from_be_bytes(metadata[table + 8..table + 12].try_into().unwrap()) as usize;
    assert_eq!(
        u64::from_be_bytes(metadata[table + 12..table + 20].try_into().unwrap()),
        first
    );
    let pos = table + 12 + 8 * (count - 1);
    let last = u64::from_be_bytes(metadata[pos..pos + 8].try_into().unwrap());
    assert!(last > u64::from(u32::MAX));
    drop(f);
    eprintln!(
        "{} bytes, {frames} frames, last chunk at {last}",
        file.file_bytes
    );
    for backend in ["decode-sq", "decode"] {
        if backend == "decode" && !cfg!(target_os = "macos") {
            continue;
        }
        let mut cmd = Command::new(&mapac);
        cmd.current_dir(root).args([
            backend,
            "large.mp4",
            "--out",
            backend,
            "--start-frame",
            &(frames - 1024).to_string(),
            "--frames",
            "2048",
        ]);
        if backend == "decode-sq" {
            cmd.args(["--access", "fast"]);
        }
        let result = cmd.output().unwrap();
        assert!(
            result.status.success(),
            "{backend}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        let bytes = fs::read(root.join(backend).join("pcm.f32le")).unwrap();
        assert_eq!(bytes.len(), 1024 * 24 * 4);
        let (at, peak) = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .map(|(i, x)| (i, f32::from_le_bytes(*x)))
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .unwrap();
        assert_eq!(at, 1024 * 24 - 1);
        assert!((peak - 0.625).abs() < 0.005);
        eprintln!("{backend} marker sample {at}, amplitude {peak}");
    }
    hash.finalize().into()
}
