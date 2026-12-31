//! One analysis per original speaker and hop. Coding alternatives borrow
//! these results. None of them has access to the attack or masking history.
use crate::{
    FRAME, mdct, psy,
    tables::{LONG, SHORT},
    window::{Block, Detector},
};

pub(crate) const MAX_BANDS: usize = 8 * 14;
pub(crate) type Spectrum = [f64; FRAME];
pub(crate) type Limits = [f64; MAX_BANDS];

impl Block {
    pub fn offsets(self) -> &'static [usize] {
        if self == Self::Short { SHORT } else { LONG }
    }
    pub fn groups(self) -> usize {
        // One window per group, independently quantized.
        if self == Self::Short { 8 } else { 1 }
    }
    pub fn bands(self) -> usize {
        self.groups() * (self.offsets().len() - 1)
    }
}

#[derive(Clone)]
pub(crate) struct Channel {
    pub block: Block,
    pub silent: bool,
    pub isolated: bool,
    pub spectrum: Spectrum,
    pub limits: Limits,
}
impl Default for Channel {
    fn default() -> Self {
        Self {
            block: Block::Long,
            silent: true,
            isolated: false,
            spectrum: [0.; FRAME],
            limits: [0.; MAX_BANDS],
        }
    }
}

pub(crate) struct Frame {
    pub channels: Vec<Channel>,
    models: [psy::Model; 2],
}
impl Frame {
    pub fn new(rate: u32, count: usize) -> Self {
        Self {
            channels: vec![Channel::default(); count],
            models: [psy::Model::new(rate, LONG), psy::Model::new(rate, SHORT)],
        }
    }
    pub fn analyze(
        &mut self,
        pcm: &[[f32; FRAME * 3]],
        detectors: &mut [Detector],
        histories: &mut [psy::History],
    ) {
        for (i, ch) in self.channels.iter_mut().enumerate() {
            let x = &pcm[i];
            let block = detectors[i].advance(&x[2 * FRAME..]);
            let short = block == Block::Short;
            let input = &x[..2 * FRAME];
            ch.block = block;
            let mut active = input.iter().filter(|&&x| x != 0.);
            ch.silent = active.next().is_none();
            ch.isolated = !ch.silent && active.next().is_none();
            if ch.silent {
                histories[i].silence(short);
                ch.spectrum.fill(0.);
                ch.limits.fill(0.);
            } else {
                mdct::analyze(block, input, &mut ch.spectrum);
                self.models[usize::from(short)].analyze(
                    &mut histories[i],
                    &ch.spectrum,
                    block.offsets(),
                    &mut ch.limits[..block.bands()],
                );
            }
        }
    }
}
