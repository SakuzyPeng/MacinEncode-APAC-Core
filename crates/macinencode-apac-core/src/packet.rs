//! Select element encodings and measure the complete access unit before writing it.
use crate::{
    CodingTools, Config, FRAME, ToolCounts,
    analysis::{Channel, Frame},
    bits::Bits,
    cac,
    config::Element,
    sq,
    tns::Tns,
};

impl Element {
    fn count(self) -> usize {
        if self == Self::Pair { 2 } else { 1 }
    }
    // For each non-LFE channel: TNS presence, then BWE2 control.
    fn tool_bits(self) -> usize {
        if self == Self::Lfe {
            0
        } else {
            2 * self.count()
        }
    }
}

struct Decision {
    streams: [sq::Stream; 2],
    bits: usize,
    omitted: bool,
    shared: bool,
    map: cac::Map,
    tns: [Tns; 2],
}

/// Owned by the rate search, separate from the winning and rejected packets.
/// The first trial of every hop replaces all spectrum-dependent state.
pub(crate) struct TrialCache {
    raw: Domain,
    predicted: Domain,
    filters: [Tns; 2],
    filtered: Vec<Channel>,
}
// A filtered band and the original band have different rotations. Keep
// their data separate even if the filter is rejected on the first trial.
#[derive(Default)]
struct Domain {
    bands: Vec<cac::Band>,
    target: bool,
    quant: [[sq::Cache; 2]; 2],
}
impl TrialCache {
    pub fn new() -> Self {
        Self {
            filters: [Tns::default(); 2],
            filtered: Vec::new(),
            raw: Domain::default(),
            predicted: Domain::default(),
        }
    }
}
struct Trials {
    rate: u32,
    target: bool,
    with_tns: Decision,
    other: Decision,
    pair: [Channel; 2],
}
impl Trials {
    fn new(rate: u32, target: bool) -> Self {
        Self {
            rate,
            target,
            with_tns: Decision::new(),
            other: Decision::new(),
            pair: std::array::from_fn(|_| Channel::default()),
        }
    }
}

impl Decision {
    fn new() -> Self {
        Self {
            streams: std::array::from_fn(|_| sq::Stream::new()),
            bits: 0,
            omitted: false,
            shared: false,
            map: cac::Map::new(),
            tns: [Tns::default(); 2],
        }
    }

    fn choose(
        &mut self,
        element: Element,
        channels: &[Channel],
        tools: CodingTools,
        scratch: &mut Trials,
        cache: &mut TrialCache,
        first: bool,
    ) -> Result<(), usize> {
        if first {
            for domain in [&mut cache.raw, &mut cache.predicted] {
                domain.target = scratch.target;
                domain.bands.clear();
                for q in domain.quant.iter_mut().flatten() {
                    q.clear();
                }
            }
        }
        self.code(
            element,
            channels,
            tools,
            &mut scratch.other,
            &mut scratch.pair,
            &mut cache.raw,
        )?;
        if !tools.tns || element == Element::Lfe || self.omitted {
            return Ok(());
        }
        // A short-window single-sample spike is almost perfectly predictable.
        // Its synthesis lattice can magnify decoder rounding just after the
        // attack. Keep the published VBR decision and guard only rate trials.
        if first {
            for (ch, f) in channels.iter().zip(&mut cache.filters) {
                *f = if scratch.target && ch.isolated {
                    Tns::default()
                } else {
                    Tns::analyze(scratch.rate, ch)
                };
            }
        }
        let filters = cache.filters;
        if !filters[..channels.len()].iter().any(|f| f.count() > 0) {
            return Ok(());
        }
        let filtered = &mut cache.filtered;
        if first {
            filtered.clear();
            filtered.extend_from_slice(channels);
            for (ch, f) in filtered.iter_mut().zip(&filters) {
                f.predict(ch);
            }
        } else {
            for ((ch, orig), f) in filtered.iter_mut().zip(channels).zip(&filters) {
                ch.limits = orig.limits;
                f.attenuate(ch);
            }
        }
        let alt = &mut scratch.with_tns;
        if alt
            .code(
                element,
                filtered,
                tools,
                &mut scratch.other,
                &mut scratch.pair,
                &mut cache.predicted,
            )
            .is_err()
        {
            return Ok(());
        }
        alt.tns = filters;
        for (i, ch) in channels.iter().enumerate() {
            if !filters[i].effective(alt.streams[i].max_sfb) {
                return Ok(());
            }
            alt.bits += filters[i].bits(ch.block) - 1; // presence already included
        }
        if alt.bits < self.bits && alt.check_tns(channels) {
            std::mem::swap(self, alt);
        }
        Ok(())
    }

    fn code(
        &mut self,
        element: Element,
        channels: &[Channel],
        tools: CodingTools,
        alt: &mut Decision,
        pair: &mut [Channel; 2],
        domain: &mut Domain,
    ) -> Result<(), usize> {
        self.tns = [Tns::default(); 2];
        self.shared = false;
        self.omitted = tools.omit_silence && channels.iter().all(|ch| ch.silent);
        if self.omitted {
            self.bits = 1;
            return Ok(());
        }
        let overhead = 2 + usize::from(element == Element::Pair) + element.tool_bits();
        self.bits = overhead;
        for (i, ch) in channels.iter().enumerate() {
            let stream = &mut self.streams[i];
            stream.prepare(ch, &mut domain.quant[i]).ok_or(i)?;
            self.bits += stream.bits(ch.block, true);
        }
        if tools.cac && element == Element::Pair && channels[0].block == channels[1].block {
            let block = channels[0].block;
            if !channels.iter().any(|c| c.silent)
                && alt
                    .map
                    .analyze(channels, pair, &mut domain.bands, domain.target)
            {
                // Quantization errors may add coherently after inverse
                // mixing. Retry only the bands exceeding a speaker limit
                // with half the allowance (two terms in each output).
                for _ in 0..2 {
                    if alt.prepare_shared(pair, overhead, domain).is_none() || alt.bits >= self.bits
                    {
                        break;
                    }
                    if alt.check_pair(channels, pair) {
                        std::mem::swap(self, alt);
                        break;
                    }
                }
            } else if self.streams[0].max_sfb == self.streams[1].max_sfb {
                // Even without a rotation, a shared header can save bits on
                // narrow-band signals. The zero-slot case has no run at all.
                let count = self.streams[0].max_sfb;
                let header = self.streams[1].bits(block, true) - self.streams[1].bits(block, false);
                let cost = self.map.identity(block, count);
                if cost < header {
                    self.shared = true;
                    self.bits -= header - cost;
                }
            }
        }
        Ok(())
    }

    fn prepare_shared(
        &mut self,
        pair: &[Channel; 2],
        overhead: usize,
        domain: &mut Domain,
    ) -> Option<()> {
        self.shared = true;
        self.tns = [Tns::default(); 2];
        self.omitted = false;
        let block = pair[0].block;
        let mut count = 0;
        for (i, (stream, ch)) in self.streams.iter_mut().zip(pair).enumerate() {
            stream.quantize(
                block,
                &ch.spectrum,
                &ch.limits,
                &mut domain.quant[i],
                &self.map.gains,
            )?;
            count = count.max(stream.max_sfb);
        }
        self.bits = overhead + self.map.plan(block, count);
        for (i, stream) in self.streams.iter_mut().enumerate() {
            stream.plan(block, count);
            self.bits += stream.bits(block, i == 0);
        }
        Some(())
    }

    fn decode_trial(&self, channels: &[Channel]) -> [[f32; FRAME]; 2] {
        let mut reconstructed = [[0f32; FRAME]; 2];
        for (i, ch) in channels.iter().enumerate() {
            self.streams[i].reconstruct(ch.block, &mut reconstructed[i]);
        }
        if self.shared {
            self.map.restore(channels[0].block, &mut reconstructed);
        }
        reconstructed
    }

    fn check_tns(&self, channels: &[Channel]) -> bool {
        let mut out = self.decode_trial(channels);
        for (i, ch) in channels.iter().enumerate() {
            let filter = &self.tns[i];
            filter.restore(ch.block, self.streams[i].max_sfb, &mut out[i]);
            if !filter.allows(ch, &out[i]) {
                return false;
            }
        }
        true
    }

    fn check_pair(&self, channels: &[Channel], pair: &mut [Channel; 2]) -> bool {
        let reconstructed = self.decode_trial(channels);
        let mut ok = true;
        for (ch, x) in channels.iter().zip(&reconstructed) {
            for band in 0..ch.block.bands() {
                let mut error = 0.;
                for k in sq::lines(ch.block.offsets(), band) {
                    let diff = f64::from(x[k]) - ch.spectrum[k];
                    error += diff * diff;
                }
                if !error.is_finite() || error > ch.limits[band] {
                    ok = false;
                    pair[0].limits[band] *= 0.48;
                    pair[1].limits[band] *= 0.48;
                }
            }
        }
        ok
    }

    fn write(&self, w: &mut Bits, element: Element, channels: &[Channel]) {
        let start = w.len_bits();
        if self.omitted {
            w.put(0, 1);
            return;
        }
        w.put(2, 2); // present, SQ
        for (i, ch) in channels.iter().enumerate() {
            if i == 1 {
                w.put(u32::from(self.shared), 1);
            }
            self.streams[i].write(w, ch.block, i == 0 || !self.shared);
        }
        if self.shared {
            self.map.runs.write(w);
        }
        if element != Element::Lfe {
            for (ch, f) in channels.iter().zip(&self.tns) {
                f.write(w, ch.block);
            }
            w.put(0, element.count() as u8); // BWE2 disabled
        }
        debug_assert_eq!(w.len_bits() - start, self.bits);
    }
}

pub(crate) struct Packet {
    elements: &'static [Element],
    decisions: Vec<Decision>,
    scratch: Box<Trials>,
    single_trial: TrialCache,
    tools: CodingTools,
    core_bits: usize,
}
impl Packet {
    /// Price steady silence once per scan using the actual element and shared ICS decisions.
    pub fn silent_bytes(config: Config) -> usize {
        let silence = Frame::new(config.sample_rate(), config.layout().channels());
        let mut packet = Self::new(config);
        packet.choose(&silence).expect("zero spectra always fit");
        packet.bytes(0)
    }

    pub fn new(config: Config) -> Self {
        let elements = config.layout().elements();
        Self {
            elements,
            tools: config.tools(),
            scratch: Box::new(Trials::new(
                config.sample_rate(),
                config.options().bitrate.is_some(),
            )),
            single_trial: TrialCache::new(),
            decisions: elements.iter().map(|_| Decision::new()).collect(),
            core_bits: 0,
        }
    }

    /// On failure, return the absolute speaker index.
    pub fn choose(&mut self, frame: &Frame) -> Result<(), usize> {
        self.trial(frame, &mut [], true)
    }
    pub fn trial(
        &mut self,
        frame: &Frame,
        cache: &mut [TrialCache],
        initial: bool,
    ) -> Result<(), usize> {
        let mut cache = cache.iter_mut();
        let mut first = 0;
        let mut bits = 0;
        for (&element, d) in self.elements.iter().zip(&mut self.decisions) {
            let end = first + element.count();
            d.choose(
                element,
                &frame.channels[first..end],
                self.tools,
                &mut self.scratch,
                cache.next().unwrap_or(&mut self.single_trial),
                initial,
            )
            .map_err(|i| first + i)?;
            bits += d.bits;
            first = end;
        }
        debug_assert_eq!(first, frame.channels.len());
        self.core_bits = bits;
        Ok(())
    }
    pub fn record(&self, frame: &Frame, counts: &mut ToolCounts) {
        let mut first = 0;
        for (&element, d) in self.elements.iter().zip(&self.decisions) {
            let end = first + element.count();
            let mut filtered = false;
            for f in &d.tns[..element.count()] {
                let windows = f.count();
                if windows > 0 {
                    filtered = true;
                    counts.tns_channels += 1;
                    counts.tns_windows += windows as u64;
                }
            }
            if d.shared {
                counts.shared_pairs += 1;
                if d.map.active > 0 {
                    counts.cac_pairs += 1;
                    counts.joint_pairs += u64::from(filtered);
                    counts.cac_bands += d.map.active as u64;
                }
            }
            if d.omitted {
                counts.omitted_elements += 1;
                for ch in &frame.channels[first..end] {
                    counts.omitted_blocks[ch.block as usize] += 1;
                }
            }
            first = end;
        }
    }

    pub fn bytes(&self, preroll_bytes: usize) -> usize {
        let asp = if preroll_bytes == 0 {
            2
        } else {
            crate::preroll::REFRESH_HEADER_BITS + 8 * preroll_bytes
        };
        (asp + self.core_bits).div_ceil(8) + 1
    }

    pub fn write(&self, frame: &Frame, preroll: &[u8], w: &mut Bits) {
        w.clear();
        crate::preroll::write_header(w, preroll);
        let mut first = 0;
        for (&element, d) in self.elements.iter().zip(&self.decisions) {
            let end = first + element.count();
            d.write(w, element, &frame.channels[first..end]);
            first = end;
        }
        w.align();
        w.put(0, 8); // no trimming and zero padding
        debug_assert_eq!(w.bytes().len(), self.bytes(preroll.len()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FRAME, psy, window::Detector};

    #[test]
    fn incompatible_windows_and_quiet_partners_stay_independent() {
        use crate::window::Block;
        let mut channels = [Channel::default(), Channel::default()];
        let mut scratch = Trials::new(48000, false);
        let mut d = Decision::new();
        for ch in &mut channels {
            ch.silent = false;
            ch.spectrum.fill(1e4);
            ch.limits.fill(5.);
        }
        let choose = |d: &mut Decision, channels: &[Channel], scratch: &mut Trials| {
            d.choose(
                Element::Pair,
                channels,
                CodingTools::default(),
                scratch,
                &mut TrialCache::new(),
                true,
            )
            .unwrap();
        };
        choose(&mut d, &channels, &mut scratch);
        assert!(d.shared && d.map.active > 0);
        for block in [Block::Start, Block::Stop, Block::Short] {
            channels[1].block = block;
            choose(&mut d, &channels, &mut scratch);
            assert!(!d.shared);
        }
        channels[1] = Channel::default();
        choose(&mut d, &channels, &mut scratch);
        assert!(!d.omitted && !d.shared);
    }

    #[test]
    fn rejected_trials_do_not_change_current_or_following_packets() {
        let config = Config::new(48000, crate::Layout::Stereo).unwrap();
        let mut frame = Frame::new(48000, 2);
        let mut detectors = vec![Detector::default(); 2];
        let mut histories = vec![psy::History::default(); 2];
        let mut decisions = Packet::new(config);
        let mut bits = Bits::default();
        let mut pcm = vec![[0.; FRAME * 3]; 2];
        for hop in 0..9 {
            for (i, x) in pcm.iter_mut().enumerate() {
                x.copy_within(FRAME.., 0);
                for (j, v) in x[FRAME * 2..].iter_mut().enumerate() {
                    *v = if hop == 4 || hop == 5 {
                        0.
                    } else {
                        ((j * 73 + i * 17) % 131) as f32 / 140. - 0.47
                    };
                }
            }
            frame.analyze(&pcm, &mut detectors, &mut histories);
            let mut clean = Packet::new(config);
            clean.choose(&frame).unwrap();
            clean.write(&frame, &[], &mut bits);
            let reference = bits.bytes().to_owned();
            let mut discarded = Frame::new(48000, 2);
            discarded.channels.clone_from(&frame.channels);
            discarded.channels[1].silent = false;
            discarded.channels[1].spectrum.fill(1e35);
            assert_eq!(decisions.choose(&discarded), Err(1));
            let mut cache = [TrialCache::new()];
            decisions.trial(&frame, &mut cache, true).unwrap();
            for factor in [0.3, 1.0e5, 0.75] {
                let mut trial = Frame::new(48000, 2);
                trial.channels.clone_from(&frame.channels);
                for ch in &mut trial.channels {
                    for limit in &mut ch.limits {
                        *limit *= factor;
                    }
                }
                clean.choose(&trial).unwrap();
                clean.write(&trial, &[], &mut bits);
                let expected = bits.bytes().to_owned();
                decisions.trial(&trial, &mut cache, false).unwrap();
                decisions.write(&trial, &[], &mut bits);
                assert_eq!(expected, bits.bytes());
            }
            decisions.trial(&frame, &mut cache, false).unwrap();
            decisions.write(&frame, &[], &mut bits);
            assert_eq!(reference.len(), decisions.bytes(0));
            assert_eq!(reference, bits.bytes());
        }
    }
}
