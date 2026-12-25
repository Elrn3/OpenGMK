//! Pictures in DDS files, the way Direct3D keeps textures. The exes that GameMaker: Studio makes have the pictures of
//! their particle shapes in this form.

use crate::windows::host::Pixels;

const HEADER: usize = 128;

/// What D3DX adds before it rounds a number down to 8 bits, in 32nds, for each place in a block of 4 by 4 pixels.
/// That's what it does unless it's told not to, and it shows wherever a picture had more than 8 bits. (Found by
/// comparing the real runtime's pictures of particle shapes with what's in the file, see gmsref/reference.txt)
const DITHER: [[u32; 4]; 4] = [[31, 15, 27, 11], [19, 3, 23, 7], [25, 9, 29, 13], [21, 5, 17, 1]];

fn number(file: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(file.get(at..at + 4)?.try_into().ok()?))
}

/// How the pixels of a picture are written: either in blocks of 4 by 4, or one by one
enum Form {
    Dxt1,
    Dxt3,
    Dxt5,
    /// Bytes for a pixel, and which bits are red, green, blue and alpha
    Plain(usize, [u32; 4]),
}

/// `value` / `parts` as a whole number, at this place in a block
fn whole(value: u32, parts: u32, place: usize, dither: bool) -> u8 {
    let more = if dither { DITHER[place / 4][place % 4] } else { 16 };
    ((value * 32 + more * parts) / (32 * parts)) as u8
}

/// The largest picture in a DDS file, the way D3DX reads it, with or without `dither`ing. None if it isn't one, or one
/// that this doesn't know.
pub fn read(file: &[u8], dither: bool) -> Option<Pixels> {
    if !file.starts_with(b"DDS ") {
        return None
    }
    let (height, width) = (number(file, 12)? as usize, number(file, 16)? as usize);
    if !(1..=16384).contains(&width) || !(1..=16384).contains(&height) {
        return None
    }
    let form = match file.get(84..88)? {
        b"DXT1" => Form::Dxt1,
        b"DXT2" | b"DXT3" => Form::Dxt3,
        b"DXT4" | b"DXT5" => Form::Dxt5,
        [0, 0, 0, 0] => {
            let bits = number(file, 88)?;
            let masks = [number(file, 92)?, number(file, 96)?, number(file, 100)?, number(file, 104)?];
            matches!(bits, 8 | 16 | 24 | 32).then_some(Form::Plain(bits as usize / 8, masks))?
        },
        _ => return None,
    };
    let data = file.get(HEADER..)?;
    let mut rgba = vec![0; width * height * 4];
    match form {
        Form::Plain(bytes, masks) => {
            for (pixel, out) in data.chunks_exact(bytes).zip(rgba.chunks_exact_mut(4)) {
                let bits = pixel.iter().rev().fold(0, |bits, &byte| bits << 8 | u32::from(byte));
                for (part, mask) in masks.into_iter().enumerate() {
                    out[part] = match (mask, part) {
                        (0, 3) => 255,
                        (0, _) => 0,
                        _ => {
                            let (value, most) = (bits & mask, mask >> mask.trailing_zeros());
                            ((u64::from(value >> mask.trailing_zeros()) * 510 / u64::from(most) + 1) / 2) as u8
                        },
                    };
                }
            }
        },
        _ => {
            let size = if matches!(form, Form::Dxt1) { 8 } else { 16 };
            let across = (width + 3) / 4;
            for (n, block) in data.chunks_exact(size).take(across * ((height + 3) / 4)).enumerate() {
                let pixels = match form {
                    Form::Dxt1 => colors(block, true, dither),
                    Form::Dxt3 => {
                        let mut pixels = colors(&block[8..], false, dither);
                        for (i, pixel) in pixels.iter_mut().enumerate() {
                            pixel[3] = (block[i / 2] >> (i % 2 * 4) & 15) * 17;
                        }
                        pixels
                    },
                    _ => {
                        let mut pixels = colors(&block[8..], false, dither);
                        let codes = block[2..8].iter().rev().fold(0u64, |bits, &byte| bits << 8 | u64::from(byte));
                        for (i, pixel) in pixels.iter_mut().enumerate() {
                            let (value, parts) = alpha(block[0], block[1], (codes >> (3 * i) & 7) as u32);
                            pixel[3] = whole(value, parts, i, dither);
                        }
                        pixels
                    },
                };
                for (i, pixel) in pixels.into_iter().enumerate() {
                    let (x, y) = (n % across * 4 + i % 4, n / across * 4 + i / 4);
                    if x < width && y < height {
                        rgba[(y * width + x) * 4..][..4].copy_from_slice(&pixel);
                    }
                }
            }
        },
    }
    Some(Pixels { width: width as u32, height: height as u32, rgba })
}

/// One of the 8 transparencies that a block can pick from: its two own ones and steps between them. It's the first
/// number divided by the second.
fn alpha(first: u8, second: u8, code: u32) -> (u32, u32) {
    let (a, b) = (u32::from(first), u32::from(second));
    match code {
        0 => (a, 1),
        1 => (b, 1),
        _ if a > b => ((8 - code) * a + (code - 1) * b, 7),
        6 => (0, 1),
        7 => (255, 1),
        _ => ((6 - code) * a + (code - 1) * b, 5),
    }
}

/// The 16 pixels of a block, which can each pick from 4 colors. `clear` is for DXT1, where the last of the colors can
/// be a transparent one.
fn colors(block: &[u8], clear: bool, dither: bool) -> [[u8; 4]; 16] {
    let word = |at: usize| u16::from_le_bytes([block[at], block[at + 1]]);
    let color = |word: u16| [word >> 11, word >> 5 & 63, word & 31].map(u32::from);
    let (first, second) = (color(word(0)), color(word(2)));
    let three = clear && word(0) <= word(2);
    let codes = u32::from_le_bytes([block[4], block[5], block[6], block[7]]);
    std::array::from_fn(|i| {
        // How much of the two colors there is in this pixel's
        let (a, b) = match codes >> (2 * i) & 3 {
            0 => (1, 0),
            1 => (0, 1),
            2 if three => (1, 1),
            2 => (2, 1),
            _ if three => return [0; 4],
            _ => (1, 2),
        };
        let part = |n: usize, most: u32| whole((a * first[n] + b * second[n]) * 255, (a + b) * most, i, dither);
        [part(0, 31), part(1, 63), part(2, 31), 255]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(width: u8, height: u8, name: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut file = vec![0; HEADER];
        file[..4].copy_from_slice(b"DDS ");
        (file[12], file[16]) = (height, width);
        file[84..88].copy_from_slice(name);
        file.extend_from_slice(data);
        file
    }

    #[test]
    fn blocks() {
        // The first pixels go through the 8 steps between 254 and 2; the colors are white, and red for the last row
        let codes = (0..8u64).fold(0, |bits, i| bits | i << (3 * i)).to_le_bytes();
        let mut block = vec![254, 2];
        block.extend_from_slice(&codes[..6]);
        block.extend_from_slice(&[255, 255, 0, 0xf8, 0, 0, 0, 0x55]);
        let picture = read(&file(6, 4, b"DXT5", &block.repeat(2)), false).unwrap();
        assert_eq!((picture.width, picture.height, picture.rgba.len()), (6, 4, 96));
        let alphas: Vec<u8> = [0, 1, 2, 3, 6, 7, 8, 9].iter().map(|p| picture.rgba[p * 4 + 3]).collect();
        assert_eq!(alphas, [254, 2, 218, 182, 146, 110, 74, 38]);
        assert_eq!((&picture.rgba[..3], &picture.rgba[18 * 4..][..3]), (&[255u8, 255, 255][..], &[255u8, 0, 0][..]));
        // DXT1 has a transparent color if the first one isn't the greater one
        let picture = read(&file(4, 4, b"DXT1", &[0, 0, 255, 255, 0b1110_0100, 0, 0, 0]), false).unwrap();
        assert_eq!(picture.rgba[..16], [0, 0, 0, 255, 255, 255, 255, 255, 128, 128, 128, 255, 0, 0, 0, 0]);
        assert!(read(b"DDS ", true).is_none() && read(&file(4, 4, b"ABCD", &[0; 16]), true).is_none());
    }

    #[test]
    fn dithering() {
        // 6/7 of 1 more than 0 everywhere: only where less than 1/7 is added, it's still 0
        let codes = (0..16u64).fold(0u64, |bits, i| bits | 2 << (3 * i)).to_le_bytes();
        let mut block = vec![1, 0];
        block.extend_from_slice(&codes[..6]);
        block.extend_from_slice(&[255; 8]);
        let picture = read(&file(4, 4, b"DXT5", &block), true).unwrap();
        let alphas: Vec<u8> = picture.rgba.chunks(4).map(|pixel| pixel[3]).collect();
        assert_eq!(alphas, [1, 1, 1, 1, 1, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0]);
        assert!(picture.rgba.chunks(4).all(|pixel| pixel[..3] == [255; 3]));
    }

    #[test]
    fn plain_pixels() {
        let mut file = file(2, 1, &[0; 4], &[1, 2, 3, 4, 255, 0, 128, 0]);
        file[88] = 32;
        for (part, mask) in [0xff_0000u32, 0xff00, 0xff, 0xff00_0000].into_iter().enumerate() {
            file[92 + 4 * part..][..4].copy_from_slice(&mask.to_le_bytes());
        }
        assert_eq!(read(&file, true).unwrap().rgba, [3, 2, 1, 4, 128, 0, 255, 0]);
        // 5, 6 and 5 bits, and nothing about transparency
        file[88] = 16;
        for (part, mask) in [0xf800u32, 0x07e0, 0x001f, 0].into_iter().enumerate() {
            file[92 + 4 * part..][..4].copy_from_slice(&mask.to_le_bytes());
        }
        file[128..132].copy_from_slice(&[0x1f, 0xf8, 0, 0x04]);
        assert_eq!(read(&file, false).unwrap().rgba, [255, 0, 255, 255, 0, 130, 0, 255]);
    }
}
