//! The pictures of GameMaker: Studio's particle shapes (IWannaOpen).
//!
//! They aren't the same as GameMaker 8's, and they are YoYo Games' work, so they aren't part of this program: they're
//! read from the exe of the game that is being played, which has them as DDS files (64 by 64, DXT5) one after another,
//! a plain white one first and then pt_shape_pixel to pt_shape_snow.

use minipc::dds;

/// How wide and high the pictures are
pub const SIZE: usize = 64;

/// How many shapes there are
const COUNT: usize = 14;

/// How the header of such a DDS file starts: its size, which fields it has, its height and its width
const HEADER: [u8; 20] =
    [b'D', b'D', b'S', b' ', 124, 0, 0, 0, 0x07, 0x10, 0, 0, SIZE as u8, 0, 0, 0, SIZE as u8, 0, 0, 0];
const HEADER_LEN: usize = 128;
const FILE_LEN: usize = HEADER_LEN + SIZE * SIZE;

/// The pictures of the 14 shapes in a GameMaker: Studio game's exe, in RGBA, rounded the way the real runner has them
pub fn find(exe: &[u8]) -> Option<Vec<Vec<u8>>> {
    let first = exe.windows(HEADER.len()).position(|w| w[0] == b'D' && w == HEADER)?;
    let files: Vec<&[u8]> = exe[first..].chunks_exact(FILE_LEN).take(COUNT + 1).collect();
    let complete = files.len() == COUNT + 1 && files.iter().all(|f| f.starts_with(&HEADER) && &f[84..88] == b"DXT5");
    if !complete {
        return None
    }
    files[1..].iter().map(|file| Some(dds::read(file, true)?.rgba)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_and_decodes_the_pictures() {
        let mut file = HEADER.to_vec();
        file.resize(HEADER_LEN, 0);
        file[84..88].copy_from_slice(b"DXT5");
        // White blocks whose first pixels go through the 8 levels between 254 and 2
        let codes = (0..8u64).fold(0, |bits, i| bits | i << (3 * i)).to_le_bytes();
        let mut block = vec![254, 2];
        block.extend_from_slice(&codes[..6]);
        block.extend_from_slice(&[255, 255, 0, 0, 0, 0, 0, 0]);
        file.extend(block.repeat(SIZE * SIZE / 16));
        let mut exe = b"MZ DDS DDDS ".to_vec();
        (0..COUNT + 1).for_each(|_| exe.extend_from_slice(&file));
        let pictures = find(&exe).unwrap();
        assert_eq!(pictures.len(), COUNT);
        let alphas: Vec<u8> = [0, 1, 2, 3, 64, 65, 66, 67].iter().map(|p| pictures[0][p * 4 + 3]).collect();
        assert_eq!(alphas, [254, 2, 218, 182, 146, 110, 74, 38]);
        assert_eq!(pictures[13][..3], [255, 255, 255]);
        exe.pop();
        assert!(find(&exe).is_none());
    }
}
