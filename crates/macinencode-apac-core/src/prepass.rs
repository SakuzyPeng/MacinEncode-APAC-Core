//! A fixed-size first pass for seekable sources. No PCM or per-packet
//! measurements need to survive the scan.
use crate::{
    Config, Encoder, Error, FRAME, PREROLL_INTERVAL, TargetBitrate,
    control::Activity,
    preroll::{COPY_BYTES_PER_CHANNEL, REFRESH_HEADER_BITS},
};
use sha2::{Digest, Sha256};

fn hash_pcm(hash: &mut Sha256, pcm: &[f32]) {
    // Use the same representation regardless of machine endianness
    // and of how the caller divides samples into submissions.
    let mut bytes = [0u8; 4096];
    for chunk in pcm.chunks(1024) {
        for (&v, b) in chunk.iter().zip(bytes.as_chunks_mut::<4>().0) {
            b.copy_from_slice(&v.to_le_bytes());
        }
        hash.update(&bytes[..chunk.len() * 4]);
    }
}

/// Optional first pass for target-rate encoding. Feed the same speaker-ordered
/// samples into the returned encoder, in any grouping of complete PCM frames.
/// Callers must discard the output if the final input check fails.
pub struct RateAnalysis {
    config: Config,
    frames: u64,
    position: usize,
    channels: Vec<Activity>,
    mass: f64,
    previous_mass: f64,
    copy_mass: f64,
    refresh_mass: f64,
    hash: Sha256,
    failed: bool,
}

impl RateAnalysis {
    /// Set the target while retaining the requested layout and tool settings.
    pub fn new(config: Config, target: TargetBitrate) -> Self {
        Self {
            config: config.with_bitrate(target),
            frames: 0,
            position: 0,
            mass: 0.,
            previous_mass: 0.,
            copy_mass: 0.,
            refresh_mass: 0.,
            channels: vec![Activity::default(); config.layout().channels()],
            hash: Sha256::new(),
            failed: false,
        }
    }
    fn commit_hop(&mut self) {
        let mut weight = 0.;
        for ch in &mut self.channels {
            weight += std::mem::take(ch).weight(self.position);
        }
        let mass = weight * crate::control::duration_weight(self.position);
        self.mass += mass;
        if self.config.options().preroll {
            let packet = (self.frames - 1) / FRAME as u64;
            self.observe_hop(packet, mass);
        }
        self.position = 0;
    }

    // Estimate the cost of the copies from the same overlapping hop weights
    // used in the second pass. Retain just the totals at nominal refreshes.
    fn observe_hop(&mut self, packet: u64, mass: f64) {
        if (packet + 1).is_multiple_of(PREROLL_INTERVAL) {
            self.copy_mass += 0.5 * (self.previous_mass + mass);
            // Left half of the refresh, including when it is the drain.
            self.refresh_mass += 0.5 * mass;
        } else if packet != 0 && packet.is_multiple_of(PREROLL_INTERVAL) {
            self.refresh_mass += 0.5 * mass;
        }
        self.previous_mass = mass;
    }
    /// Scan interleaved PCM without producing packets.
    pub fn push(&mut self, pcm: &[f32]) -> Result<(), Error> {
        if self.failed {
            return Err(Error::Failed);
        }
        self.failed = true;
        let channels = self.channels.len();
        if !pcm.len().is_multiple_of(channels) {
            return Err(Error::PartialFrame {
                samples: pcm.len(),
                channels,
            });
        }
        for row in pcm.chunks_exact(channels) {
            for (channel, (&v, ch)) in row.iter().zip(&mut self.channels).enumerate() {
                if !v.is_finite() {
                    return Err(Error::NonFinite {
                        frame: self.frames,
                        channel,
                    });
                }
                ch.add(f64::from(v));
            }
            self.frames = self.frames.checked_add(1).ok_or(Error::TooLong)?;
            self.position += 1;
            if self.position == FRAME {
                self.commit_hop();
            }
        }
        hash_pcm(&mut self.hash, pcm);
        self.failed = false;
        Ok(())
    }

    /// Finish the scan and start the matching second pass.
    pub fn finish(mut self) -> Result<Encoder, Error> {
        if self.failed {
            return Err(Error::Failed);
        }
        if self.frames == 0 {
            return Err(Error::Empty);
        }
        if self.position > 0 {
            self.commit_hop();
        }
        let cfg = self.config;
        let target = cfg
            .options()
            .bitrate
            .expect("analysis always sets a target");
        let total = f64::from(target.bps()) * self.frames as f64 / f64::from(cfg.sample_rate());
        let packet_count = self.frames.div_ceil(FRAME as u64) + 1;
        // The last active frame must leave enough bits even for a long silent tail.
        let header = 8 * crate::packet::Packet::silent_bytes(cfg);
        let floor = (header as f64).min(total / packet_count as f64);
        let available = (total - floor * packet_count as f64).max(0.);
        let mut per_unit = if self.mass > 0. {
            available / self.mass
        } else {
            0.
        };
        let mut reserve_copies = false;
        let slots = ((packet_count - 1) / PREROLL_INTERVAL) as f64;
        if cfg.options().preroll && slots > 0. && self.mass > 0. {
            let fixed = slots * (floor + REFRESH_HEADER_BITS as f64);
            let rate = (available - fixed) / (self.mass + self.copy_mass);
            let copies = slots * floor + self.copy_mass * rate;
            let outer = copies + fixed + self.refresh_mass * rate;
            let capacity = slots * (cfg.layout().channels() * COPY_BYTES_PER_CHANNEL * 8) as f64;
            // If even the average copy or outer packet would exceed the
            // decoder limit, rely on actual packet feedback alone.
            if rate >= 0. && copies <= capacity && outer <= 2. * capacity {
                per_unit = rate;
                reserve_copies = true;
            }
        }
        let plan = Plan {
            frames: self.frames,
            original: self.hash.finalize().into(),
            second: Sha256::new(),
            remaining: self.mass,
            per_unit,
            floor,
            reserve_copies,
            previous_ideal: 0.,
        };
        Ok(Encoder::with_plan(cfg, Some(plan)))
    }
}

pub(crate) struct Plan {
    frames: u64,
    original: [u8; 32],
    second: Sha256,
    remaining: f64,
    per_unit: f64,
    floor: f64,
    reserve_copies: bool,
    previous_ideal: f64,
}
impl Plan {
    pub fn check_block(
        &mut self,
        start: u64,
        samples: &[f32],
        channels: usize,
    ) -> Result<(), Error> {
        if (samples.len() / channels) as u64 > self.frames - start {
            return Err(Error::InputChanged);
        }
        hash_pcm(&mut self.second, samples);
        Ok(())
    }
    pub fn verify(&self, frames: u64) -> Result<(), Error> {
        if self.frames != frames || self.second.clone().finalize()[..] != self.original {
            return Err(Error::InputChanged);
        }
        Ok(())
    }
    pub fn near_end(&self, weight: f64) -> bool {
        self.remaining <= 12. * weight
    }

    /// Each hop contributes half its mass to each of two packets. Their
    /// total equals the first-pass sum, even at non-integral end times.
    pub fn allocate(&mut self, packet: u64, weight: f64, balance: f64) -> (f64, f64) {
        let ideal = self.floor + weight * self.per_unit;
        // Release the planned share into the cumulative allowance only.
        // The next balance reconciles alignment, deferrals and actual copies.
        let reserve =
            if self.reserve_copies && packet != 0 && packet.is_multiple_of(PREROLL_INTERVAL) {
                self.previous_ideal + REFRESH_HEADER_BITS as f64
            } else {
                0.
            };
        self.previous_ideal = ideal;
        if weight == 0. {
            return (ideal + reserve, 0.);
        }
        // Spread early misses over several active packets. As the last
        // *active* hop approaches, shorten the correction horizon.
        let horizon = (self.remaining / weight).clamp(1., 12.);
        self.remaining = (self.remaining - weight).max(0.);
        let goal = (ideal + balance / horizon).clamp(ideal * 0.20, ideal * 2.5);
        (ideal + reserve, goal)
    }
}
