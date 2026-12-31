//! MSB-first APAC bit writer. At most seven bits remain after each write.
#[derive(Default)]
pub(crate) struct Bits {
    bytes: Vec<u8>,
    pending: u64,
    used: u8,
}

impl Bits {
    #[inline]
    pub fn put(&mut self, value: u32, width: u8) {
        debug_assert!(width <= 32 && (width == 32 || value < (1 << width)));
        self.pending = (self.pending << width) | u64::from(value);
        self.used += width;
        while self.used >= 8 {
            self.used -= 8;
            self.bytes.push((self.pending >> self.used) as u8);
        }
    }
    #[inline]
    pub fn code(&mut self, (value, width): (u32, u8)) {
        self.put(value, width)
    }
    pub fn len_bits(&self) -> usize {
        self.bytes.len() * 8 + usize::from(self.used)
    }
    pub fn align(&mut self) {
        if self.used != 0 {
            self.put(0, 8 - self.used);
        }
    }
    pub fn clear(&mut self) {
        self.bytes.clear();
        self.used = 0;
        self.pending = 0;
    }
    pub fn extend_aligned(&mut self, bytes: &[u8]) {
        debug_assert_eq!(self.used, 0);
        self.bytes.extend_from_slice(bytes);
    }
    pub fn bytes(&self) -> &[u8] {
        debug_assert_eq!(self.used, 0);
        &self.bytes
    }
    pub fn into_bytes(self) -> Vec<u8> {
        debug_assert_eq!(self.used, 0);
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn msb_and_padding() {
        let mut w = Bits::default();
        w.put(1, 1);
        w.put(0xabcdef01, 32);
        w.put(3, 3);
        w.align();
        assert_eq!(w.bytes(), [0xd5, 0xe6, 0xf7, 0x80, 0xb0]);
    }
}
