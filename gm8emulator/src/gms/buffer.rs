//! GameMaker: Studio's buffers: blocks of bytes that games read and write values in (IWannaOpen).
//!
//! A buffer is fixed (it can't grow), grows as it's written, or wraps around to its start. Each value is read or
//! written at the buffer's position, which then moves past it; peek and poke work at a given offset instead.
//! Values are little-endian, strings are UTF-8 with a 0 byte after them ("text" has none).
//!
//! How each value is aligned (the alignment given when the buffer is made) hasn't been checked against GameMaker:
//! Studio: here every value starts at a multiple of it.

use super::{
    formats,
    kernel::{self, Function},
    vm::{error, Var},
};
use crate::{
    game::Game,
    gml::{self, Context},
};

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Fixed,
    Grow,
    Wrap,
    Fast,
}

pub struct Buffer {
    data: Vec<u8>,
    kind: Kind,
    alignment: usize,
    pos: usize,
}

/// The value types: buffer_u8 and so on
#[derive(Clone, Copy, PartialEq)]
enum Type {
    U8,
    S8,
    U16,
    S16,
    U32,
    S32,
    F16,
    F32,
    F64,
    Bool,
    Str,
    U64,
    Text,
}

impl Type {
    fn from(value: &Var) -> gml::Result<Self> {
        Ok(match value.int()? {
            1 => Type::U8,
            2 => Type::S8,
            3 => Type::U16,
            4 => Type::S16,
            5 => Type::U32,
            6 => Type::S32,
            7 => Type::F16,
            8 => Type::F32,
            9 => Type::F64,
            10 => Type::Bool,
            11 => Type::Str,
            12 => Type::U64,
            13 => Type::Text,
            t => return Err(error(format!("{} isn't a buffer data type", t))),
        })
    }

    /// Bytes a value takes, or None for strings
    fn size(self) -> Option<usize> {
        match self {
            Type::U8 | Type::S8 | Type::Bool => Some(1),
            Type::U16 | Type::S16 | Type::F16 => Some(2),
            Type::U32 | Type::S32 | Type::F32 => Some(4),
            Type::F64 | Type::U64 => Some(8),
            Type::Str | Type::Text => None,
        }
    }
}

/// A half-precision float's bits for a value, rounded to nearest even
fn f16_bits(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32;
    let mant = bits & 0x7f_ffff;
    if exp == 0xff {
        return sign | 0x7c00 | if mant != 0 { 0x200 } else { 0 }
    }
    let e = exp - 127 + 15;
    if e >= 0x1f {
        return sign | 0x7c00
    }
    if e <= 0 {
        if e < -10 {
            return sign
        }
        let m = mant | 0x80_0000;
        let shift = (14 - e) as u32;
        let half = 1u32 << (shift - 1);
        let rounded = (m + half - 1 + ((m >> shift) & 1)) >> shift;
        return sign | rounded as u16
    }
    let rounded = mant + 0xfff + ((mant >> 13) & 1);
    if rounded & 0x80_0000 != 0 {
        // The mantissa overflowed into the exponent
        let e = e + 1;
        if e >= 0x1f {
            return sign | 0x7c00
        }
        return sign | ((e as u16) << 10)
    }
    sign | ((e as u16) << 10) | (rounded >> 13) as u16
}

fn f16_value(bits: u16) -> f64 {
    let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = i32::from((bits >> 10) & 0x1f);
    let mant = f64::from(bits & 0x3ff);
    sign * match exp {
        0 => mant * 2f64.powi(-24),
        0x1f => {
            if mant == 0.0 {
                f64::INFINITY
            } else {
                f64::NAN
            }
        },
        _ => (1.0 + mant / 1024.0) * 2f64.powi(exp - 15),
    }
}

/// A value's bytes. Numbers are cut down to the type as a C cast would: truncated toward zero, then wrapped.
fn encode(game: &mut Game, context: &mut Context, ty: Type, value: &Var) -> gml::Result<Vec<u8>> {
    let real = || value.real();
    let int = || real().map(|r| r as i64);
    Ok(match ty {
        Type::U8 | Type::S8 => vec![int()? as u8],
        Type::Bool => vec![u8::from(value.truthy())],
        Type::U16 | Type::S16 => (int()? as u16).to_le_bytes().to_vec(),
        Type::U32 | Type::S32 => (int()? as u32).to_le_bytes().to_vec(),
        Type::U64 => (int()? as u64).to_le_bytes().to_vec(),
        Type::F16 => f16_bits(real()? as f32).to_le_bytes().to_vec(),
        Type::F32 => (real()? as f32).to_le_bytes().to_vec(),
        Type::F64 => real()?.to_le_bytes().to_vec(),
        Type::Str | Type::Text => {
            let mut bytes = kernel::text(game, context, Some(value))?.as_ref().to_vec();
            if ty == Type::Str {
                bytes.push(0);
            }
            bytes
        },
    })
}

fn decode(ty: Type, bytes: &[u8]) -> Var {
    let take = |n: usize| {
        let mut b = [0u8; 8];
        b[..n].copy_from_slice(&bytes[..n]);
        b
    };
    Var::Real(match ty {
        Type::U8 => f64::from(bytes[0]),
        Type::S8 => f64::from(bytes[0] as i8),
        Type::Bool => f64::from(u8::from(bytes[0] != 0)),
        Type::U16 => f64::from(u16::from_le_bytes([bytes[0], bytes[1]])),
        Type::S16 => f64::from(i16::from_le_bytes([bytes[0], bytes[1]])),
        Type::F16 => f16_value(u16::from_le_bytes([bytes[0], bytes[1]])),
        Type::U32 => f64::from(u32::from_le_bytes(take(4)[..4].try_into().unwrap())),
        Type::S32 => f64::from(i32::from_le_bytes(take(4)[..4].try_into().unwrap())),
        Type::F32 => f64::from(f32::from_le_bytes(take(4)[..4].try_into().unwrap())),
        Type::F64 => f64::from_le_bytes(take(8)),
        Type::U64 => u64::from_le_bytes(take(8)) as f64,
        Type::Str | Type::Text => {
            let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
            return Var::Str(gml::String::from(&bytes[..end]))
        },
    })
}

impl Buffer {
    fn new(size: usize, kind: Kind, alignment: usize) -> Self {
        Self { data: vec![0; size], kind, alignment: alignment.max(1), pos: 0 }
    }

    fn align(&mut self) {
        let a = self.alignment;
        self.pos = (self.pos + a - 1) / a * a;
        if self.kind == Kind::Wrap && !self.data.is_empty() {
            self.pos %= self.data.len();
        }
    }

    /// Writes bytes at `at`, growing or wrapping as the buffer does; false if they don't fit
    fn put(&mut self, at: usize, bytes: &[u8]) -> Option<usize> {
        let len = self.data.len();
        match self.kind {
            Kind::Wrap => {
                if len == 0 {
                    return None
                }
                let mut at = at % len;
                for &b in bytes {
                    self.data[at] = b;
                    at = (at + 1) % len;
                }
                Some(at)
            },
            Kind::Grow => {
                let end = at + bytes.len();
                if end > len {
                    self.data.resize(end.max(len * 2), 0);
                }
                self.data[at..end].copy_from_slice(bytes);
                Some(end)
            },
            Kind::Fixed | Kind::Fast => {
                let end = at.checked_add(bytes.len()).filter(|&end| end <= len)?;
                self.data[at..end].copy_from_slice(bytes);
                Some(end)
            },
        }
    }

    /// The bytes of a value at `at`, and where it ends
    fn get(&self, at: usize, ty: Type) -> Option<(Vec<u8>, usize)> {
        let len = self.data.len();
        if len == 0 {
            return None
        }
        match ty.size() {
            Some(n) => {
                if self.kind == Kind::Wrap {
                    let bytes: Vec<u8> = (0..n).map(|i| self.data[(at + i) % len]).collect();
                    Some((bytes, (at + n) % len))
                } else {
                    let end = at.checked_add(n).filter(|&end| end <= len)?;
                    Some((self.data[at..end].to_vec(), end))
                }
            },
            None => {
                let start = if self.kind == Kind::Wrap { at % len } else { at };
                let rest = self.data.get(start..)?;
                let n = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
                let end = if ty == Type::Str { start + n + 1 } else { start + n };
                Some((rest[..n].to_vec(), end.min(len)))
            },
        }
    }
}

fn buffers(game: &mut Game) -> gml::Result<&mut Vec<Option<Buffer>>> {
    Ok(&mut game.gms.as_mut().ok_or_else(|| error("this isn't a GameMaker: Studio game".into()))?.state.buffers)
}

fn buffer<'a>(game: &'a mut Game, id: &Option<&Var>) -> gml::Result<&'a mut Buffer> {
    let id = id.map_or(Ok(-1), Var::int)?;
    usize::try_from(id)
        .ok()
        .and_then(|i| buffers(game).ok()?.get_mut(i)?.as_mut())
        .ok_or_else(|| error(format!("buffer {} doesn't exist", id)))
}

fn add(game: &mut Game, b: Buffer) -> gml::Result<Var> {
    let list = buffers(game)?;
    let id = match list.iter().position(Option::is_none) {
        Some(free) => {
            list[free] = Some(b);
            free
        },
        None => {
            list.push(Some(b));
            list.len() - 1
        },
    };
    Ok(Var::Real(id as f64))
}

fn arg(args: &[Var], i: usize) -> Option<&Var> {
    args.get(i)
}

fn usize_arg(args: &[Var], i: usize) -> gml::Result<usize> {
    Ok(args.get(i).map_or(Ok(0), Var::int)?.max(0) as usize)
}

fn buffer_create(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    // (size, type, alignment)
    let size = usize_arg(&args, 0)?;
    let kind = match args.get(1).map_or(Ok(0), Var::int)? {
        1 => Kind::Grow,
        2 => Kind::Wrap,
        3 => Kind::Fast,
        _ => Kind::Fixed,
    };
    let alignment = usize_arg(&args, 2)?;
    add(game, Buffer::new(size, kind, alignment))
}

fn buffer_delete(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = args.first().map_or(Ok(-1), Var::int)?;
    if let Some(slot) = usize::try_from(id).ok().and_then(|i| buffers(game).ok()?.get_mut(i)) {
        *slot = None;
    }
    Ok(Var::Real(0.0))
}

fn buffer_exists(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(buffer(game, &arg(&args, 0)).is_ok().into())
}

fn buffer_write(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    // (buffer, type, value): 0 if it was written, -1 if it didn't fit
    let ty = Type::from(args.get(1).unwrap_or(&Var::Real(0.0)))?;
    let bytes = encode(game, context, ty, args.get(2).unwrap_or(&Var::Real(0.0)))?;
    let b = buffer(game, &arg(&args, 0))?;
    b.align();
    Ok(Var::Real(match b.put(b.pos, &bytes) {
        Some(end) => {
            b.pos = end;
            0.0
        },
        None => -1.0,
    }))
}

fn buffer_read(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let ty = Type::from(args.get(1).unwrap_or(&Var::Real(0.0)))?;
    let b = buffer(game, &arg(&args, 0))?;
    b.align();
    Ok(match b.get(b.pos, ty) {
        Some((bytes, end)) => {
            b.pos = end;
            decode(ty, &bytes)
        },
        None => Var::Real(0.0),
    })
}

fn buffer_peek(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    // (buffer, offset, type)
    let at = usize_arg(&args, 1)?;
    let ty = Type::from(args.get(2).unwrap_or(&Var::Real(0.0)))?;
    let b = buffer(game, &arg(&args, 0))?;
    Ok(b.get(at, ty).map_or(Var::Real(0.0), |(bytes, _)| decode(ty, &bytes)))
}

fn buffer_poke(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    // (buffer, offset, type, value)
    let at = usize_arg(&args, 1)?;
    let ty = Type::from(args.get(2).unwrap_or(&Var::Real(0.0)))?;
    let bytes = encode(game, context, ty, args.get(3).unwrap_or(&Var::Real(0.0)))?;
    let b = buffer(game, &arg(&args, 0))?;
    Ok(Var::Real(if b.put(at, &bytes).is_some() { 0.0 } else { -1.0 }))
}

fn buffer_seek(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    // (buffer, base, offset): from the start, from the position, or from the end
    let base = args.get(1).map_or(Ok(0), Var::int)?;
    let offset = args.get(2).map_or(Ok(0), Var::int)?;
    let b = buffer(game, &arg(&args, 0))?;
    let len = b.data.len() as i64;
    let pos = match base {
        1 => b.pos as i64 + offset,
        2 => len + offset,
        _ => offset,
    };
    b.pos = if b.kind == Kind::Wrap && len > 0 { pos.rem_euclid(len) } else { pos.clamp(0, len) } as usize;
    Ok(Var::Real(0.0))
}

fn buffer_tell(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::Real(buffer(game, &arg(&args, 0))?.pos as f64))
}

fn buffer_get_size(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::Real(buffer(game, &arg(&args, 0))?.data.len() as f64))
}

fn buffer_resize(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let size = usize_arg(&args, 1)?;
    let b = buffer(game, &arg(&args, 0))?;
    b.data.resize(size, 0);
    b.pos = b.pos.min(size);
    Ok(Var::Real(0.0))
}

fn buffer_fill(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    // (buffer, offset, type, value, size): the value over and over
    let at = usize_arg(&args, 1)?;
    let ty = Type::from(args.get(2).unwrap_or(&Var::Real(0.0)))?;
    let bytes = encode(game, context, ty, args.get(3).unwrap_or(&Var::Real(0.0)))?;
    let size = usize_arg(&args, 4)?;
    let b = buffer(game, &arg(&args, 0))?;
    if !bytes.is_empty() {
        let mut pos = at;
        while pos + bytes.len() <= at + size {
            match b.put(pos, &bytes) {
                Some(end) if end > pos => pos = end,
                _ => break,
            }
        }
    }
    Ok(Var::Real(0.0))
}

fn buffer_sizeof(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let ty = Type::from(args.first().unwrap_or(&Var::Real(0.0)))?;
    Ok(Var::Real(ty.size().unwrap_or(0) as f64))
}

/// The bytes from `offset` for `size` (all the rest if size is negative or too big)
fn range(b: &Buffer, offset: &Option<&Var>, size: &Option<&Var>) -> gml::Result<Vec<u8>> {
    let start = (offset.map_or(Ok(0), Var::int)?.max(0) as usize).min(b.data.len());
    let size = size.map_or(Ok(-1), Var::int)?;
    let end = if size < 0 { b.data.len() } else { (start + size as usize).min(b.data.len()) };
    Ok(b.data[start..end].to_vec())
}

fn buffer_base64_encode(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    // (buffer, offset, size)
    let b = buffer(game, &arg(&args, 0))?;
    let bytes = range(b, &arg(&args, 1), &arg(&args, 2))?;
    Ok(Var::Str(gml::String::from(formats::base64_encode(&bytes))))
}

fn buffer_base64_decode(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let text = kernel::text(game, context, args.first())?;
    let data = formats::base64_decode(text.as_ref());
    let mut b = Buffer::new(0, Kind::Grow, 1);
    b.data = data;
    add(game, b)
}

fn buffer_md5(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let b = buffer(game, &arg(&args, 0))?;
    let bytes = range(b, &arg(&args, 1), &arg(&args, 2))?;
    Ok(Var::from(formats::hex(&formats::md5(&bytes)).as_str()))
}

fn buffer_copy(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    // (source, offset, size, destination, offset)
    let bytes = {
        let b = buffer(game, &arg(&args, 0))?;
        range(b, &arg(&args, 1), &arg(&args, 2))?
    };
    let at = usize_arg(&args, 4)?;
    let dest = buffer(game, &arg(&args, 3))?;
    let _ = dest.put(at, &bytes);
    Ok(Var::Real(0.0))
}

fn buffer_save(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    // (buffer, file name)
    let name = kernel::text(game, context, args.get(1))?;
    let data = buffer(game, &arg(&args, 0))?.data.clone();
    kernel::write_file(&String::from_utf8_lossy(name.as_ref()), &data);
    Ok(Var::Real(0.0))
}

fn buffer_load(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let name = kernel::text(game, context, args.first())?;
    let path = gml::file::to_path(&String::from_utf8_lossy(name.as_ref())).into_owned();
    match std::fs::read(path) {
        Ok(data) => {
            let mut b = Buffer::new(0, Kind::Grow, 1);
            b.data = data;
            add(game, b)
        },
        Err(_) => Ok(Var::Real(-1.0)),
    }
}

/// The buffer function with this name
pub fn find(name: &str) -> Option<Function> {
    Some(Function(match name {
        "buffer_create" => buffer_create,
        "buffer_delete" => buffer_delete,
        "buffer_exists" => buffer_exists,
        "buffer_write" => buffer_write,
        "buffer_read" => buffer_read,
        "buffer_peek" => buffer_peek,
        "buffer_poke" => buffer_poke,
        "buffer_seek" => buffer_seek,
        "buffer_tell" => buffer_tell,
        "buffer_get_size" => buffer_get_size,
        "buffer_resize" => buffer_resize,
        "buffer_fill" => buffer_fill,
        "buffer_sizeof" => buffer_sizeof,
        "buffer_base64_encode" => buffer_base64_encode,
        "buffer_base64_decode" => buffer_base64_decode,
        "buffer_md5" => buffer_md5,
        "buffer_copy" => buffer_copy,
        "buffer_save" => buffer_save,
        "buffer_load" => buffer_load,
        _ => return None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_floats_round_trip() {
        for (value, bits) in [(1.0f32, 0x3c00u16), (-2.0, 0xc000), (0.5, 0x3800), (65504.0, 0x7bff), (0.0, 0)] {
            assert_eq!(f16_bits(value), bits, "{}", value);
            assert_eq!(f16_value(bits), f64::from(value));
        }
        // 1 + 2^-11 is halfway between two halves: it rounds to the even one
        assert_eq!(f16_bits(1.0 + 2f32.powi(-11)), 0x3c00);
        assert_eq!(f16_bits(1.0 + 3.0 * 2f32.powi(-11)), 0x3c02);
    }

    #[test]
    fn grow_fixed_and_wrap() {
        let mut b = Buffer::new(2, Kind::Fixed, 1);
        assert_eq!(b.put(0, &[1, 2, 3]), None);
        assert_eq!(b.put(1, &[9]), Some(2));
        let mut b = Buffer::new(2, Kind::Grow, 1);
        assert_eq!(b.put(1, &[1, 2, 3]), Some(4));
        assert_eq!(b.data, vec![0, 1, 2, 3]);
        let mut b = Buffer::new(3, Kind::Wrap, 1);
        assert_eq!(b.put(2, &[1, 2]), Some(1));
        assert_eq!(b.data, vec![2, 0, 1]);
        assert_eq!(b.get(2, Type::U16).map(|(v, _)| v), Some(vec![1, 2]));
    }
}
