//! Minimal pure-Rust BZip2 streaming decompressor for safe `.tar.bz2` extraction.

use std::io::{self, Read};

const STREAM_MAGIC_BZH: &[u8; 3] = b"BZh";
const BLOCK_MAGIC: u64 = 0x3141_5926_5359;
const EOS_MAGIC: u64 = 0x1772_4538_5090;
const MAX_GROUPS: usize = 6;
const MAX_ALPHA_SIZE: usize = 258;
const MAX_CODE_LEN: usize = 20;
const GROUP_SIZE: usize = 50;

const CRC32_TABLE: [u32; 256] = build_crc32_table();

const fn build_crc32_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = (i as u32) << 24;
        let mut bit = 0;
        while bit < 8 {
            if (crc & 0x8000_0000) != 0 {
                crc = (crc << 1) ^ 0x04C1_1DB7;
            } else {
                crc <<= 1;
            }
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

fn crc32_update(mut crc: u32, byte: u8) -> u32 {
    let idx = (((crc >> 24) as u8) ^ byte) as usize;
    crc = (crc << 8) ^ CRC32_TABLE[idx];
    crc
}

struct BitReader<R> {
    inner: R,
    buf: u64,
    bits: u8,
}

impl<R: Read> BitReader<R> {
    fn new(inner: R) -> Self {
        Self {
            inner,
            buf: 0,
            bits: 0,
        }
    }

    fn read_bits(&mut self, n: u8) -> io::Result<u32> {
        debug_assert!(n <= 32);
        while self.bits < n {
            let mut byte = [0u8; 1];
            match self.inner.read(&mut byte)? {
                0 => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "Unexpected EOF in bzip2 stream",
                    ));
                }
                1 => {
                    self.buf = (self.buf << 8) | u64::from(byte[0]);
                    self.bits += 8;
                }
                _ => unreachable!(),
            }
        }
        let shift = self.bits - n;
        let mask = if n == 32 {
            u64::from(u32::MAX)
        } else {
            (1u64 << n) - 1
        };
        let val = ((self.buf >> shift) & mask) as u32;
        self.bits = shift;
        self.buf &= if shift == 0 { 0 } else { (1u64 << shift) - 1 };
        Ok(val)
    }

    fn read_u48(&mut self) -> io::Result<u64> {
        let hi = u64::from(self.read_bits(24)?);
        let lo = u64::from(self.read_bits(24)?);
        Ok((hi << 24) | lo)
    }
}

struct HuffmanTable {
    min_len: usize,
    max_len: usize,
    limit: [i32; MAX_CODE_LEN + 2],
    base: [i32; MAX_CODE_LEN + 2],
    perm: [u16; MAX_ALPHA_SIZE],
}

impl HuffmanTable {
    fn from_lengths(lengths: &[u8]) -> io::Result<Self> {
        let alpha_size = lengths.len();
        let mut min_len = MAX_CODE_LEN;
        let mut max_len = 1usize;
        for &len in lengths {
            let l = usize::from(len);
            if l == 0 || l > MAX_CODE_LEN {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Invalid bzip2 Huffman code length",
                ));
            }
            min_len = min_len.min(l);
            max_len = max_len.max(l);
        }

        let mut perm = [0u16; MAX_ALPHA_SIZE];
        let mut pp = 0usize;
        for len in min_len..=max_len {
            for (sym, &l) in lengths.iter().enumerate() {
                if usize::from(l) == len {
                    perm[pp] = sym as u16;
                    pp += 1;
                }
            }
        }

        let mut base = [0i32; MAX_CODE_LEN + 2];
        let mut limit = [0i32; MAX_CODE_LEN + 2];
        for &l in lengths {
            base[usize::from(l) + 1] += 1;
        }
        for i in 1..=(MAX_CODE_LEN + 1) {
            base[i] += base[i - 1];
        }

        let mut vec_code = 0i32;
        for i in min_len..=max_len {
            vec_code += base[i + 1] - base[i];
            limit[i] = vec_code - 1;
            vec_code <<= 1;
        }
        for i in (min_len + 1)..=max_len {
            base[i] = ((limit[i - 1] + 1) << 1) - base[i];
        }

        if pp != alpha_size {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Malformed bzip2 Huffman table",
            ));
        }

        Ok(Self {
            min_len,
            max_len,
            limit,
            base,
            perm,
        })
    }

    fn decode<R: Read>(&self, br: &mut BitReader<R>) -> io::Result<usize> {
        let mut len = self.min_len;
        let mut code = i32::try_from(br.read_bits(len as u8)?)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Huffman bit overflow"))?;
        while code > self.limit[len] {
            len += 1;
            if len > self.max_len {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Invalid bzip2 Huffman symbol",
                ));
            }
            let bit = br.read_bits(1)? as i32;
            code = (code << 1) | bit;
        }
        let idx = code - self.base[len];
        let Ok(idx_usize) = usize::try_from(idx) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Negative bzip2 Huffman index",
            ));
        };
        self.perm
            .get(idx_usize)
            .map(|&v| usize::from(v))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Out-of-bounds bzip2 symbol"))
    }
}

/// Streaming BZip2 decoder implementing `std::io::Read`.
pub struct BzDecoder<R: Read> {
    reader: BitReader<R>,
    max_block_size: usize,
    initialized: bool,
    eof: bool,
    stream_crc: u32,
    out_buf: Vec<u8>,
    out_pos: usize,
}

impl<R: Read> BzDecoder<R> {
    pub fn new(inner: R) -> Self {
        Self {
            reader: BitReader::new(inner),
            max_block_size: 0,
            initialized: false,
            eof: false,
            stream_crc: 0,
            out_buf: Vec::new(),
            out_pos: 0,
        }
    }

    fn init_header(&mut self) -> io::Result<()> {
        let mut hdr = [0u8; 4];
        self.reader.inner.read_exact(&mut hdr)?;
        if &hdr[..3] != STREAM_MAGIC_BZH || !(b'1'..=b'9').contains(&hdr[3]) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid bzip2 stream header",
            ));
        }
        self.max_block_size = usize::from(hdr[3] - b'0') * 100_000;
        self.initialized = true;
        Ok(())
    }

    fn decode_next_block(&mut self) -> io::Result<()> {
        self.out_buf.clear();
        self.out_pos = 0;

        let magic = self.reader.read_u48()?;
        if magic == EOS_MAGIC {
            let expected_stream_crc = self.reader.read_bits(32)?;
            if expected_stream_crc != self.stream_crc {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "BZip2 stream CRC mismatch: expected {expected_stream_crc:#010x}, got {:#010x}",
                        self.stream_crc
                    ),
                ));
            }
            self.eof = true;
            return Ok(());
        }
        if magic != BLOCK_MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Invalid bzip2 block magic: {magic:#014x}"),
            ));
        }

        let expected_block_crc = self.reader.read_bits(32)?;
        let randomized = self.reader.read_bits(1)?;
        if randomized != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Randomized bzip2 blocks are unsupported",
            ));
        }
        let orig_ptr = self.reader.read_bits(24)? as usize;

        let in_use_16 = self.reader.read_bits(16)?;
        let mut in_use_syms = Vec::with_capacity(256);
        for hi in 0..16u32 {
            if (in_use_16 & (1u32 << (15 - hi))) != 0 {
                let bits = self.reader.read_bits(16)?;
                for lo in 0..16u32 {
                    if (bits & (1u32 << (15 - lo))) != 0 {
                        in_use_syms.push((hi * 16 + lo) as u8);
                    }
                }
            }
        }
        if in_use_syms.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "BZip2 block has zero symbols in use",
            ));
        }

        let alpha_size = in_use_syms.len() + 2;
        let n_groups = self.reader.read_bits(3)? as usize;
        if !(2..=MAX_GROUPS).contains(&n_groups) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid bzip2 group count",
            ));
        }
        let n_selectors = self.reader.read_bits(15)? as usize;
        if n_selectors == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Zero bzip2 selectors",
            ));
        }

        let mut selector_mtf = [0u8; MAX_GROUPS];
        for (i, slot) in selector_mtf.iter_mut().enumerate().take(n_groups) {
            *slot = i as u8;
        }
        let mut selectors = Vec::with_capacity(n_selectors);
        for _ in 0..n_selectors {
            let mut idx = 0usize;
            while self.reader.read_bits(1)? != 0 {
                idx += 1;
                if idx >= n_groups {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "BZip2 selector index out of range",
                    ));
                }
            }
            let selected = selector_mtf[idx];
            selector_mtf.copy_within(0..idx, 1);
            selector_mtf[0] = selected;
            selectors.push(usize::from(selected));
        }

        let mut tables = Vec::with_capacity(n_groups);
        let mut len_buf = vec![0u8; alpha_size];
        for _ in 0..n_groups {
            let mut curr = self.reader.read_bits(5)? as i32;
            for slot in &mut len_buf {
                loop {
                    if !(1..=MAX_CODE_LEN as i32).contains(&curr) {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "BZip2 Huffman length out of bounds",
                        ));
                    }
                    if self.reader.read_bits(1)? == 0 {
                        break;
                    }
                    if self.reader.read_bits(1)? == 0 {
                        curr += 1;
                    } else {
                        curr -= 1;
                    }
                }
                *slot = curr as u8;
            }
            tables.push(HuffmanTable::from_lengths(&len_buf)?);
        }

        let bwt = decode_bwt_symbols(
            &mut self.reader,
            &tables,
            &selectors,
            &in_use_syms,
            self.max_block_size,
        )?;

        if !bwt.is_empty() && orig_ptr >= bwt.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "BZip2 orig_ptr exceeds block length",
            ));
        }

        let block_crc = inverse_bwt_and_rle(&bwt, orig_ptr, &mut self.out_buf)?;
        if block_crc != expected_block_crc {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "BZip2 block CRC mismatch: expected {expected_block_crc:#010x}, got {block_crc:#010x}"
                ),
            ));
        }
        self.stream_crc = self.stream_crc.rotate_left(1) ^ block_crc;
        Ok(())
    }
}

fn decode_bwt_symbols<R: Read>(
    reader: &mut BitReader<R>,
    tables: &[HuffmanTable],
    selectors: &[usize],
    in_use_syms: &[u8],
    max_block_size: usize,
) -> io::Result<Vec<u8>> {
    let mut mtf = in_use_syms.to_vec();
    let eob = in_use_syms.len() + 1;
    let mut bwt = Vec::new();
    let mut group_idx = 0usize;
    let mut group_pos = 0usize;

    let mut next_sym = |reader: &mut BitReader<R>| -> io::Result<usize> {
        if group_pos == 0 {
            let sel = *selectors.get(group_idx).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "Ran out of bzip2 selectors")
            })?;
            group_idx += 1;
            group_pos = GROUP_SIZE;
            let _ = sel;
        }
        let table = &tables[selectors[group_idx - 1]];
        group_pos -= 1;
        table.decode(reader)
    };

    let mut sym = next_sym(reader)?;
    while sym != eob {
        if sym <= 1 {
            let mut run_len = 0usize;
            let mut power = 1usize;
            loop {
                let add = (sym + 1).checked_mul(power).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "BZip2 RLE overflow")
                })?;
                run_len = run_len.checked_add(add).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "BZip2 RLE overflow")
                })?;
                if bwt.len() + run_len > max_block_size {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "BZip2 block exceeds declared block size",
                    ));
                }
                power <<= 1;
                sym = next_sym(reader)?;
                if sym > 1 {
                    break;
                }
            }
            bwt.resize(bwt.len() + run_len, mtf[0]);
            continue;
        }

        let mtf_idx = sym - 1;
        if mtf_idx >= mtf.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid bzip2 MTF index",
            ));
        }
        let byte = mtf[mtf_idx];
        mtf.copy_within(0..mtf_idx, 1);
        mtf[0] = byte;
        if bwt.len() >= max_block_size {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "BZip2 block exceeds declared block size",
            ));
        }
        bwt.push(byte);
        sym = next_sym(reader)?;
    }

    Ok(bwt)
}

fn inverse_bwt_and_rle(bwt: &[u8], orig_ptr: usize, out: &mut Vec<u8>) -> io::Result<u32> {
    let n = bwt.len();
    if n == 0 {
        return Ok(0);
    }

    let mut counts = [0u32; 256];
    for &b in bwt {
        counts[usize::from(b)] += 1;
    }

    let mut cftab = [0u32; 256];
    let mut sum = 0u32;
    for i in 0..256 {
        cftab[i] = sum;
        sum += counts[i];
    }

    let mut tt = vec![0u32; n];
    for (i, &b) in bwt.iter().enumerate() {
        let pos = cftab[usize::from(b)] as usize;
        tt[pos] = i as u32;
        cftab[usize::from(b)] += 1;
    }

    let mut crc = u32::MAX;
    let mut t_pos = tt[orig_ptr] as usize;
    let mut prev_byte = 0u8;
    let mut run_count = 0u8;
    let mut expect_repeat = false;

    for _ in 0..n {
        let byte = bwt[t_pos];
        t_pos = tt[t_pos] as usize;

        if expect_repeat {
            expect_repeat = false;
            for _ in 0..byte {
                out.push(prev_byte);
                crc = crc32_update(crc, prev_byte);
            }
            run_count = 0;
            continue;
        }

        out.push(byte);
        crc = crc32_update(crc, byte);

        if run_count == 0 || byte != prev_byte {
            prev_byte = byte;
            run_count = 1;
        } else {
            run_count += 1;
            if run_count == 4 {
                expect_repeat = true;
            }
        }
    }

    if expect_repeat {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Truncated RLE-1 sequence in bzip2 block",
        ));
    }

    Ok(!crc)
}

impl<R: Read> Read for BzDecoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if !self.initialized {
            self.init_header()?;
        }
        while self.out_pos >= self.out_buf.len() {
            if self.eof {
                return Ok(0);
            }
            self.decode_next_block()?;
        }
        let avail = self.out_buf.len() - self.out_pos;
        let to_copy = avail.min(buf.len());
        buf[..to_copy].copy_from_slice(&self.out_buf[self.out_pos..self.out_pos + to_copy]);
        self.out_pos += to_copy;
        Ok(to_copy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_real_bzip2_stream_with_rle_and_empty_stream() {
        // Real bzip2 compressed bytes of:
        // "AAAABBBBCCCCDDDDhello world from bzip2!\nAAAABBBBCCCCDDDDhello world from bzip2!\n"
        let real_bz2: [u8; 89] = [
            0x42, 0x5a, 0x68, 0x39, 0x31, 0x41, 0x59, 0x26, 0x53, 0x59, 0x2f, 0x2b, 0x0b, 0xeb,
            0x00, 0x00, 0x0d, 0xdd, 0x80, 0x40, 0x10, 0x60, 0x00, 0x10, 0x00, 0x3c, 0x00, 0x17,
            0x66, 0xd0, 0x90, 0x20, 0x00, 0x54, 0x25, 0x53, 0x4c, 0x00, 0x26, 0x0f, 0x54, 0x0a,
            0xa4, 0x80, 0x1e, 0xa0, 0x64, 0x18, 0xb2, 0x66, 0xd1, 0x9b, 0xb4, 0xaa, 0x95, 0x9a,
            0xa2, 0x5b, 0x22, 0x52, 0x8a, 0x25, 0x14, 0x6e, 0xb2, 0xab, 0x97, 0x91, 0xd3, 0x64,
            0x0c, 0x0c, 0x1a, 0x21, 0x0e, 0x11, 0x31, 0x1f, 0x8b, 0xb9, 0x22, 0x9c, 0x28, 0x48,
            0x17, 0x95, 0x85, 0xf5, 0x80,
        ];
        let mut decoded = Vec::new();
        BzDecoder::new(&real_bz2[..])
            .read_to_end(&mut decoded)
            .unwrap();
        assert_eq!(
            decoded,
            b"AAAABBBBCCCCDDDDhello world from bzip2!\nAAAABBBBCCCCDDDDhello world from bzip2!\n"
        );

        let empty_bz2: [u8; 14] = [
            b'B', b'Z', b'h', b'9', 0x17, 0x72, 0x45, 0x38, 0x50, 0x90, 0x00, 0x00, 0x00, 0x00,
        ];
        let mut out = Vec::new();
        BzDecoder::new(&empty_bz2[..])
            .read_to_end(&mut out)
            .unwrap();
        assert!(out.is_empty());

        let corrupt_crc: [u8; 14] = [
            b'B', b'Z', b'h', b'9', 0x17, 0x72, 0x45, 0x38, 0x50, 0x90, 0x12, 0x34, 0x56, 0x78,
        ];
        let mut out2 = Vec::new();
        assert!(
            BzDecoder::new(&corrupt_crc[..])
                .read_to_end(&mut out2)
                .is_err()
        );

        let bad_magic = b"NOTBZ2";
        assert!(
            BzDecoder::new(&bad_magic[..])
                .read_to_end(&mut out2)
                .is_err()
        );
    }
}
