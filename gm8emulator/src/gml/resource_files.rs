//! IWannaOpen: the files GameMaker 8's editor exports a single sprite or background to (.gmspr and .gmbck). Games can
//! load them while they run. The layout follows gm8runner's loader (MIT, see docs/licences.md of IWannaOpen).

use crate::asset::sprite::{self, BoundingBox, ColliderShape};
use byteorder::{ReadBytesExt, LE};
use flate2::read::ZlibDecoder;
use image::RgbaImage;
use std::io::{self, Read};

/// How all of GameMaker's files start
const MAGIC: i32 = 1234321;
/// The largest side of a picture that's believed
const LARGEST_SIDE: i32 = 32768;

pub struct SpriteFile {
    /// At least one picture, all of them as large as the first
    pub frames: Vec<RgbaImage>,
    pub origin: (i32, i32),
    /// None if the mask is precise
    pub shape: Option<ColliderShape>,
    pub alpha_tolerance: u8,
    pub separate_masks: bool,
    /// None if it's found from the pictures
    pub bounding_box: Option<BoundingBox>,
}

fn wrong(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.to_owned())
}

/// The contents of a file after its header
fn unpack(mut file: &[u8]) -> io::Result<Vec<u8>> {
    if file.read_i32::<LE>()? != MAGIC {
        return Err(wrong("not a file of GameMaker 8's"))
    }
    let size = file.read_u32::<LE>()? as usize;
    let mut contents = Vec::new();
    ZlibDecoder::new(&file[..size.min(file.len())]).read_to_end(&mut contents)?;
    Ok(contents)
}

/// A picture, or None if it has no pixels
fn picture(data: &mut &[u8]) -> io::Result<Option<RgbaImage>> {
    if data.read_i32::<LE>()? != 800 {
        return Err(wrong("unknown kind of picture"))
    }
    let (width, height) = (data.read_i32::<LE>()?, data.read_i32::<LE>()?);
    if !(0..=LARGEST_SIDE).contains(&width) || !(0..=LARGEST_SIDE).contains(&height) {
        return Err(wrong("impossible size of a picture"))
    }
    if width == 0 || height == 0 {
        return Ok(None)
    }
    let length = data.read_u32::<LE>()? as usize;
    let size = width as usize * height as usize * 4;
    if length < size || data.len() < length {
        return Err(wrong("a picture is cut off"))
    }
    let mut pixels = data[..size].to_vec();
    *data = &data[length..];
    pixels.chunks_exact_mut(4).for_each(|pixel| pixel.swap(0, 2));
    let mut image = RgbaImage::from_vec(width as u32, height as u32, pixels).unwrap();
    sprite::spread_colours(&mut image);
    Ok(Some(image))
}

pub fn read_sprite(file: &[u8]) -> io::Result<SpriteFile> {
    let contents = unpack(file)?;
    let mut data = contents.as_slice();
    if data.read_i32::<LE>()? != 800 {
        return Err(wrong("unknown version of a sprite"))
    }
    let origin = (data.read_i32::<LE>()?, data.read_i32::<LE>()?);
    let count = data.read_i32::<LE>()?;
    let mut frames = Vec::new();
    for _ in 0..count {
        frames.extend(picture(&mut data)?);
    }
    let (width, height) = frames.first().ok_or_else(|| wrong("a sprite without pictures"))?.dimensions();
    if frames.iter().any(|frame| frame.dimensions() != (width, height)) {
        return Err(wrong("a sprite with pictures of different sizes"))
    }
    let shape = match data.read_i32::<LE>()? {
        1 => Some(ColliderShape::Rectangle),
        2 => Some(ColliderShape::Ellipse),
        3 => Some(ColliderShape::Diamond),
        _ => None,
    };
    let alpha_tolerance = data.read_i32::<LE>()?.clamp(0, 255) as u8;
    let separate_masks = data.read_i32::<LE>()? != 0;
    let mode = data.read_i32::<LE>()?;
    let mut side = |largest: u32| Ok::<_, io::Error>(data.read_i32::<LE>()?.clamp(0, largest as i32 - 1) as u32);
    let (left, right, bottom, top) = (side(width)?, side(width)?, side(height)?, side(height)?);
    let bounding_box = match mode {
        1 => Some(BoundingBox { left: 0, right: width - 1, top: 0, bottom: height - 1 }),
        2 => Some(BoundingBox { left, right, top, bottom }),
        _ => None,
    };
    Ok(SpriteFile { frames, origin, shape, alpha_tolerance, separate_masks, bounding_box })
}

pub fn read_background(file: &[u8]) -> io::Result<RgbaImage> {
    let contents = unpack(file)?;
    let mut data = contents.as_slice();
    if data.read_i32::<LE>()? != 710 {
        return Err(wrong("unknown version of a background"))
    }
    // Whether it's a set of tiles, and how these lie: only the editor needs to know
    for _ in 0..7 {
        data.read_i32::<LE>()?;
    }
    picture(&mut data)?.ok_or_else(|| wrong("a background without a picture"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{write::ZlibEncoder, Compression};
    use std::io::Write;

    fn file(values: &[i32]) -> Vec<u8> {
        let mut packed = ZlibEncoder::new(Vec::new(), Compression::default());
        for value in values {
            packed.write_all(&value.to_le_bytes()).unwrap();
        }
        let packed = packed.finish().unwrap();
        let mut file = MAGIC.to_le_bytes().to_vec();
        file.extend((packed.len() as u32).to_le_bytes());
        file.extend(packed);
        file
    }

    #[test]
    fn sprites_and_backgrounds() {
        // Two pictures of 2x1 pixels: the first has a red pixel and a transparent one, which takes on the red
        let first = [800, 2, 1, 8, 0xFFFF0000u32 as i32, 0x00123456];
        let second = [800, 2, 1, 8, 0xFF0000FFu32 as i32, 0xFF00FF00u32 as i32];
        let mask = [1, 5, 1, 2, 1, 1, 0, 0];
        let values: Vec<i32> = [800, 3, -4, 2].iter().chain(&first).chain(&second).chain(&mask).copied().collect();
        let sprite = read_sprite(&file(&values)).unwrap();
        assert_eq!(sprite.origin, (3, -4));
        assert_eq!(sprite.frames.len(), 2);
        assert_eq!(sprite.frames[0].as_raw(), &[255, 0, 0, 255, 255, 0, 0, 0]);
        assert_eq!(sprite.frames[1].as_raw(), &[0, 0, 255, 255, 0, 255, 0, 255]);
        assert!(matches!(sprite.shape, Some(ColliderShape::Rectangle)));
        assert!(sprite.separate_masks && sprite.alpha_tolerance == 5);
        let sides = sprite.bounding_box.map(|b| (b.left, b.right, b.top, b.bottom));
        assert_eq!(sides, Some((1, 1, 0, 0)));
        assert!(read_background(&file(&values)).is_err());

        let values: Vec<i32> = [710, 0, 16, 16, 0, 0, 0, 0].iter().chain(&second).copied().collect();
        assert_eq!(read_background(&file(&values)).unwrap().dimensions(), (2, 1));
        assert!(read_sprite(b"not a sprite").is_err());
    }
}
