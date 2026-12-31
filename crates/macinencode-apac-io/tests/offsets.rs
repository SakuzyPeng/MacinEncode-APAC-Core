//! Exercise a >4 GiB file without creating a sparse file on the user's disk.
use macinencode_apac_io::{InputOptions, PcmReader};
use std::io::{self, Read, Seek, SeekFrom};

struct VirtualFile {
    offset: u64,
    header: Vec<u8>,
    trailer: Vec<u8>,
    gap: u64,
}

impl VirtualFile {
    fn len(&self) -> u64 {
        self.header.len() as u64 + self.gap + self.trailer.len() as u64
    }
}

impl Seek for VirtualFile {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.offset = match pos {
            SeekFrom::Start(n) => n,
            SeekFrom::End(n) => self.len().checked_add_signed(n).unwrap(),
            SeekFrom::Current(n) => self.offset.checked_add_signed(n).unwrap(),
        };
        Ok(self.offset)
    }
}

impl Read for VirtualFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let len = self.header.len() as u64;
        let start = self.offset;
        let n = if start < len {
            (&self.header[start as usize..]).read(buf)?
        } else if start < len + self.gap {
            panic!("tried to read ignored payload")
        } else {
            (&self.trailer[(start - len - self.gap) as usize..]).read(buf)?
        };
        self.offset += n as u64;
        Ok(n)
    }
}

#[test]
fn rf64_64_bit_chunk_offset() {
    let mut f = VirtualFile {
        offset: 0,
        header: vec![],
        trailer: vec![],
        gap: 0x1_0000_0000 + 500,
    };
    let v = &mut f.header;
    v.extend(b"RF64\xff\xff\xff\xffWAVEds64");
    v.extend(40u32.to_le_bytes());
    v.extend(0u64.to_le_bytes());
    v.extend(4u64.to_le_bytes());
    v.extend(1u64.to_le_bytes());
    v.extend(1u32.to_le_bytes());
    v.extend(b"JUNK");
    v.extend(f.gap.to_le_bytes());
    v.extend(b"fmt ");
    v.extend(16u32.to_le_bytes());
    v.extend(1u16.to_le_bytes());
    v.extend(2u16.to_le_bytes());
    v.extend(48000u32.to_le_bytes());
    v.extend(192000u32.to_le_bytes());
    v.extend(4u16.to_le_bytes());
    v.extend(16u16.to_le_bytes());
    v.extend(b"JUNK\xff\xff\xff\xff");
    f.trailer.extend(b"data\xff\xff\xff\xff\x00\x40\x00\xc0");
    let size = f.len() - 8;
    f.header[20..28].copy_from_slice(&size.to_le_bytes());
    let mut reader = PcmReader::new(f, &InputOptions::default()).unwrap();
    assert_eq!(reader.read_block().unwrap(), &[0.5, -0.5]);
}

#[test]
fn caf_64_bit_chunk_offset() {
    let mut f = VirtualFile {
        offset: 0,
        header: vec![],
        trailer: vec![],
        gap: 0x1_0000_0000 + 3,
    };
    let v = &mut f.header;
    v.extend(b"caff\0\x01\0\0desc");
    v.extend(32i64.to_be_bytes());
    v.extend(44100f64.to_be_bytes());
    v.extend(b"lpcm");
    for n in [2u32, 4, 1, 2, 16] {
        v.extend(n.to_be_bytes());
    }
    v.extend(b"free");
    v.extend(f.gap.to_be_bytes());
    f.trailer.extend(b"data");
    f.trailer.extend((-1i64).to_be_bytes());
    f.trailer.extend(b"\0\0\0\0\x00\x40\x00\xc0");
    let mut reader = PcmReader::new(f, &InputOptions::default()).unwrap();
    assert_eq!(reader.read_block().unwrap(), &[0.5, -0.5]);
}
