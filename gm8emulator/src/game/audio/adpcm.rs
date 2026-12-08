//! Decoders for the compressed WAV formats that Windows plays with its built-in codecs: Microsoft ADPCM (format 2),
//! IMA ADPCM (format 0x11) and GSM 06.10 (format 0x31, decoded in gsm610.rs). Games made with GameMaker 8 sometimes
//! have sounds in these formats, which the WAV players here don't read, so such a file is turned into an ordinary
//! 16-bit PCM WAV when it's loaded.
//! Local patch for the Android port (also used on Windows).

use super::gsm610;

const MS_ADPCM: u16 = 0x0002;
const IMA_ADPCM: u16 = 0x0011;
const GSM610: u16 = 0x0031;

/// MS ADPCM's adaptation table and its standard coefficient pairs (a file may give its own coefficients)
const MS_ADAPTATION: [i32; 16] = [230, 230, 230, 230, 307, 409, 512, 614, 768, 614, 512, 409, 307, 230, 230, 230];
const MS_COEFFICIENTS: [(i32, i32); 7] = [(256, 0), (512, -256), (0, 0), (192, 64), (240, 0), (460, -208), (392, -232)];

const IMA_INDEX: [i32; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];
#[rustfmt::skip]
const IMA_STEPS: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66, 73, 80, 88, 97, 107,
    118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449, 494, 544, 598, 658, 724, 796, 876, 963,
    1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894,
    6484, 7132, 7845, 8630, 9493, 10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794,
    32767,
];

/// If `wav` is a RIFF WAVE file in one of these formats, returns it decoded as a 16-bit PCM WAV file. `None` for
/// anything else (including a broken file).
pub fn to_pcm_wav(wav: &[u8]) -> Option<Vec<u8>> {
    if wav.get(0..4) != Some(b"RIFF") || wav.get(8..12) != Some(b"WAVE") {
        return None
    }
    let (mut fmt, mut data, mut fact) = (None, None, None);
    let mut pos = 12usize;
    while let (Some(id), Some(size)) = (wav.get(pos..pos + 4), u32_at(wav, pos + 4)) {
        let body = pos + 8;
        let end = body.saturating_add(size as usize).min(wav.len());
        match id {
            b"fmt " => fmt = Some(&wav[body..end]),
            b"data" => data = Some(&wav[body..end]),
            b"fact" => fact = u32_at(wav, body),
            _ => (),
        }
        // Chunks are padded to an even size
        pos = body.saturating_add(size as usize).saturating_add(size as usize & 1);
    }
    let (fmt, data) = (fmt?, data?);
    let tag = u16_at(fmt, 0)?;
    if tag != MS_ADPCM && tag != IMA_ADPCM && tag != GSM610 {
        return None
    }
    let channels = usize::from(u16_at(fmt, 2)?);
    let rate = u32_at(fmt, 4)?;
    let block_align = usize::from(u16_at(fmt, 12)?);
    if !(1..=2).contains(&channels) || rate == 0 || block_align == 0 {
        return None
    }
    let mut samples = match tag {
        MS_ADPCM => decode_ms(fmt, data, channels, block_align)?,
        IMA_ADPCM => decode_ima(data, channels, block_align)?,
        // Windows' GSM codec only does mono in 65-byte blocks (but at several sample rates)
        _ if channels == 1 && block_align == gsm610::BLOCK_SIZE => gsm610::decode(data),
        _ => return None,
    };
    // The fact chunk gives the real length; the last block is usually only partly used
    if let Some(frames) = fact {
        samples.truncate((frames as usize).saturating_mul(channels));
    }
    Some(pcm_wav(&samples, channels as u16, rate))
}

fn u16_at(bytes: &[u8], pos: usize) -> Option<u16> {
    bytes.get(pos..pos + 2).map(|b| u16::from_le_bytes([b[0], b[1]]))
}

fn i16_at(bytes: &[u8], pos: usize) -> Option<i32> {
    bytes.get(pos..pos + 2).map(|b| i32::from(i16::from_le_bytes([b[0], b[1]])))
}

fn u32_at(bytes: &[u8], pos: usize) -> Option<u32> {
    bytes.get(pos..pos + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn clamp16(x: i32) -> i32 {
    x.clamp(i32::from(i16::MIN), i32::from(i16::MAX))
}

/// Interleaved samples. Each block starts with each channel's predictor, step size and first two samples, and then
/// has a 4-bit code for every further sample (high nibble first, channels taking turns).
fn decode_ms(fmt: &[u8], data: &[u8], channels: usize, block_align: usize) -> Option<Vec<i32>> {
    let header = 7 * channels;
    if block_align <= header {
        return None
    }
    let per_block = match u16_at(fmt, 18) {
        Some(n) if fmt.len() >= 20 && n >= 2 => usize::from(n),
        _ => (block_align - header) * 2 / channels + 2,
    };
    let coefficients = match u16_at(fmt, 20) {
        Some(count) if count > 0 => (0..usize::from(count))
            .map(|i| Some((i16_at(fmt, 22 + i * 4)?, i16_at(fmt, 24 + i * 4)?)))
            .collect::<Option<Vec<_>>>()
            .unwrap_or_else(|| MS_COEFFICIENTS.to_vec()),
        _ => MS_COEFFICIENTS.to_vec(),
    };
    let mut out = Vec::with_capacity(data.len() / block_align * per_block * channels + per_block * channels);
    for block in data.chunks(block_align) {
        if block.len() < header {
            break
        }
        let mut state = [(0i32, 0i32, 0i32, 0i32, 0i32); 2]; // coefficient 1, coefficient 2, delta, sample 1, sample 2
        for ch in 0..channels {
            let (c1, c2) = *coefficients.get(usize::from(block[ch])).unwrap_or(&MS_COEFFICIENTS[0]);
            let delta = i16_at(block, channels + ch * 2)?;
            let sample1 = i16_at(block, channels * 3 + ch * 2)?;
            let sample2 = i16_at(block, channels * 5 + ch * 2)?;
            state[ch] = (c1, c2, delta, sample1, sample2);
        }
        // The two samples in the header come first, the older one first
        for ch in 0..channels {
            out.push(state[ch].4);
        }
        for ch in 0..channels {
            out.push(state[ch].3);
        }
        let mut written = 2;
        let mut ch = 0;
        'block: for &byte in &block[header..] {
            for nibble in [byte >> 4, byte & 0x0F] {
                if written >= per_block {
                    break 'block
                }
                let (c1, c2, delta, sample1, sample2) = &mut state[ch];
                let predicted = (*sample1 * *c1 + *sample2 * *c2) / 256;
                let signed = if nibble & 8 != 0 { i32::from(nibble) - 16 } else { i32::from(nibble) };
                let sample = clamp16(predicted + signed * *delta);
                *sample2 = *sample1;
                *sample1 = sample;
                *delta = ((MS_ADAPTATION[usize::from(nibble)] * *delta) >> 8).max(16);
                out.push(sample);
                ch += 1;
                if ch == channels {
                    ch = 0;
                    written += 1;
                }
            }
        }
    }
    Some(out)
}

/// Interleaved samples. Each block starts with each channel's first sample and step index; then the 4-bit codes come
/// low nibble first, in groups of 4 bytes (8 samples) per channel, channels taking turns.
fn decode_ima(data: &[u8], channels: usize, block_align: usize) -> Option<Vec<i32>> {
    let header = 4 * channels;
    if block_align <= header {
        return None
    }
    let per_block = (block_align - header) * 2 / channels + 1;
    let mut out = Vec::with_capacity(data.len() / block_align * per_block * channels + per_block * channels);
    for block in data.chunks(block_align) {
        if block.len() < header {
            break
        }
        let mut state = [(0i32, 0i32); 2]; // predictor, step index
        for ch in 0..channels {
            state[ch] = (i16_at(block, ch * 4)?, i32::from(block[ch * 4 + 2]).min(88));
        }
        let start = out.len();
        for ch in 0..channels {
            out.push(state[ch].0);
        }
        let body = &block[header..];
        let frames = (body.len() * 2 / channels).min(per_block - 1);
        out.resize(start + (1 + frames) * channels, 0);
        for ch in 0..channels {
            for i in 0..frames {
                // Sample i of this channel: which group of 4 bytes, and which nibble in it
                let byte = body[(i / 8) * 4 * channels + ch * 4 + (i % 8) / 2];
                let nibble = if i % 2 == 0 { byte & 0x0F } else { byte >> 4 };
                let (predictor, index) = &mut state[ch];
                let step = IMA_STEPS[*index as usize];
                let mut diff = step >> 3;
                if nibble & 1 != 0 {
                    diff += step >> 2;
                }
                if nibble & 2 != 0 {
                    diff += step >> 1;
                }
                if nibble & 4 != 0 {
                    diff += step;
                }
                if nibble & 8 != 0 {
                    diff = -diff;
                }
                *predictor = clamp16(*predictor + diff);
                *index = (*index + IMA_INDEX[usize::from(nibble)]).clamp(0, 88);
                out[start + (1 + i) * channels + ch] = *predictor;
            }
        }
    }
    Some(out)
}

fn pcm_wav(samples: &[i32], channels: u16, rate: u32) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut wav = Vec::with_capacity(44 + samples.len() * 2);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&channels.to_le_bytes());
    wav.extend_from_slice(&rate.to_le_bytes());
    wav.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
    wav.extend_from_slice(&(channels * 2).to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    for &sample in samples {
        wav.extend_from_slice(&(sample as i16).to_le_bytes());
    }
    wav
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adpcm_wav(tag: u16, channels: u16, block_align: u16, extra: &[u8], data: &[u8]) -> Vec<u8> {
        let mut fmt = Vec::new();
        fmt.extend_from_slice(&tag.to_le_bytes());
        fmt.extend_from_slice(&channels.to_le_bytes());
        fmt.extend_from_slice(&22050u32.to_le_bytes());
        fmt.extend_from_slice(&11025u32.to_le_bytes());
        fmt.extend_from_slice(&block_align.to_le_bytes());
        fmt.extend_from_slice(&4u16.to_le_bytes());
        fmt.extend_from_slice(&(extra.len() as u16).to_le_bytes());
        fmt.extend_from_slice(extra);
        let mut wav = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        wav.extend_from_slice(&(fmt.len() as u32).to_le_bytes());
        wav.extend_from_slice(&fmt);
        if fmt.len() % 2 == 1 {
            wav.push(0);
        }
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
        wav.extend_from_slice(data);
        wav
    }

    fn samples(pcm: &[u8]) -> Vec<i16> {
        pcm[44..].chunks(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect()
    }

    #[test]
    fn ms_adpcm_block() {
        // One mono block: predictor 0 (256, 0), delta 16, sample1 100, sample2 50, then codes 1 and -1 (0xF)
        let mut block = vec![0u8];
        block.extend_from_slice(&16i16.to_le_bytes());
        block.extend_from_slice(&100i16.to_le_bytes());
        block.extend_from_slice(&50i16.to_le_bytes());
        block.push(0x1F);
        let extra = [4u8, 0, 7, 0]; // 4 samples per block, 7 coefficients follow (left out: the standard ones are used)
        let pcm = to_pcm_wav(&adpcm_wav(MS_ADPCM, 1, 8, &extra, &block)).unwrap();
        // 50, 100, then 100*256/256 + 1*16 = 116 (delta stays 16), then 116 - 16 = 100
        assert_eq!(samples(&pcm), vec![50, 100, 116, 100]);
    }

    #[test]
    fn ima_adpcm_block() {
        // One mono block: first sample 1000, step index 0, then codes 4 (+7+0) and 0x0C (-...)
        let mut block = 1000i16.to_le_bytes().to_vec();
        block.extend_from_slice(&[0, 0]);
        block.push(0xC4);
        let pcm = to_pcm_wav(&adpcm_wav(IMA_ADPCM, 1, 5, &[], &block)).unwrap();
        // code 4: step 7 -> diff 7/8 + 7 = 0 + 7 = 7 -> 1007, index 0 + 2 = 2 (step 9)
        // code 12: diff 9/8 + 9 = 10, negative -> 997
        assert_eq!(samples(&pcm), vec![1000, 1007, 997]);
    }

    #[test]
    fn gsm_blocks() {
        // A block has 320 samples; GSM is only read in mono, in 65-byte blocks
        let block = [0x55u8; 65];
        let pcm = to_pcm_wav(&adpcm_wav(GSM610, 1, 65, &[0x40, 0x01], &block)).unwrap();
        assert_eq!(samples(&pcm).len(), 320);
        assert!(to_pcm_wav(&adpcm_wav(GSM610, 2, 65, &[0x40, 0x01], &block)).is_none());
        assert!(to_pcm_wav(&adpcm_wav(GSM610, 1, 64, &[0x40, 0x01], &block[..64])).is_none());
    }

    #[test]
    fn plain_pcm_is_left_alone() {
        assert!(to_pcm_wav(&pcm_wav(&[1, 2, 3], 1, 8000)).is_none());
    }

    /// `GM8_TEST_WAVS` can list compressed WAV files, separated by `;`, each with a file next to it that has the same
    /// name plus `.ref.raw` and holds what another decoder makes of it, as 16-bit little-endian samples (for example
    /// `ffmpeg -i x.wav -f s16le x.wav.ref.raw`). Our samples must be the same. The other decoder may give more at the
    /// end, where the fact chunk says the sound ends partway through the last block.
    #[test]
    fn same_as_reference_decoder() {
        let Ok(paths) = std::env::var("GM8_TEST_WAVS") else { return };
        for path in paths.split(';').filter(|p| !p.is_empty()) {
            let ours = samples(&to_pcm_wav(&std::fs::read(path).unwrap()).unwrap());
            let reference = std::fs::read(format!("{}.ref.raw", path)).unwrap();
            let reference: Vec<i16> = reference.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
            assert!(reference.len() >= ours.len(), "{}: {} samples, the reference has {}", path, ours.len(), reference.len());
            if let Some(i) = ours.iter().zip(&reference).position(|(a, b)| a != b) {
                panic!("{}: sample {} is {}, the reference has {}", path, i, ours[i], reference[i]);
            }
            println!("{}: {} samples, all the same", path, ours.len());
        }
    }
}
