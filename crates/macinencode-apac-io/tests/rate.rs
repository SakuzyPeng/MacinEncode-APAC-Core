//! Verify the streaming contract against bytes observed at the packet sink.
use macinencode_apac_core::{
    CodingTools, Config, Encoder, FRAME, Layout, RateAnalysis, StreamInfo, TargetBitrate,
};
use std::io;

fn encode(config: Config, pcm: &[f32], schedule: &[usize]) -> (StreamInfo, Vec<Vec<u8>>) {
    collect(Encoder::new(config), pcm, schedule)
}

fn collect(mut encoder: Encoder, pcm: &[f32], schedule: &[usize]) -> (StreamInfo, Vec<Vec<u8>>) {
    let config = encoder.config();
    let mut packets = Vec::new();
    let mut sink = |p: &[u8]| -> io::Result<()> {
        packets.push(p.to_vec());
        Ok(())
    };
    let mut rest = pcm;
    for &n in schedule.iter().cycle() {
        if rest.is_empty() {
            break;
        }
        let (head, tail) = rest.split_at(rest.len().min(n * config.layout().channels()));
        encoder.push(head, &mut sink).unwrap();
        rest = tail;
    }
    let info = encoder.finish(sink).unwrap();
    let bytes: usize = packets.iter().map(Vec::len).sum();
    assert_eq!(info.payload_bytes, bytes as u64);
    assert_eq!(info.packets, packets.len() as u64);
    let rate = info.bitrate.unwrap();
    let actual = 8. * bytes as f64 * f64::from(config.sample_rate()) / info.valid_frames as f64;
    assert_eq!(rate.actual_bps, actual);
    assert_eq!(
        rate.met_target,
        (actual / f64::from(rate.target.bps()) - 1.).abs() <= 0.0200000001
    );
    (info, packets)
}

fn signal(n: usize) -> Vec<f32> {
    let mut seed = 847u32;
    (0..n)
        .map(|i| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let gain = if i < n / 3 { 1.5e-12 } else { 1.5e-10 };
            seed as i32 as f32 * gain
        })
        .collect()
}

fn two_pass(
    cfg: Config,
    bps: u32,
    pcm: &[f32],
    first: usize,
    second: usize,
) -> (StreamInfo, Vec<Vec<u8>>) {
    let mut scan = RateAnalysis::new(cfg, TargetBitrate::new(bps).unwrap());
    for block in pcm.chunks(first * cfg.layout().channels()) {
        scan.push(block).unwrap();
    }
    collect(scan.finish().unwrap(), pcm, &[second])
}

#[test]
fn a_terminal_refresh_has_its_own_share_of_the_file_budget() {
    let cfg = Config::new(48000, Layout::Mono).unwrap().with_preroll(true);
    for (hops, active, bps) in [(75, 26, 256000), (150, 52, 128000)] {
        let mut pcm = vec![0.; (hops - active) * FRAME];
        pcm.extend_from_slice(&signal(2 * active * FRAME)[active * FRAME..]);
        let (info, packets) = two_pass(cfg, bps, &pcm, 301, 79);
        assert_eq!(info.preroll.last_packet, Some(hops as u64));
        assert!(
            info.bitrate.unwrap().deviation_percent.abs() < 0.5,
            "{info:?}"
        );
        let copy = &packets[hops - 1];
        let refresh = &packets[hops];
        assert_eq!(&refresh[3..3 + copy.len()], copy);
        // The drain covers half a hop. It must not be sacrificed to pay for the copy.
        assert!(refresh.len() - 3 - copy.len() > copy.len() / 3);
        assert!(two_pass(cfg, bps, &pcm, pcm.len(), pcm.len()).1 == packets);
    }
}

#[test]
fn an_oversized_refresh_never_charges_an_unwritten_copy() {
    let mut seed = 441_u32;
    let pcm: Vec<_> = (0..90 * FRAME)
        .map(|i| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let v = seed as i32 as f32 * 1.4e-10;
            if i < 75 * FRAME { v * 0.02 } else { v }
        })
        .collect();
    let cfg = Config::new(48000, Layout::Mono).unwrap();
    let (_, plain) = two_pass(cfg, 821000, &pcm, 401, 257);
    let (info, pending) = two_pass(cfg.with_preroll(true), 821000, &pcm, 999, 811);
    assert!(info.preroll.pending);
    assert_eq!(info.preroll.oversized_outer, 1);
    assert_eq!(info.preroll.refreshes, 0);
    assert_eq!(plain[75].len(), pending[75].len());
    assert!(plain == pending);
}

#[test]
fn reserve_silent_tail_headers_for_the_selected_tools() {
    let mut seed = 342_u32;
    let mut pcm: Vec<_> = (0..2 * 48000)
        .map(|_| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            seed as i32 as f32 * 1e-10
        })
        .collect();
    pcm.resize(2 * 48000 * 5, 0.);
    for (cac, bytes) in [(false, 7), (true, 6)] {
        let cfg = Config::new(48000, Layout::Stereo)
            .unwrap()
            .with_tools(CodingTools {
                cac,
                ..CodingTools::INDEPENDENT
            });
        let (info, packets) = two_pass(cfg, 48000, &pcm, 779, 157);
        assert_eq!(info.tools.omitted_elements, 0);
        assert!(packets[48..].iter().all(|p| p.len() == bytes));
        assert!(info.bitrate.unwrap().met_target, "{info:?}");
    }
}

#[test]
fn observed_stream_cost_counts_embedded_bytes_and_ignores_chunking() {
    let x = signal(2 * (88 * FRAME + 37));
    for rate in [44100, 48000] {
        let cfg = Config::new(rate, Layout::Stereo)
            .unwrap()
            .with_bitrate(TargetBitrate::new(333777).unwrap())
            .with_preroll(true);
        let (info, packets) = encode(cfg, &x, &[x.len() / 2]);
        assert_eq!(info.preroll.refreshes, 1);
        assert!(info.preroll.embedded_bytes > 0);
        assert!(info.bitrate.unwrap().met_target, "{info:?}");
        let (other, parts) = encode(cfg, &x, &[1, 0, 127, 24, 5193, 1024]);
        assert_eq!(info, other);
        assert!(packets == parts);
    }
}

#[test]
fn impossible_rates_still_finish_and_silence_is_not_padded() {
    let config = Config::new(48000, Layout::Mono).unwrap();
    let low = config.with_bitrate(TargetBitrate::new(1).unwrap());
    let high = config.with_bitrate(TargetBitrate::new(u32::MAX).unwrap());
    for cfg in [low, high] {
        let x = signal(FRAME * 4 + 1);
        let (info, _) = encode(cfg, &x, &[147]);
        assert!(!info.bitrate.unwrap().met_target);
        assert_eq!(info.valid_frames, x.len() as u64);
    }
    let zero = vec![0.; 3 * FRAME];
    let (s, packets) = encode(high, &zero, &[37]);
    assert_eq!(s.payload_bytes, 2 * s.packets);
    assert!(packets.iter().all(|p| p == &[0x40, 0]));
    assert_eq!(s.payload_bytes, encode(low, &zero, &[1200]).0.payload_bytes);
    assert!(!s.bitrate.unwrap().met_target);
    let (tiny, _) = encode(low, &[0.5], &[1]);
    assert_eq!(tiny.valid_frames, 1);
    assert_eq!(tiny.packets, 2);
    assert!(tiny.bitrate.unwrap().deviation_percent > 2.);
}

#[test]
fn changed_input_invalidates_the_entire_second_pass() {
    use macinencode_apac_core::Error;
    let cfg = Config::new(48000, Layout::Stereo).unwrap();
    let target = TargetBitrate::new(399123).unwrap();
    let pcm = signal(2 * (5 * FRAME + 45));
    let make = || {
        let mut scan = RateAnalysis::new(cfg, target);
        for block in pcm.chunks(490) {
            scan.push(block).unwrap();
        }
        scan.finish().unwrap()
    };
    let mut scan = RateAnalysis::new(cfg, target);
    assert!(matches!(
        scan.push(&[f32::NAN, 0.]),
        Err(Error::NonFinite { .. })
    ));
    assert!(matches!(scan.finish(), Err(Error::Failed)));
    assert!(matches!(
        RateAnalysis::new(cfg, target).finish(),
        Err(Error::Empty)
    ));
    let mut short = make();
    short.push(&pcm[..pcm.len() - 2], |_| Ok(())).unwrap();
    assert!(matches!(short.finish(|_| Ok(())), Err(Error::InputChanged)));
    let mut long = make();
    long.push(&pcm, |_| Ok(())).unwrap();
    assert!(matches!(
        long.push(&[0., 0.], |_| Ok(())),
        Err(Error::InputChanged)
    ));
    let mut modified = make();
    let mut altered = pcm.clone();
    altered[6] = f32::from_bits(altered[6].to_bits() ^ 1);
    modified.push(&altered, |_| Ok(())).unwrap();
    assert!(matches!(
        modified.finish(|_| Ok(())),
        Err(Error::InputChanged)
    ));

    let mut ok = make();
    ok.push(&pcm, |_| Ok(())).unwrap();
    assert_eq!(ok.finish(|_| Ok(())).unwrap().passes, 2);
}

#[test]
fn preanalysis_accounts_for_late_silence_without_filling_it() {
    let base = Config::new(48000, Layout::Mono).unwrap().with_preroll(true);
    let target = TargetBitrate::new(201777).unwrap();
    let mut pcm = signal(FRAME * 65);
    pcm.resize(FRAME * 96 + 183, 0.);
    let (single, _) = encode(base.with_bitrate(target), &pcm, &[1024]);
    assert!(single.bitrate.unwrap().deviation_percent < -20.);
    for _ in 0..2 {
        let pack = |first, second| {
            let (report, packets) = two_pass(base, target.bps(), &pcm, first, second);
            assert!(report.bitrate.unwrap().met_target, "{report:?}");
            assert!(report.tools.omitted_elements >= 29);
            assert_eq!(report.preroll.refreshes, 1);
            (report, packets)
        };
        assert!(pack(155, 3) == pack(pcm.len(), pcm.len()));
        pcm.reverse();
    }
}
