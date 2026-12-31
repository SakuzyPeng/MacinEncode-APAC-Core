use macinencode_apac_io::{Config, Layout, OutputFile};
use std::{fs, io::ErrorKind};

#[test]
fn known_duration_preserves_packets_and_commit_semantics() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let cfg = Config::new(48000, Layout::Stereo)
        .unwrap()
        .with_preroll(true);
    for frames in [1, 1024, 1025, 75 * 1024, 75 * 1024 + 1] {
        let pcm = vec![0.125; frames * 2];
        let path = root.join(format!("front-{frames}.m4a"));
        let other = root.join(format!("back-{frames}.m4a"));
        let mut a = OutputFile::create_fast_start(&path, cfg, frames as u64).unwrap();
        let mut b = OutputFile::create(&other, cfg).unwrap();
        for chunk in pcm.chunks(222) {
            a.push(chunk).unwrap();
            b.push(chunk).unwrap();
        }
        assert!(!path.exists());
        let info = a.finish().unwrap();
        assert_eq!(info.stream, b.finish().unwrap().stream);
        let mut at = 24;
        let front = fs::read(path).unwrap();
        for tag in [b"moov", b"free", b"mdat"] {
            assert_eq!(&front[at + 4..at + 8], tag);
            let len = u32::from_be_bytes(front[at..at + 4].try_into().unwrap()) as usize;
            assert!(len >= 8);
            if tag == b"mdat" {
                let body = &front[at + 8..at + len];
                assert_eq!(body.len() as u64, info.stream.payload_bytes);
                assert_eq!(body, &fs::read(other.clone()).unwrap()[40..40 + body.len()]);
            }
            at += len;
        }
        assert_eq!(at, front.len());
    }
}

#[test]
fn wrong_duration_and_destination_race_do_not_publish() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let cfg = Config::new(44100, Layout::Mono).unwrap();
    let path = root.join("front.mp4");
    assert!(OutputFile::create_fast_start(root.join("bad.caf"), cfg, 1).is_err());
    for n in [2, 10000] {
        let mut f = OutputFile::create_fast_start(&path, cfg, n).unwrap();
        f.push(&[0.25]).unwrap();
        assert!(f.finish().is_err());
        assert_eq!(fs::read_dir(root).unwrap().count(), 0);
    }
    let mut f = OutputFile::create_fast_start(&path, cfg, 1).unwrap();
    f.push(&[0.125]).unwrap();
    fs::write(&path, b"other").unwrap();
    assert_eq!(f.finish().unwrap_err().kind(), ErrorKind::AlreadyExists);
    assert_eq!(fs::read(path).unwrap(), b"other");
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
}
