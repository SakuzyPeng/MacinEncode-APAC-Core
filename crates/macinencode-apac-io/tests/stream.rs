use macinencode_apac_core::{Encoder, Error};
use macinencode_apac_io::{CafEncoder, CafFile, Config, Layout, StreamInfo};
use std::{
    fs,
    io::{self, Cursor},
};
use tempfile::tempdir;

fn config() -> Config {
    Config::new(48000, Layout::Stereo).unwrap()
}

fn encode(pcm: &[f32], stride: usize) -> (Vec<u8>, StreamInfo) {
    let mut caf = CafEncoder::new(Cursor::new(Vec::new()), config()).unwrap();
    caf.push(&[]).unwrap();
    for part in pcm.chunks(stride * 2) {
        caf.push(part).unwrap();
    }
    let (out, info) = caf.finish().unwrap();
    (out.into_inner(), info)
}

#[test]
fn chunk_independent_caf_and_preroll() {
    for n in [1, 1023, 1024, 1025, 14257] {
        let mut x: Vec<f32> = (0..n * 2)
            .map(|i| ((i * 31 % 257) as f32 - 128.) / 512.)
            .collect();
        x[0] = 0.5;
        x[2 * n - 1] = -0.625;
        let whole = encode(&x, n);
        for size in [1, 480, 1024, 4097] {
            assert_eq!(whole, encode(&x, size));
        }
        let info = whole.1;
        assert_eq!(info.valid_frames, n as u64);
        assert_eq!(
            info.packets * 1024,
            info.valid_frames + u64::from(info.priming_frames) + u64::from(info.remainder_frames)
        );
        assert_eq!(info.input_peak, 0.625);
    }
}

#[test]
fn bad_input_or_failed_sink_poison_the_stream() {
    let mut enc = Encoder::new(config());
    assert!(matches!(
        enc.push(&[0.], |_| Ok(())),
        Err(Error::PartialFrame { .. })
    ));
    assert!(matches!(enc.finish(|_| Ok(())), Err(Error::Failed)));
    assert!(matches!(
        Encoder::new(config()).finish(|_| Ok(())),
        Err(Error::Empty)
    ));
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut enc = Encoder::new(config());
        enc.push(&[1., -1.], |_| Ok(())).unwrap();
        assert!(matches!(
            enc.push(&[1., bad], |_| Ok(())),
            Err(Error::NonFinite {
                frame: 1,
                channel: 1
            })
        ));
        assert!(matches!(enc.push(&[], |_| Ok(())), Err(Error::Failed)));
    }
    let mut enc = Encoder::new(config());
    let r = enc.push(&[0.; 8192], |_| Err(io::Error::other("no space left")));
    assert!(matches!(r, Err(Error::Sink(_))));
    assert!(matches!(enc.finish(|_| Ok(())), Err(Error::Failed)));
}

#[test]
fn output_is_atomic_and_never_replaced() {
    let root = tempdir().unwrap();
    let path = root.path().join("test.caf");
    let mut file = CafFile::create(&path, config()).unwrap();
    file.push(&[0.; 2048]).unwrap();
    assert!(!path.exists());
    assert!(file.push(&[0., f32::NAN]).is_err());
    assert!(file.finish().is_err());
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);

    let mut file = CafFile::create(&path, config()).unwrap();
    file.push(&[0.; 2048]).unwrap();
    fs::write(&path, b"other file").unwrap();
    assert_eq!(
        file.finish().unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert!(CafFile::create(&path, config()).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"other file");
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);

    let target = root.path().join("success.caf");
    let mut file = CafFile::create(&target, config()).unwrap();
    file.push(&[0.; 2048]).unwrap();
    let info = file.finish().unwrap();
    let (bytes, expected) = encode(&[0.; 2048], 512);
    assert_eq!(info.stream, expected);
    assert_eq!(info.file_bytes, bytes.len() as u64);
    assert_eq!(fs::read(target).unwrap(), bytes);
}

#[test]
fn extreme_finite_input_errors_out_without_publishing() {
    let root = tempdir().unwrap();
    let mut file = CafFile::create(root.path().join("out.caf"), config()).unwrap();
    file.push(&[0.; 4096]).unwrap();
    file.push(&[f32::MAX, 0.]).unwrap();
    assert!(
        file.finish()
            .unwrap_err()
            .to_string()
            .contains("unrepresentable SQ spectrum")
    );
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
}

#[test]
fn irregular_submissions_do_not_change_interleaved_speaker_histories() {
    for layout in Layout::ALL {
        let cfg = Config::new(44100, layout).unwrap();
        let n = layout.channels();
        let mut pcm = vec![0.; n * 9501];
        for ch in 0..n {
            let offset = 1024 + ch * 19;
            for t in 0..4800 {
                pcm[(t + offset) * n + ch] = ((t * 97 + ch * 101) % 177) as f32 / 256. - 0.345;
            }
        }
        let pack = |schedule: &[usize]| {
            let mut w = CafEncoder::new(Cursor::new(Vec::new()), cfg).unwrap();
            let mut rest = pcm.as_slice();
            for &frames in schedule.iter().cycle() {
                if rest.is_empty() {
                    break;
                }
                let (chunk, tail) = rest.split_at((frames * n).min(rest.len()));
                w.push(chunk).unwrap();
                rest = tail;
            }
            w.finish().unwrap()
        };
        assert!(
            pack(&[9501]) == pack(&[1, 0, 1023, 128, 17, 4097, 2048, 67]),
            "{layout}"
        );
    }
}

#[test]
fn omission_uses_exact_pcm_over_both_hops_and_all_partners() {
    let (silent, info) = encode(&[0.; 5 * 1024 * 2], 257);
    assert_eq!(info.packets, 6);
    assert_eq!(info.tools.omitted_elements, 6);
    assert_eq!(info.tools.omitted_blocks, info.blocks);
    assert_eq!(info.payload_bytes, 12);
    let mut tiny = vec![-0.; 5 * 1024 * 2];
    tiny[2 * 2047 + 1] = f32::from_bits(1);
    let (bytes, info) = encode(&tiny, 3);
    assert_eq!(info.tools.omitted_elements, 4);
    assert!(bytes.len() > silent.len());
}

#[test]
fn append_only_files_cannot_report_successful_backpatches() {
    use macinencode_apac_io::Mp4Encoder;
    let dir = tempdir().unwrap();
    let open = |name| {
        let file = fs::OpenOptions::new()
            .create_new(true)
            .append(true)
            .open(dir.path().join(name))
            .unwrap();
        io::BufWriter::new(file)
    };
    let mut mp4 = Mp4Encoder::new(open("append.mp4"), config()).unwrap();
    mp4.push(&[0.2; 4096]).unwrap();
    assert!(matches!(mp4.finish(), Err(Error::Sink(_))));
    let mut caf = CafEncoder::new(open("append.caf"), config()).unwrap();
    caf.push(&[0.2; 4096]).unwrap();
    assert!(matches!(caf.finish(), Err(Error::Sink(_))));
}

#[test]
fn atomicity_and_failed_sinks_for_mp4() {
    use macinencode_apac_io::{Mp4Encoder, OutputFile, OutputFormat};
    let dir = tempdir().unwrap();
    for ext in ["M4a", "mp4"] {
        let path = dir.path().join(format!("dest.{ext}"));
        let mut f = OutputFile::create(&path, config()).unwrap();
        f.push(&[0.; 4096]).unwrap();
        assert!(f.push(&[f32::INFINITY, 0.]).is_err());
        assert!(f.finish().is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        let mut f = OutputFile::create(&path, config()).unwrap();
        f.push(&[0.; 4096]).unwrap();
        fs::write(&path, b"existing").unwrap();
        assert_eq!(f.finish().unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).unwrap(), b"existing");
        fs::remove_file(&path).unwrap();
        let mut f = OutputFile::create(&path, config()).unwrap();
        f.push(&[0.; 4096]).unwrap();
        let info = f.finish().unwrap();
        assert_eq!(info.format, OutputFormat::from_path(&path).unwrap());
        assert_eq!(info.file_bytes, path.metadata().unwrap().len());
        fs::remove_file(&path).unwrap();
    }
    assert!(Mp4Encoder::new(Cursor::new(vec![4]), config()).is_err());
    assert!(OutputFile::create(dir.path().join("noextension"), config()).is_err());
    assert!(OutputFile::create(dir.path().join("out.flac"), config()).is_err());
    struct Limited(Cursor<Vec<u8>>, u64);
    impl io::Write for Limited {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            if self.0.position() + data.len() as u64 > self.1 {
                return Err(io::Error::other("quota"));
            }
            self.0.write(data)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.0.flush()
        }
    }
    impl io::Seek for Limited {
        fn seek(&mut self, pos: io::SeekFrom) -> io::Result<u64> {
            self.0.seek(pos)
        }
    }
    let mut sink = Mp4Encoder::new(Limited(Cursor::new(Vec::new()), 40), config()).unwrap();
    assert!(matches!(sink.push(&[0.; 4096]), Err(Error::Sink(_))));
    assert!(matches!(sink.finish(), Err(Error::Failed)));
    let mut sink = Mp4Encoder::new(Limited(Cursor::new(Vec::new()), 180), config()).unwrap();
    sink.push(&[0.; 4096]).unwrap();
    assert!(matches!(sink.finish(), Err(Error::Sink(_))));
}
