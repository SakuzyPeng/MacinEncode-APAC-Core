//! Quantize first, then choose sections for the actual window header.
//! Costing a candidate never writes to the packet or advances a history.
mod huffman;
mod quant;
mod sections;
use crate::{
    FRAME,
    analysis::{Channel, Limits, MAX_BANDS, Spectrum},
    bits::Bits,
    tables::SCALE,
    window::Block,
};
pub(crate) use quant::{Cache, lines};

/// Reused allocation for a candidate individual channel stream.
pub(crate) struct Stream {
    values: [i16; FRAME],
    scales: [Option<i16>; MAX_BANDS],
    deltas: [u8; MAX_BANDS],
    gain: u8,
    pub max_sfb: usize,
    sections: Vec<sections::Section>,
    data_bits: usize,
}

impl Stream {
    pub fn new() -> Self {
        Self {
            values: [0; FRAME],
            scales: [None; MAX_BANDS],
            deltas: [0; MAX_BANDS],
            gain: 0,
            max_sfb: 0,
            data_bits: 8,
            sections: Vec::with_capacity(MAX_BANDS),
        }
    }

    pub fn prepare(&mut self, ch: &Channel, cache: &mut [Cache; 2]) -> Option<()> {
        if ch.silent {
            self.max_sfb = 0;
            self.gain = 0;
            self.sections.clear();
            self.data_bits = 8;
            return Some(());
        }
        self.quantize(ch.block, &ch.spectrum, &ch.limits, cache, &[0; MAX_BANDS])?;
        self.plan(ch.block, self.max_sfb);
        Some(())
    }

    pub fn quantize(
        &mut self,
        block: Block,
        spectrum: &Spectrum,
        limits: &Limits,
        cache: &mut [Cache; 2],
        rotated: &[u8],
    ) -> Option<()> {
        let offsets = block.offsets();
        let bands = offsets.len() - 1;
        let total = block.bands();
        let scales = &mut self.scales[..total];
        quant::select(spectrum, offsets, &limits[..total], scales, cache, rotated)?;
        let gain = scales.iter().flatten().next().copied().unwrap_or(0).max(0);
        self.gain = gain as u8;
        let mut previous = gain;
        self.max_sfb = 0;
        for (i, &sf) in scales.iter().enumerate() {
            let range = quant::lines(offsets, i);
            let delta = if let Some(sf) = sf {
                quant::apply(
                    &spectrum[range.clone()],
                    sf,
                    &mut self.values[range.clone()],
                    &cache[usize::from(rotated[i] != 0)],
                    range.start,
                );
                let d = sf - previous;
                previous = sf;
                self.max_sfb = self.max_sfb.max(i % bands + 1);
                d
            } else {
                self.values[range].fill(0);
                0
            };
            if !(-60..=60).contains(&delta) {
                return None;
            }
            self.deltas[i] = (delta + 60) as u8;
        }
        Some(())
    }

    pub fn plan(&mut self, block: Block, count: usize) {
        let offsets = block.offsets();
        let bands = offsets.len() - 1;
        debug_assert!((self.max_sfb..=bands).contains(&count));
        self.max_sfb = count;
        self.sections.clear();
        self.data_bits = 8; // global gain
        let mut costs = [[0; 12]; 49];
        for group in 0..block.groups() {
            let base = group * bands;
            for (b, cost) in costs[..count].iter_mut().enumerate() {
                let i = base + b;
                let index = usize::from(self.deltas[i]);
                *cost = huffman::costs(&self.values[quant::lines(offsets, i)], SCALE[index].1);
                // Book zero cannot transmit a delta, even if every line
                // rounded to zero on a scale-factor boundary.
                if index != 60 {
                    cost[0] = huffman::INF;
                }
            }
            let first = self.sections.len();
            self.data_bits +=
                sections::plan(&costs[..count], width(block), &mut self.sections) as usize;
            for s in &mut self.sections[first..] {
                s.begin += base;
                s.end += base;
            }
        }
    }

    pub fn reconstruct(&self, block: Block, out: &mut [f32; FRAME]) {
        out.fill(0.);
        let offsets = block.offsets();
        let bands = offsets.len() - 1;
        for group in 0..block.groups() {
            for b in 0..self.max_sfb {
                let i = group * bands + b;
                if let Some(sf) = self.scales[i] {
                    for line in lines(offsets, i) {
                        out[line] = quant::inverse(self.values[line], sf);
                    }
                }
            }
        }
    }

    pub fn bits(&self, block: Block, header: bool) -> usize {
        self.data_bits
            + if !header {
                0
            } else if block == Block::Short {
                13
            } else {
                8
            }
    }

    pub fn write(&self, w: &mut Bits, block: Block, header: bool) {
        let before = w.len_bits();
        if header {
            w.put(block as u32, 2);
            if block == Block::Short {
                w.put(self.max_sfb as u32, 4);
                w.put(0, 7);
            } else {
                w.put(self.max_sfb as u32, 6);
            }
        }
        w.put(u32::from(self.gain), 8);
        for &s in &self.sections {
            s.write(w, width(block));
            if s.book != 0 {
                for &delta in &self.deltas[s.begin..s.end] {
                    w.code(SCALE[usize::from(delta)]);
                }
            }
        }
        let offsets = block.offsets();
        for s in &self.sections {
            let first = quant::lines(offsets, s.begin).start;
            let end = quant::lines(offsets, s.end - 1).end;
            huffman::write(w, s.book, &self.values[first..end]);
        }
        debug_assert_eq!(w.len_bits() - before, self.bits(block, header));
    }
}

fn width(block: Block) -> u8 {
    if block == Block::Short { 3 } else { 5 }
}
