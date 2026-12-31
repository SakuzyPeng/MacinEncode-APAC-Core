//! Huffman payloads in APAC spectral order. Use the same tuple classifier
//! for costing and writing. Sign bits precede *all* escape values of a pair.
use crate::{bits::Bits, tables::SPECTRUM};

#[derive(Clone, Copy)]
struct Shape {
    size: usize,
    base: usize,
    limit: u16,
    signed: bool,
}
impl Shape {
    fn new(cb: usize) -> Self {
        let (size, base, limit, signed) = match cb {
            1 | 2 => (4, 3, 1, true),
            3 | 4 => (4, 3, 2, false),
            5 | 6 => (2, 9, 4, true),
            7 | 8 => (2, 8, 7, false),
            9 | 10 => (2, 13, 12, false),
            11 => (2, 17, 8191, false),
            _ => unreachable!("spectral book"),
        };
        Self {
            size,
            base,
            limit,
            signed,
        }
    }
    #[inline]
    fn symbol(self, tuple: &[i16]) -> usize {
        let mut index = 0;
        for &v in tuple {
            let digit = if self.signed {
                (v + self.limit as i16) as usize
            } else {
                usize::from(v.unsigned_abs().min(16))
            };
            index = index * self.base + digit;
        }
        index
    }
}

fn escape(w: &mut Bits, v: u16) {
    let n = v.ilog2() as u8;
    w.put((1 << (n - 4)) - 1, n - 4);
    w.put(0, 1);
    w.put(u32::from(v) - (1 << n), n);
}

/// Infinity for a codebook that can't represent the current band.
pub(super) const INF: u32 = 1 << 28;
/// Cost includes the differential scale factor for nonzero books. Even
/// an all-zero group can be cheaper as part of a neighboring section.
pub(super) fn costs(q: &[i16], factor_bits: u8) -> [u32; 12] {
    let mut cost = [INF; 12];
    let mut max = 0;
    let mut signs = 0;
    let mut escape_bits = 0;
    let mut cb11 = 0;
    let scale = u32::from(factor_bits);
    // Book 11 is always available for a legal tuple. Accumulate its
    // symbols while collecting side costs and excluding smaller books.
    for &[x, y] in q.as_chunks::<2>().0 {
        let a = x.unsigned_abs();
        let b = y.unsigned_abs();
        max = max.max(a.max(b));
        signs += u32::from(a != 0) + u32::from(b != 0);
        for v in [a, b] {
            if v >= 16 {
                escape_bits += 2 * v.ilog2() - 3;
            }
        }
        cb11 += u32::from(SPECTRUM[11][usize::from(a.min(16) * 17 + b.min(16))].1);
    }
    if max <= 8191 {
        cost[11] = scale + signs + escape_bits + cb11;
    }
    if max > 12 {
        return cost;
    }
    if max == 0 {
        cost[0] = 0;
    }
    let unsigned = scale + signs;
    if max <= 2 {
        let mut books = [scale, scale, unsigned, unsigned];
        for tuple in q.as_chunks::<4>().0 {
            if max <= 1 {
                let i = Shape::new(1).symbol(tuple);
                books[0] += u32::from(SPECTRUM[1][i].1);
                books[1] += u32::from(SPECTRUM[2][i].1);
            }
            let i = Shape::new(3).symbol(tuple);
            books[2] += u32::from(SPECTRUM[3][i].1);
            books[3] += u32::from(SPECTRUM[4][i].1);
        }
        if max <= 1 {
            cost[1..3].copy_from_slice(&books[..2]);
        }
        cost[3..5].copy_from_slice(&books[2..]);
    }
    let mut books = [scale, scale, unsigned, unsigned, unsigned, unsigned];
    for &[x, y] in q.as_chunks::<2>().0 {
        let a = usize::from(x.unsigned_abs());
        let b = usize::from(y.unsigned_abs());
        if max <= 4 {
            let i = ((x + 4) * 9 + y + 4) as usize;
            books[0] += u32::from(SPECTRUM[5][i].1);
            books[1] += u32::from(SPECTRUM[6][i].1);
        }
        if max <= 7 {
            let i = a * 8 + b;
            books[2] += u32::from(SPECTRUM[7][i].1);
            books[3] += u32::from(SPECTRUM[8][i].1);
        }
        let i = a * 13 + b;
        books[4] += u32::from(SPECTRUM[9][i].1);
        books[5] += u32::from(SPECTRUM[10][i].1);
    }
    let first = if max <= 4 {
        0
    } else if max <= 7 {
        2
    } else {
        4
    };
    cost[5 + first..11].copy_from_slice(&books[first..]);
    cost
}
pub(super) fn write(w: &mut Bits, cb: usize, q: &[i16]) {
    if cb == 0 {
        debug_assert!(q.iter().all(|&x| x == 0));
        return;
    }
    let shape = Shape::new(cb);
    let table = SPECTRUM[cb];
    for tuple in q.chunks_exact(shape.size) {
        w.code(table[shape.symbol(tuple)]);
        if !shape.signed {
            for &v in tuple {
                if v != 0 {
                    w.put(u32::from(v < 0), 1);
                }
            }
        }
        if cb == 11 {
            for &v in tuple {
                if v.unsigned_abs() >= 16 {
                    escape(w, v.unsigned_abs());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn costs_match_writer_for_every_applicable_book() {
        for max in [0, 1, 2, 3, 4, 5, 7, 8, 12, 13, 15, 16, 31, 8191] {
            let q = [0, -max, 1.min(max), max, max, -max, 0, 0];
            let costs = costs(&q, 7);
            assert_eq!(costs[0], if max == 0 { 0 } else { INF });
            for (cb, &bits) in costs.iter().enumerate().skip(1) {
                if Shape::new(cb).limit < max as u16 {
                    assert_eq!(bits, INF);
                    continue;
                }
                let mut w = Bits::default();
                write(&mut w, cb, &q);
                assert_eq!(w.len_bits() as u32 + 7, bits);
            }
        }
    }

    #[test]
    fn every_huffman_symbol_and_external_sign_matches_estimate() {
        for (cb, book) in SPECTRUM.iter().enumerate().skip(1) {
            let shape = Shape::new(cb);
            for i in 0..book.len() {
                let mut q = [0i16; 4];
                let mut idx = i;
                for j in (0..shape.size).rev() {
                    let d = (idx % shape.base) as i16;
                    q[j] = if shape.signed {
                        d - shape.limit as i16
                    } else if j % 2 == 0 {
                        -d
                    } else {
                        d
                    };
                    idx /= shape.base;
                }
                assert_eq!(shape.symbol(&q[..shape.size]), i);
                let mut w = Bits::default();
                write(&mut w, cb, &q);
                assert_eq!(costs(&q, 0)[cb], w.len_bits() as u32);
            }
        }
    }
    #[test]
    fn escape_boundaries_and_signs() {
        for m in [
            15i16, 16, 17, 31, 32, 63, 64, 127, 128, 255, 256, 511, 512, 1023, 1024, 2047, 2048,
            4095, 4096, 8191,
        ] {
            let q = [m, -m, m, -m];
            let mut w = Bits::default();
            write(&mut w, 11, &q);
            let cost = costs(&q, 0);
            assert!(cost[..11].iter().all(|&v| v == INF));
            assert_eq!(cost[11], w.len_bits() as u32);
            if m >= 16 {
                let mut b = Bits::default();
                escape(&mut b, m as u16);
                b.align();
                let bits = b
                    .bytes()
                    .iter()
                    .map(|v| format!("{v:08b}"))
                    .collect::<String>();
                let run = bits.find('0').unwrap();
                let v =
                    (1 << (run + 4)) + u16::from_str_radix(&bits[run + 1..2 * run + 5], 2).unwrap();
                assert_eq!(v, m as u16);
            }
        }
        assert_eq!(costs(&[8192, 0, 0, 0], 0), [INF; 12]);
    }
}
