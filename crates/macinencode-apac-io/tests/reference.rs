//! Complete CAF output of the original independent SQ encoder, including the cookie, packet table and gapless trim.
//! The references were captured with the CLI, independently of this stream writer.
use macinencode_apac_io::{CafEncoder, CodingTools, Config, Layout};
use sha2::{Digest, Sha256};
use std::io::Cursor;

// Rates in ascending order, Layout::ALL within each rate.
const REFERENCE: [&str; 14] = [
    "f60dd6762d65916053114b13d3c4d88da0567e9eea4373f399065bba490b7b13",
    "0bb1d6554a568df4729fc6a647bb4871e1e188c143ae00ca68aae1e52248f833",
    "8453de5231512d5510cb42e3f814da27ede468b3da9dcb4e807b84f6831a81c2",
    "f52a75e379a600864c80f8fc9cbb0bce7defbb245aaf44b55f0d3d47806ad184",
    "77d698d372a93047294ea6663964f705e3b61b984bcfb53b76a6dc74d378f4de",
    "8e9ef3b14deb884cf8049d470b87527463a50eeb5cbde49ec4d57377e4ee956e",
    "9e2b9a261e71616df87209394b4ef6e5240a2db457743dfe4e38ced8edeb092d",
    "b7360ff5e86c41be5925efef7899c9739b307d742c4bd63b1827a23a73c4bd39",
    "bb9a9ef8bfa984b12e82e9d47054336e3fafc57d3e3323130085905eb061177a",
    "b84d3c202db903027285066f01591fcdf7f1b27ddf48b68810c296aad661c94a",
    "dd5c4216c88bea9f95cecc1c37781f9bfcab45d1a515f303be7cd5f5c3be724e",
    "ef641011a93d43498996ebdc2895faaf6df377edee9820c0bbd2627381e61bad",
    "e417faaf131931ca2e4ee60217976bd5d674faa5c0036547268bfc0c77bc2686",
    "1fc4f194fac0d5380967995ef2aba5298f0ece1b8d44bf8ea4ec655d03e57aea",
];

fn sample(t: usize, c: usize) -> f32 {
    let ramp = |ch| ((t * (97 + 2 * ch) + 209 * ch) % 509) as f32 / 512. - 254. / 512.;
    if (1024 + 7 * c..6470).contains(&t) {
        ramp(c)
    } else if t == 8848 + 3 * c {
        0.75
    } else if (10001..FRAMES - 64).contains(&t) {
        ramp(0)
    } else if t == FRAMES - 1 {
        1. / 4096.
    } else {
        0.
    }
}

const FRAMES: usize = 13 * 1024 + 37;

#[test]
fn independent_sq_matches_reference() {
    let mut expected = REFERENCE.into_iter();
    for rate in [44100, 48000] {
        for layout in Layout::ALL {
            let config = Config::new(rate, layout)
                .unwrap()
                .with_tools(CodingTools::INDEPENDENT);
            let mut writer = CafEncoder::new(Cursor::new(Vec::new()), config).unwrap();
            let n = layout.channels();
            let pcm: Vec<_> = (0..FRAMES * n).map(|i| sample(i / n, i % n)).collect();
            for block in pcm.chunks(n * 607) {
                writer.push(block).unwrap();
            }
            let (out, info) = writer.finish().unwrap();
            assert_eq!(info.valid_frames, FRAMES as u64);
            assert!(info.blocks.iter().all(|&n| n > 0));
            let digest = Sha256::digest(out.into_inner());
            assert_eq!(
                digest.iter().fold(String::with_capacity(64), |mut hex, b| {
                    use std::fmt::Write;
                    write!(hex, "{b:02x}").unwrap();
                    hex
                }),
                expected.next().unwrap(),
                "{rate} {layout}"
            );
        }
    }
    assert!(expected.next().is_none());
}
