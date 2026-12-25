//! Unpacking of runners packed with UPX.
//!
//! The NRV decoder and the x86 filter are ported from gm8runner (https://github.com/cubeww/gm8runner, Copyright (c)
//! 2026 gm8runner contributors, MIT licence, see docs/licences.md). The LZMA decoder follows Igor Pavlov's LZMA
//! specification, which is in the public domain.

use crate::reader::ReaderError;
use std::io;

/// What UPX notes about the packed data, right in front of it
struct PackHeader {
    method: u8,
    unpacked_len: usize,
    filter: u8,
    filter_cto: u8,
    /// Where the packed data starts in the file
    data_start: usize,
}

const METHOD_NRV2B: u8 = 2;
const METHOD_NRV2D: u8 = 5;
const METHOD_NRV2E: u8 = 8;
const METHOD_LZMA: u8 = 14;

fn find_header(data: &[u8], section_start: usize) -> Option<PackHeader> {
    let start = section_start.saturating_sub(64);
    let area = data.get(start..data.len().min(start + 1024))?;
    let at = start + area.windows(4).position(|x| x == b"UPX!")?;
    let header = data.get(at..at + 32)?;
    Some(PackHeader {
        method: header[6],
        unpacked_len: u32::from_le_bytes([header[16], header[17], header[18], header[19]]) as usize,
        filter: header[28],
        filter_cto: header[29],
        data_start: at + 32,
    })
}

/// Unpack the bytecode of a UPX-protected exe into a separate buffer. Positions in it are those the code has in the
/// unpacked file.
pub fn unpack<F>(
    data: &mut io::Cursor<&mut [u8]>,
    max_size: u32,
    disk_offset: u32,
    logger: Option<F>,
) -> Result<Vec<u8>, ReaderError>
where
    F: Copy + Fn(&str),
{
    // Runners start with 0x400 bytes of headers, which aren't in the packed data
    const HEADERS: usize = 0x400;
    let file = &*data.get_ref();
    let mut output = vec![0; HEADERS];
    match find_header(file, disk_offset as usize) {
        Some(header) => {
            log!(
                logger,
                "Unpacking UPX (method {}, filter {:X}) with output size {}, data starting at {}",
                header.method,
                header.filter,
                header.unpacked_len,
                header.data_start
            );
            let packed = file.get(header.data_start..).unwrap_or_default();
            let len = header.unpacked_len.min(max_size as usize);
            match header.method {
                METHOD_LZMA => lzma(packed, len, &mut output)?,
                method => nrv(packed, method, len, &mut output)?,
            }
            let image = &mut output[HEADERS..];
            let code = code_len(image).unwrap_or(0).min(image.len());
            unfilter(&mut image[..code], header.filter, header.filter_cto);
        },
        None => {
            // The header was removed. It's most likely this method then, with the data 13 bytes into the section.
            log!(logger, "Unpacking UPX with output size {}, data starting at {}", max_size, disk_offset);
            let packed = file.get(disk_offset as usize + 0xD..).unwrap_or_default();
            nrv(packed, METHOD_NRV2E, max_size as usize, &mut output)?;
        },
    }
    Ok(output)
}

fn broken() -> ReaderError {
    ReaderError::IO(io::Error::new(io::ErrorKind::InvalidData, "broken UPX data"))
}

/// Bits come from little-endian dwords, highest first; bytes from between them
struct NrvReader<'a> {
    data: &'a [u8],
    pos: usize,
    word: u32,
    left: u32,
}

impl NrvReader<'_> {
    fn bit(&mut self) -> Result<u32, ReaderError> {
        if self.left == 0 {
            let bytes = self.data.get(self.pos..self.pos + 4).ok_or_else(broken)?;
            self.word = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            self.pos += 4;
            self.left = 32;
        }
        self.left -= 1;
        Ok((self.word >> self.left) & 1)
    }

    fn byte(&mut self) -> Result<u8, ReaderError> {
        let byte = *self.data.get(self.pos).ok_or_else(broken)?;
        self.pos += 1;
        Ok(byte)
    }
}

/// Copies `len` bytes from `distance` bytes back, which may overlap with what's being written
fn copy_back(output: &mut Vec<u8>, start: usize, distance: usize, len: usize, max: usize) -> Result<(), ReaderError> {
    if distance == 0 || distance > output.len() - start || len > max.saturating_sub(output.len() - start) {
        return Err(broken())
    }
    for i in output.len() - distance..output.len() - distance + len {
        output.push(output[i]);
    }
    Ok(())
}

/// The three NRV methods, which differ in how they write lengths and distances
fn nrv(data: &[u8], method: u8, len: usize, output: &mut Vec<u8>) -> Result<(), ReaderError> {
    if !matches!(method, METHOD_NRV2B | METHOD_NRV2D | METHOD_NRV2E) {
        return Err(broken())
    }
    let start = output.len();
    let mut input = NrvReader { data, pos: 0, word: 0, left: 0 };
    let mut last_distance = 1;
    loop {
        while input.bit()? != 0 {
            if output.len() - start >= len {
                return Err(broken())
            }
            output.push(input.byte()?);
        }
        let mut prefix: u64 = 1;
        loop {
            prefix = prefix * 2 + u64::from(input.bit()?);
            if prefix > 0x100_0002 {
                return Err(broken())
            }
            if input.bit()? != 0 {
                break
            }
            if method != METHOD_NRV2B {
                prefix = (prefix - 1) * 2 + u64::from(input.bit()?);
            }
        }
        let mut length_bit = 0;
        let distance;
        if prefix == 2 {
            distance = last_distance;
            if method != METHOD_NRV2B {
                length_bit = input.bit()?;
            }
        } else {
            let encoded = (prefix - 3) * 256 + u64::from(input.byte()?);
            if encoded == 0xFFFF_FFFF {
                return Ok(())
            }
            if method == METHOD_NRV2B {
                distance = encoded + 1;
            } else {
                length_bit = (encoded as u32 & 1) ^ 1;
                distance = (encoded >> 1) + 1;
            }
            last_distance = distance;
        }
        let mut length = if method == METHOD_NRV2E {
            if length_bit != 0 {
                1 + input.bit()? as usize
            } else if input.bit()? != 0 {
                3 + input.bit()? as usize
            } else {
                0
            }
        } else {
            let first = if method == METHOD_NRV2B { input.bit()? } else { length_bit };
            (first * 2 + input.bit()?) as usize
        };
        if length == 0 {
            length = 1;
            loop {
                length = length * 2 + input.bit()? as usize;
                if length >= len {
                    return Err(broken())
                }
                if input.bit()? != 0 {
                    break
                }
            }
            length += if method == METHOD_NRV2E { 3 } else { 2 };
        }
        let far = if method == METHOD_NRV2B { 0xD00 } else { 0x500 };
        length += 1 + usize::from(distance > far);
        copy_back(output, start, distance as usize, length, len)?;
    }
}

/// The length of the code, which comes first in the image, according to the PE header that UPX keeps behind it
fn code_len(image: &[u8]) -> Option<usize> {
    let dword = |at: usize| -> Option<usize> {
        Some(u32::from_le_bytes(image.get(at..at.checked_add(4)?)?.try_into().ok()?) as usize)
    };
    let header = dword(image.len().checked_sub(4)?)?;
    if image.get(header..header.checked_add(4)?)? != b"PE\0\0" {
        return None
    }
    dword(header + 28)
}

/// UPX makes the targets of calls (and jumps) absolute before packing, which packs better. This makes them relative
/// again.
fn unfilter(image: &mut [u8], kind: u8, cto: u8) {
    let (calls, jumps) = match kind {
        0x24 => (true, false),
        0x25 => (false, true),
        0x26 => (true, true),
        _ => return,
    };
    let mut pos = 0;
    while pos + 5 < image.len() {
        let is_target = (calls && image[pos] == 0xE8) || (jumps && image[pos] == 0xE9);
        if is_target && image[pos + 1] == cto {
            let absolute = u32::from_be_bytes([0, image[pos + 2], image[pos + 3], image[pos + 4]]);
            let relative = absolute.wrapping_sub(pos as u32 + 1);
            image[pos + 1..pos + 5].copy_from_slice(&relative.to_le_bytes());
            pos += 5;
        } else {
            pos += 1;
        }
    }
}

/// An adaptive probability of a bit being 0, in 1/2048
type Prob = u16;
const PROB_INIT: Prob = 1024;

struct RangeDecoder<'a> {
    data: &'a [u8],
    pos: usize,
    range: u32,
    code: u32,
}

impl RangeDecoder<'_> {
    fn normalize(&mut self) -> Result<(), ReaderError> {
        if self.range < 1 << 24 {
            self.range <<= 8;
            self.code = (self.code << 8) | u32::from(*self.data.get(self.pos).ok_or_else(broken)?);
            self.pos += 1;
        }
        Ok(())
    }

    fn bit(&mut self, prob: &mut Prob) -> Result<usize, ReaderError> {
        self.normalize()?;
        let bound = (self.range >> 11) * u32::from(*prob);
        if self.code < bound {
            self.range = bound;
            *prob += (2048 - *prob) >> 5;
            Ok(0)
        } else {
            self.range -= bound;
            self.code -= bound;
            *prob -= *prob >> 5;
            Ok(1)
        }
    }

    fn direct_bits(&mut self, count: u32) -> Result<u32, ReaderError> {
        let mut result = 0;
        for _ in 0..count {
            self.normalize()?;
            self.range >>= 1;
            let is_set = self.code >= self.range;
            if is_set {
                self.code -= self.range;
            }
            result = (result << 1) | u32::from(is_set);
        }
        Ok(result)
    }

    /// A number of `bits` bits, highest first, each with its own probabilities
    fn tree(&mut self, probs: &mut [Prob], bits: u32) -> Result<usize, ReaderError> {
        let mut index = 1;
        for _ in 0..bits {
            index = (index << 1) | self.bit(&mut probs[index])?;
        }
        Ok(index - (1 << bits))
    }

    /// The same, lowest first
    fn reverse_tree(&mut self, probs: &mut [Prob], bits: u32) -> Result<u32, ReaderError> {
        let mut index = 1;
        let mut result = 0;
        for i in 0..bits {
            let bit = self.bit(&mut probs[index])?;
            index = (index << 1) | bit;
            result |= (bit as u32) << i;
        }
        Ok(result)
    }
}

struct LengthDecoder {
    choice: [Prob; 2],
    low: [[Prob; 8]; 16],
    mid: [[Prob; 8]; 16],
    high: [Prob; 256],
}

impl LengthDecoder {
    fn new() -> Self {
        Self { choice: [PROB_INIT; 2], low: [[PROB_INIT; 8]; 16], mid: [[PROB_INIT; 8]; 16], high: [PROB_INIT; 256] }
    }

    fn decode(&mut self, input: &mut RangeDecoder, pos_state: usize) -> Result<usize, ReaderError> {
        if input.bit(&mut self.choice[0])? == 0 {
            input.tree(&mut self.low[pos_state], 3)
        } else if input.bit(&mut self.choice[1])? == 0 {
            Ok(8 + input.tree(&mut self.mid[pos_state], 3)?)
        } else {
            Ok(16 + input.tree(&mut self.high, 8)?)
        }
    }
}

/// UPX puts two bytes with the settings in front of a raw LZMA stream: lc + lp above 3 bits of pb, then lp above
/// 4 bits of lc
fn lzma(data: &[u8], len: usize, output: &mut Vec<u8>) -> Result<(), ReaderError> {
    let settings = data.get(..7).ok_or_else(broken)?;
    let (pb, lc, lp) = (u32::from(settings[0] & 7), u32::from(settings[1] & 15), u32::from(settings[1] >> 4));
    if pb > 4 || lc > 8 || lp > 4 || u32::from(settings[0] >> 3) != lc + lp {
        return Err(broken())
    }
    let mut input = RangeDecoder {
        data,
        pos: 7,
        range: u32::MAX,
        code: u32::from_be_bytes([settings[3], settings[4], settings[5], settings[6]]),
    };

    let mut literals = vec![[PROB_INIT; 0x300]; 1 << (lc + lp)];
    let mut is_match = [[PROB_INIT; 16]; 12];
    let mut is_rep = [PROB_INIT; 12];
    let mut is_rep_g0 = [PROB_INIT; 12];
    let mut is_rep_g1 = [PROB_INIT; 12];
    let mut is_rep_g2 = [PROB_INIT; 12];
    let mut is_rep0_long = [[PROB_INIT; 16]; 12];
    let mut pos_slots = [[PROB_INIT; 64]; 4];
    let mut pos_special = [PROB_INIT; 128];
    let mut pos_align = [PROB_INIT; 16];
    let mut match_length = LengthDecoder::new();
    let mut rep_length = LengthDecoder::new();

    let start = output.len();
    let mut state = 0;
    let mut reps = [0u32; 4];
    while output.len() - start < len {
        let pos = output.len() - start;
        let pos_state = pos & ((1 << pb) - 1);
        if input.bit(&mut is_match[state][pos_state])? == 0 {
            let previous = if pos == 0 { 0 } else { usize::from(output[output.len() - 1]) };
            let context = ((pos & ((1 << lp) - 1)) << lc) + (previous >> (8 - lc));
            let probs = &mut literals[context];
            let mut symbol = 1;
            if state >= 7 {
                let distance = reps[0] as usize + 1;
                if distance > pos {
                    return Err(broken())
                }
                let mut matched = usize::from(output[output.len() - distance]);
                while symbol < 0x100 {
                    let match_bit = (matched >> 7) & 1;
                    matched <<= 1;
                    let bit = input.bit(&mut probs[((1 + match_bit) << 8) + symbol])?;
                    symbol = (symbol << 1) | bit;
                    if match_bit != bit {
                        break
                    }
                }
            }
            while symbol < 0x100 {
                symbol = (symbol << 1) | input.bit(&mut probs[symbol])?;
            }
            output.push(symbol as u8);
            state = match state {
                0..=3 => 0,
                4..=9 => state - 3,
                _ => state - 6,
            };
            continue
        }

        let length;
        if input.bit(&mut is_rep[state])? != 0 {
            if input.bit(&mut is_rep_g0[state])? == 0 {
                if input.bit(&mut is_rep0_long[state][pos_state])? == 0 {
                    state = if state < 7 { 9 } else { 11 };
                    copy_back(output, start, reps[0] as usize + 1, 1, len)?;
                    continue
                }
            } else {
                let distance;
                if input.bit(&mut is_rep_g1[state])? == 0 {
                    distance = reps[1];
                } else {
                    if input.bit(&mut is_rep_g2[state])? == 0 {
                        distance = reps[2];
                    } else {
                        distance = reps[3];
                        reps[3] = reps[2];
                    }
                    reps[2] = reps[1];
                }
                reps[1] = reps[0];
                reps[0] = distance;
            }
            length = rep_length.decode(&mut input, pos_state)?;
            state = if state < 7 { 8 } else { 11 };
        } else {
            reps = [0, reps[0], reps[1], reps[2]];
            length = match_length.decode(&mut input, pos_state)?;
            state = if state < 7 { 7 } else { 10 };
            let slot = input.tree(&mut pos_slots[length.min(3)], 6)? as u32;
            reps[0] = if slot < 4 {
                slot
            } else {
                let direct = (slot >> 1) - 1;
                let base = (2 | (slot & 1)) << direct;
                if slot < 14 {
                    base + input.reverse_tree(&mut pos_special[(base - slot) as usize..], direct)?
                } else {
                    let high = input.direct_bits(direct - 4)?;
                    base.wrapping_add(high << 4).wrapping_add(input.reverse_tree(&mut pos_align, 4)?)
                }
            };
            if reps[0] == u32::MAX {
                // The end mark
                return Ok(())
            }
        }
        // Matches can't be cut off at the end: UPX knows the length beforehand
        copy_back(output, start, reps[0] as usize + 1, length + 2, len)?;
    }
    Ok(())
}
