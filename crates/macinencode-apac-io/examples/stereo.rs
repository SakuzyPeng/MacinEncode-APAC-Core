//! Write one second of 48 kHz stereo test tones without an Apple encoder.
use macinencode_apac_io::{CafFile, Config, Layout};
use std::f64::consts::TAU;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args_os()
        .nth(1)
        .ok_or("expected a new output CAF path")?;
    let mut output = CafFile::create(path, Config::new(48000, Layout::Stereo)?)?;
    for block in 0..100 {
        let mut pcm = [0f32; 960];
        for (i, pair) in pcm.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let n = block * 480 + i;
            let fade = 1.0_f64.min(n.min(47999 - n) as f64 / 480.);
            for (v, hz) in pair.iter_mut().zip([997., 1543.]) {
                *v = (0.18 * fade * (TAU * hz * n as f64 / 48000.).sin()) as f32;
            }
        }
        output.push(&pcm)?;
    }
    let info = output.finish()?;
    println!("{info:?}");
    Ok(())
}
