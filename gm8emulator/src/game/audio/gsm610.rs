//! Decoder for GSM 06.10 (full-rate GSM speech) in WAV files, format 0x31, which Windows plays with its built-in
//! codec. Some GameMaker 8 games have music in this format (the music of a boss left unused in I wanna be the scare).
//! Written from the decoder in the GSM 06.10 standard, with its 16-bit fixed-point arithmetic, so that the samples come
//! out the same as from other implementations of the standard. Local patch for the Android port (also used on Windows).

/// A block has two 20 ms frames of 160 samples, 260 bits each, packed least significant bit first (the "WAV49"
/// layout that Windows uses)
pub const BLOCK_SIZE: usize = 65;
const FRAME_SAMPLES: usize = 160;

/// Bit sizes of the eight log-area ratios at the start of a frame
const LAR_BITS: [u32; 8] = [6, 6, 5, 5, 4, 4, 3, 3];
/// Decoding the log-area ratios: the smallest coded value (adding it restores the sign), and the offset and the
/// inverse of the slope of each ratio's quantizer
const LAR_MIC: [i32; 8] = [-32, -32, -16, -16, -8, -8, -4, -4];
const LAR_B: [i32; 8] = [0, 0, 2048, -2560, 94, -1792, -341, -1144];
const LAR_INVA: [i32; 8] = [13107, 13107, 13107, 13107, 19223, 17476, 31454, 29708];
/// Long-term predictor gains
const QLB: [i32; 4] = [3277, 11469, 21299, 32767];
/// Mantissas of the pulse amplitudes
const FAC: [i32; 8] = [18431, 20479, 22527, 24575, 26623, 28671, 30719, 32767];

/// Decodes the data chunk of a GSM 06.10 WAV file into samples, 320 for every whole block.
pub fn decode(data: &[u8]) -> Vec<i32> {
    let mut decoder = Decoder::new();
    let mut out = Vec::with_capacity(data.len() / BLOCK_SIZE * 2 * FRAME_SAMPLES);
    for block in data.chunks_exact(BLOCK_SIZE) {
        let mut bits = Bits { data: block, pos: 0 };
        for _ in 0..2 {
            let frame = Frame::read(&mut bits);
            out.extend_from_slice(&decoder.decode(&frame));
        }
    }
    out
}

/// The standard's 16-bit operations: addition and subtraction that saturate, and multiplication with rounding
fn add(a: i32, b: i32) -> i32 {
    (a + b).clamp(i32::from(i16::MIN), i32::from(i16::MAX))
}

fn sub(a: i32, b: i32) -> i32 {
    (a - b).clamp(i32::from(i16::MIN), i32::from(i16::MAX))
}

fn mult_r(a: i32, b: i32) -> i32 {
    if a == i32::from(i16::MIN) && b == i32::from(i16::MIN) {
        i32::from(i16::MAX)
    } else {
        (a * b + 16384) >> 15
    }
}

struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Bits<'_> {
    /// The next `count` bits as a number, least significant bit first
    fn take(&mut self, count: u32) -> i32 {
        let mut value = 0;
        for i in 0..count {
            let bit = (self.data[self.pos / 8] >> (self.pos % 8)) & 1;
            value |= i32::from(bit) << i;
            self.pos += 1;
        }
        value
    }
}

/// A frame's parameters: log-area ratios for the short-term filter, then four subframes of 40 samples
struct Frame {
    larc: [i32; 8],
    subframes: [Subframe; 4],
}

/// Long-term predictor lag and gain, then the grid position, block amplitude and 13 pulses of the residual
#[derive(Clone, Copy, Default)]
struct Subframe {
    lag: i32,
    gain: usize,
    grid: usize,
    xmaxc: i32,
    pulses: [i32; 13],
}

impl Frame {
    fn read(bits: &mut Bits) -> Self {
        let mut larc = [0; 8];
        for (lar, &count) in larc.iter_mut().zip(&LAR_BITS) {
            *lar = bits.take(count);
        }
        let mut subframes = [Subframe::default(); 4];
        for subframe in &mut subframes {
            subframe.lag = bits.take(7);
            subframe.gain = bits.take(2) as usize;
            subframe.grid = bits.take(2) as usize;
            subframe.xmaxc = bits.take(6);
            for pulse in &mut subframe.pulses {
                *pulse = bits.take(3);
            }
        }
        Self { larc, subframes }
    }
}

struct Decoder {
    /// The reconstructed short-term residual: the last 120 samples of the frame before, then this frame's 160
    drp: [i32; 120 + FRAME_SAMPLES],
    /// The last valid long-term predictor lag
    nrp: i32,
    /// The frame before's decoded log-area ratios
    larpp: [i32; 8],
    /// The short-term synthesis filter's state
    v: [i32; 9],
    /// The de-emphasis filter's state
    msr: i32,
}

impl Decoder {
    fn new() -> Self {
        Self { drp: [0; 120 + FRAME_SAMPLES], nrp: 40, larpp: [0; 8], v: [0; 9], msr: 0 }
    }

    fn decode(&mut self, frame: &Frame) -> [i32; FRAME_SAMPLES] {
        // The residual of each subframe, plus the long-term prediction from the samples before it
        for (j, subframe) in frame.subframes.iter().enumerate() {
            let erp = residual(subframe);
            let nr = if (40..=120).contains(&subframe.lag) { subframe.lag } else { self.nrp };
            self.nrp = nr;
            let brp = QLB[subframe.gain];
            let start = 120 + j * 40;
            for k in 0..40 {
                let drpp = mult_r(brp, self.drp[start + k - nr as usize]);
                self.drp[start + k] = add(erp[k], drpp);
            }
        }
        let mut s = [0; FRAME_SAMPLES];
        s.copy_from_slice(&self.drp[120..]);
        self.drp.copy_within(FRAME_SAMPLES.., 0);

        // The short-term synthesis filter. For the first 40 samples, its log-area ratios are interpolated between the
        // frame before's and this frame's.
        let larpp = decode_lars(&frame.larc);
        let mut larp = [[0; 8]; 4];
        for i in 0..8 {
            let (before, now) = (self.larpp[i], larpp[i]);
            larp[0][i] = add(add(before >> 2, now >> 2), before >> 1);
            larp[1][i] = add(before >> 1, now >> 1);
            larp[2][i] = add(add(before >> 2, now >> 2), now >> 1);
            larp[3][i] = now;
        }
        self.larpp = larpp;
        for (larp, (start, end)) in larp.iter().zip([(0, 13), (13, 27), (27, 40), (40, FRAME_SAMPLES)]) {
            let rrp = larp.map(reflection_coefficient);
            for sample in &mut s[start..end] {
                let mut sri = *sample;
                for i in (0..8).rev() {
                    sri = sub(sri, mult_r(rrp[i], self.v[i]));
                    self.v[i + 1] = add(self.v[i], mult_r(rrp[i], sri));
                }
                self.v[0] = sri;
                *sample = sri;
            }
        }

        // De-emphasis, then the samples are doubled and their lowest 3 bits cleared
        for sample in &mut s {
            self.msr = add(*sample, mult_r(self.msr, 28180));
            *sample = add(self.msr, self.msr) & !7;
        }
        s
    }
}

/// A subframe's residual: its 13 pulses, every third sample from the grid position on, scaled by the block amplitude
fn residual(subframe: &Subframe) -> [i32; 40] {
    // The block amplitude's exponent and mantissa
    let mut exp = if subframe.xmaxc > 15 { (subframe.xmaxc >> 3) - 1 } else { 0 };
    let mut mant = subframe.xmaxc - (exp << 3);
    if mant == 0 {
        exp = -4;
        mant = 7;
    } else {
        while mant <= 7 {
            mant = mant << 1 | 1;
            exp -= 1;
        }
        mant -= 8;
    }
    let temp1 = FAC[mant as usize];
    let temp2 = 6 - exp;
    let temp3 = if temp2 > 0 { 1 << (temp2 - 1) } else { 0 };
    let mut erp = [0; 40];
    for (i, &pulse) in subframe.pulses.iter().enumerate() {
        // 3 bits without a sign become -7, -5, ... 7
        let temp = ((pulse << 1) - 7) << 12;
        erp[subframe.grid + 3 * i] = add(mult_r(temp1, temp), temp3) >> temp2;
    }
    erp
}

fn decode_lars(larc: &[i32; 8]) -> [i32; 8] {
    let mut larpp = [0; 8];
    for i in 0..8 {
        let temp = sub(add(larc[i], LAR_MIC[i]) << 10, LAR_B[i] << 1);
        let temp = mult_r(LAR_INVA[i], temp);
        larpp[i] = add(temp, temp);
    }
    larpp
}

/// Turns an interpolated log-area ratio into a reflection coefficient for the filter
fn reflection_coefficient(larp: i32) -> i32 {
    let temp = if larp == i32::from(i16::MIN) { i32::from(i16::MAX) } else { larp.abs() };
    let temp = if temp < 11059 {
        temp << 1
    } else if temp < 20070 {
        temp + 11059
    } else {
        add(temp >> 2, 26112)
    };
    if larp < 0 { -temp } else { temp }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_block_of_a_file() {
        // The first block of a tone (a sweep with noise) that ffmpeg encoded with libgsm, and some of the samples that
        // libgsm decodes it to (ffmpeg's own decoder gives the same)
        #[rustfmt::skip]
        let block = [
            0x0f, 0x57, 0x0d, 0x0d, 0x89, 0x22, 0xd3, 0xbf, 0x5b, 0x4e, 0x92, 0xe6, 0xea, 0x6c, 0x55, 0x65, 0x8a, 0xd3,
            0x00, 0xce, 0x0d, 0xc4, 0xc7, 0x71, 0xad, 0xda, 0x92, 0x0d, 0xd4, 0x04, 0xcd, 0x39, 0x2f, 0xa1, 0x36, 0x48,
            0xb8, 0x35, 0xcf, 0x88, 0x65, 0xa0, 0xb8, 0x92, 0xe1, 0xae, 0x7a, 0xa6, 0x0c, 0x04, 0xae, 0x5c, 0xd3, 0xa4,
            0xf1, 0xea, 0x9c, 0x89, 0x63, 0xd9, 0x64, 0xfb, 0xb2, 0x84, 0x09,
        ];
        let samples = decode(&block);
        assert_eq!(samples.len(), 320);
        assert_eq!(samples[0..8], [0, 4800, 5064, 4792, 10872, 10904, 10416, 16048]);
        assert_eq!(samples[100..108], [-3968, -3512, -2232, 2176, 5088, 7144, 9096, 9760]);
        assert_eq!(samples[312..320], [7296, 4680, 824, -4344, -10384, -10752, -9536, -8744]);
        // A part block is left out
        assert_eq!(decode(&block[..64]).len(), 0);
    }

    #[test]
    fn bits_are_read_least_significant_first() {
        let mut bits = Bits { data: &[0b1010_1101, 0b0000_0011], pos: 0 };
        assert_eq!(bits.take(3), 0b101);
        assert_eq!(bits.take(6), 0b110101);
        assert_eq!(bits.take(2), 0b01);
    }

    #[test]
    fn pulse_amplitudes() {
        // Block amplitude 0: exponent -4, mantissa 7, so pulse 7 (+7) is ((32767 * 28672 + 16384) >> 15) + 512 >> 10
        let mut subframe = Subframe { pulses: [7; 13], ..Default::default() };
        assert_eq!(residual(&subframe)[0], 28);
        assert_eq!(residual(&subframe)[1], 0);
        // Block amplitude 63: exponent 6, mantissa 7, not shifted at all
        subframe.xmaxc = 63;
        subframe.grid = 3;
        subframe.pulses = [0; 13];
        assert_eq!(residual(&subframe)[3], -28671);
        assert_eq!(residual(&subframe)[0], 0);
    }
}
