//! Bounds-checked little-endian reading of the data file.

use crate::{Error, Result};

/// Reads values one after another from a position in the data file. Every read is bounds-checked, so a broken file
/// gives an error instead of a panic.
#[derive(Clone)]
pub(crate) struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn at(data: &'a [u8], pos: usize) -> Self {
        Self { data, pos }
    }

    pub fn pos(&self) -> usize {
        self.pos
    }

    pub fn bytes(&mut self, len: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(len).filter(|&end| end <= self.data.len());
        match end {
            Some(end) => {
                let bytes = &self.data[self.pos..end];
                self.pos = end;
                Ok(bytes)
            },
            None => Err(Error(format!("read of {} bytes at {:#x} goes past the end of the file", len, self.pos))),
        }
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut array = [0; N];
        array.copy_from_slice(self.bytes(N)?);
        Ok(array)
    }

    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }

    pub fn u16(&mut self) -> Result<u16> {
        self.array().map(u16::from_le_bytes)
    }

    pub fn i16(&mut self) -> Result<i16> {
        self.array().map(i16::from_le_bytes)
    }

    pub fn u32(&mut self) -> Result<u32> {
        self.array().map(u32::from_le_bytes)
    }

    pub fn i32(&mut self) -> Result<i32> {
        self.array().map(i32::from_le_bytes)
    }

    pub fn u64(&mut self) -> Result<u64> {
        self.array().map(u64::from_le_bytes)
    }

    pub fn f32(&mut self) -> Result<f32> {
        self.array().map(f32::from_le_bytes)
    }

    /// A boolean stored in 32 bits
    pub fn bool(&mut self) -> Result<bool> {
        Ok(self.u32()? != 0)
    }

    /// A pointer (an absolute offset into the file)
    pub fn ptr(&mut self) -> Result<usize> {
        Ok(self.u32()? as usize)
    }

    /// A string, stored as a pointer to its characters
    pub fn string(&mut self) -> Result<String> {
        let ptr = self.ptr()?;
        Ok(String::from_utf8_lossy(string_at(self.data, ptr)?).into_owned())
    }

    /// A count, then that many pointers
    pub fn pointer_list(&mut self) -> Result<Vec<usize>> {
        let count = self.u32()? as usize;
        if count > self.data.len() / 4 {
            return Err(Error(format!("list at {:#x} claims {} entries", self.pos - 4, count)))
        }
        (0..count).map(|_| self.ptr()).collect()
    }
}

/// The characters of the string at `ptr`, which are preceded by their length. A null pointer is an empty string.
pub(crate) fn string_at(data: &[u8], ptr: usize) -> Result<&[u8]> {
    if ptr == 0 {
        return Ok(&[])
    }
    let len = ptr
        .checked_sub(4)
        .and_then(|at| data.get(at..ptr))
        .map(|len| u32::from_le_bytes([len[0], len[1], len[2], len[3]]) as usize)
        .ok_or_else(|| Error(format!("string pointer {:#x} is outside the file", ptr)))?;
    data.get(ptr..ptr.saturating_add(len))
        .ok_or_else(|| Error(format!("string at {:#x} ({} bytes) goes past the end of the file", ptr, len)))
}

pub(crate) fn u32_at(data: &[u8], at: usize) -> Result<u32> {
    Reader::at(data, at).u32()
}

pub(crate) fn put_u32(data: &mut [u8], at: usize, value: u32) -> Result<()> {
    match data.get_mut(at..at.saturating_add(4)) {
        Some(bytes) if bytes.len() == 4 => {
            bytes.copy_from_slice(&value.to_le_bytes());
            Ok(())
        },
        _ => Err(Error(format!("write at {:#x} goes past the end of the file", at))),
    }
}
