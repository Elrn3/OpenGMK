//! gm82buf.dll and the older gm82net.dll (GameMaker 8.2's buffer and network extensions): memory that games read and
//! write byte by byte, and checksums. Their network half is in net.rs.
//!
//! Written for IWannaOpen. How the functions behave is taken from gm8runner (github.com/cubeww/gm8runner), copyright
//! (c) 2026 gm8runner contributors, under the MIT licence; the notice is in IWannaOpen's docs/licences.md.
//!
//! Buffers have addresses, which games hand to the other DLLs. Here they aren't real ones, but numbers that these
//! stand-ins look up (`State::at`), so what's outside of a buffer can't be reached.

use super::{path, real};
use crate::{
    game::Game,
    gml::{self, Function, Value},
    gms::formats,
};
use flate2::{read::ZlibDecoder, write::ZlibEncoder, Compression};
use std::{
    collections::{BTreeMap, HashMap},
    io::{Read, Write},
    ops::Range,
};

#[derive(Default)]
pub struct Buffer {
    pub data: Vec<u8>,
    position: usize,
    /// Whether something was read that isn't there. Nothing more is read then.
    error: bool,
    /// Its address, and how long it can get before it needs another one
    address: Option<(u32, usize)>,
}

#[derive(Default)]
pub struct State {
    buffers: HashMap<u32, Buffer>,
    last_id: u32,
    /// How many of them weren't made by the game
    own: u32,
    /// Which buffer is at which address
    addresses: BTreeMap<u32, u32>,
    next_address: u32,
    pipes: u32,
    /// What md5_begin and sha1_begin and the functions after them have collected, and the last results
    collected: [Vec<u8>; 2],
    results: [String; 2],
}

/// Where addresses are. They have to stay below 2^31, as the DLLs convert them to whole numbers with a sign.
const ADDRESSES: Range<u32> = 0x1000_0000..0x7000_0000;

impl State {
    pub fn get(&self, id: f64) -> Option<&Buffer> {
        self.buffers.get(&(id as u32))
    }

    pub fn get_mut(&mut self, id: f64) -> Option<&mut Buffer> {
        self.buffers.get_mut(&(id as u32))
    }

    pub fn create(&mut self) -> u32 {
        self.last_id += 1;
        self.buffers.insert(self.last_id, Buffer::default());
        self.last_id
    }

    /// Makes a buffer for another stand-in. It doesn't use up one of the numbers that the game's buffers get.
    pub fn create_own(&mut self, data: Vec<u8>) -> u32 {
        self.own += 1;
        let id = u32::MAX - self.own;
        self.buffers.insert(id, Buffer { data, ..Default::default() });
        id
    }

    pub fn destroy(&mut self, id: f64) -> bool {
        match self.buffers.remove(&(id as u32)) {
            Some(buffer) => {
                if let Some((address, _)) = buffer.address {
                    self.addresses.remove(&address);
                }
                true
            },
            None => false,
        }
    }

    /// The address of a buffer's first byte, or 0 for an empty one. As with real ones, it can be another one after
    /// the buffer has grown.
    pub fn address(&mut self, id: f64) -> u32 {
        let id = id as u32;
        let Some(length) = self.buffers.get(&id).map(|buffer| buffer.data.len()).filter(|&length| length > 0) else {
            return 0
        };
        match self.buffers.get(&id).and_then(|buffer| buffer.address) {
            Some((address, room)) if length <= room => return address,
            Some((address, _)) => {
                self.addresses.remove(&address);
            },
            None => (),
        }
        // Rounded up to pages, with one between buffers
        let room = (length + length / 2 + 0xFFF) & !0xFFF;
        let taken = u32::try_from(room + 0x1000).unwrap_or(u32::MAX);
        let mut address = self.next_address.max(ADDRESSES.start);
        for turn in 0.. {
            // Past every buffer that's in the way
            let end = address.saturating_add(taken);
            let before = self.addresses.range(..end).next_back().filter(|(&start, id)| {
                let room = self.buffers.get(id).and_then(|buffer| buffer.address).map_or(0, |(_, room)| room);
                start as usize + room + 0x1000 > address as usize
            });
            match before {
                Some((&start, id)) => {
                    let room = self.buffers.get(id).and_then(|buffer| buffer.address).map_or(0, |(_, room)| room);
                    address = start.saturating_add(room as u32 + 0x1000);
                },
                None if end < ADDRESSES.end => break,
                None if turn > 0 && address == ADDRESSES.start => return 0,
                None => address = ADDRESSES.start,
            }
        }
        self.next_address = address + taken;
        self.addresses.insert(address, id);
        if let Some(buffer) = self.buffers.get_mut(&id) {
            buffer.address = Some((address, room));
        }
        address
    }

    /// Which buffer has the bytes at an address, and where in it they are
    fn find(&self, address: f64, length: usize) -> Option<(u32, Range<usize>)> {
        let address = super::int(address) as u32;
        let (&start, &id) = self.addresses.range(..=address).next_back()?;
        let from = (address - start) as usize;
        let to = from.checked_add(length)?;
        (to <= self.buffers.get(&id)?.data.len()).then_some((id, from..to))
    }

    /// The bytes at an address, if they're all in one buffer
    pub fn at(&self, address: f64, length: usize) -> Option<&[u8]> {
        let (id, range) = self.find(address, length)?;
        self.buffers.get(&id)?.data.get(range)
    }

    pub fn at_mut(&mut self, address: f64, length: usize) -> Option<&mut [u8]> {
        let (id, range) = self.find(address, length)?;
        self.buffers.get_mut(&id)?.data.get_mut(range)
    }

    /// The part of a buffer that a "_part" function means
    fn part(&self, id: f64, position: f64, length: f64) -> &[u8] {
        let data = self.get(id).map_or(&[][..], |buffer| &buffer.data);
        let start = (position as u32 as usize).min(data.len());
        &data[start..start + (length as u32 as usize).min(data.len() - start)]
    }
}

impl Buffer {
    /// Empties it, and gives it other data
    pub fn replace(&mut self, data: Vec<u8>) {
        self.data = data;
        self.position = 0;
        self.error = false;
    }

    fn set_position(&mut self, position: f64) {
        self.position = (position as u32 as usize).min(self.data.len());
    }

    /// The next bytes, after which reading goes on. If there aren't enough, there's nothing more to read from it.
    fn read(&mut self, length: usize) -> Option<&[u8]> {
        let end = self.position.checked_add(length).filter(|&end| !self.error && end <= self.data.len());
        match end {
            Some(end) => {
                let start = std::mem::replace(&mut self.position, end);
                Some(&self.data[start..end])
            },
            None => {
                self.error = true;
                None
            },
        }
    }

    fn read_array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.read(N).and_then(|bytes| bytes.try_into().ok())
    }

    /// Writes over what's at the position, and makes the buffer longer if that isn't enough
    pub fn write(&mut self, bytes: &[u8]) {
        let end = self.position + bytes.len();
        if end > self.data.len() {
            self.data.resize(end, 0);
        }
        self.data[self.position..end].copy_from_slice(bytes);
        self.position = end;
    }

    /// Http Dll 2's whole numbers of 1 to 4 bytes, which messages between sockets start with
    fn read_variable(&mut self) -> Option<u32> {
        let first = *self.data.get(self.position)?;
        let length = if first & 1 != 0 {
            1
        } else if first & 2 != 0 {
            2
        } else if first & 4 != 0 {
            3
        } else {
            4
        };
        let mut bytes = [0; 4];
        bytes[..length].copy_from_slice(self.read(length)?);
        let encoded = u32::from_le_bytes(bytes);
        Some(match length {
            1 => encoded >> 1,
            2 => (encoded >> 2) + 0x80,
            3 => (encoded >> 3) + 0x4080,
            _ => (encoded >> 3) + 0x204080,
        })
    }

    fn write_variable(&mut self, x: u32) {
        match x {
            0..=0x7F => self.write(&[(x << 1 | 1) as u8]),
            0x80..=0x407F => self.write(&((x - 0x80) << 2 | 2).to_le_bytes()[..2]),
            0x4080..=0x20407F => self.write(&((x - 0x4080) << 3 | 4).to_le_bytes()[..3]),
            _ => self.write(&((x - 0x204080) << 3).to_le_bytes()),
        }
    }
}

/// `(float)x`, but with the biggest float for what's bigger, and 0 for what isn't a number
fn float32(x: f64) -> f32 {
    if x.is_nan() { 0.0 } else { x.clamp(f32::MIN.into(), f32::MAX.into()) as f32 }
}

fn bytes(args: &[Value], i: usize) -> &[u8] {
    match args.get(i) {
        Some(Value::Str(s)) => s.as_ref(),
        _ => &[],
    }
}

fn rc4(data: &mut [u8], key: &[u8]) {
    if key.is_empty() {
        return
    }
    let mut state: [u8; 256] = std::array::from_fn(|i| i as u8);
    let mut j = 0u8;
    for i in 0..256 {
        j = j.wrapping_add(state[i]).wrapping_add(key[i % key.len()]);
        state.swap(i, j.into());
    }
    let (mut i, mut j) = (0u8, 0u8);
    for byte in data {
        i = i.wrapping_add(1);
        j = j.wrapping_add(state[usize::from(i)]);
        state.swap(i.into(), j.into());
        *byte ^= state[usize::from(state[usize::from(i)].wrapping_add(state[usize::from(j)]))];
    }
}

fn md5(data: &[u8]) -> String {
    formats::hex(&formats::md5(data))
}

fn sha1(data: &[u8]) -> String {
    formats::hex(&formats::sha1(data))
}

fn crc32(data: &[u8]) -> String {
    format!("{:08x}", formats::crc32(data))
}

/// Base64 in lines of 64 letters
fn base64(data: &[u8]) -> Vec<u8> {
    data.chunks(48).map(formats::base64_encode).collect::<Vec<_>>().join(&b"\r\n"[..])
}

fn read_file(game: &Game, args: &[Value], i: usize) -> Option<Vec<u8>> {
    std::fs::read(path(game, args, i)).ok()
}

pub fn lookup(sym: &str) -> Option<Function> {
    /// A function of the buffer in the first argument, and what it gives if there's no such buffer
    macro_rules! buffer {
        ($none:expr, |$buffer:ident, $args:ident| $body:expr) => {
            |game, $args| {
                Ok(match game.gm82.buffers.get_mut(real($args, 0)) {
                    Some($buffer) => Value::from($body),
                    None => Value::from($none),
                })
            }
        };
    }
    /// One that always gives 1
    macro_rules! change {
        (|$buffer:ident, $args:ident| $body:expr) => {
            buffer!(0.0, |$buffer, $args| {
                $body;
                1.0
            })
        };
    }
    macro_rules! read {
        ($type:ty) => {
            buffer!(0.0, |buffer, _args| {
                let x = buffer.read_array().map_or(0.0, |bytes| <$type>::from_le_bytes(bytes) as f64);
                if x.is_finite() { x } else { 0.0 }
            })
        };
    }
    macro_rules! write {
        ($type:ty) => {
            change!(|buffer, args| buffer.write(&(real(args, 1) as $type).to_le_bytes()))
        };
    }
    /// A checksum of the data that the arguments mean
    macro_rules! checksum {
        ($sum:path, string) => {
            |_, args| Ok($sum(super::text(args, 0)).into())
        };
        ($sum:path, file) => {
            |game, args| Ok($sum(&read_file(game, args, 0).unwrap_or_default()).into())
        };
        ($sum:path, buffer) => {
            buffer!("", |buffer, _args| $sum(&buffer.data))
        };
        ($sum:path, part) => {
            |game, args| {
                let buffers = &game.gm82.buffers;
                Ok(match buffers.get(real(args, 0)) {
                    Some(_) => $sum(buffers.part(real(args, 0), real(args, 1), real(args, 2))).into(),
                    None => "".into(),
                })
            }
        };
    }
    /// gm82net's way: data is added piece by piece first
    macro_rules! collect {
        ($which:literal, |$game:ident, $args:ident| $data:expr) => {
            |$game, $args| {
                let data: Option<Vec<u8>> = $data;
                Ok(match data {
                    Some(data) => {
                        $game.gm82.buffers.collected[$which].extend(data);
                        1.0
                    },
                    None => 0.0,
                }
                .into())
            }
        };
    }

    let function: fn(&mut Game, &[Value]) -> gml::Result<Value> = match sym {
        "buffer_create" | "__gm82buf_buffer_create" => |game, _| Ok(game.gm82.buffers.create().into()),
        "buffer_destroy" => |game, args| Ok(game.gm82.buffers.destroy(real(args, 0)).into()),
        "buffer_exists" => |game, args| Ok(game.gm82.buffers.get(real(args, 0)).is_some().into()),
        "buffer_get_pos" => buffer!(0.0, |buffer, _args| buffer.position),
        "buffer_get_length" => buffer!(0.0, |buffer, _args| buffer.data.len()),
        "buffer_at_end" => buffer!(0.0, |buffer, _args| buffer.position >= buffer.data.len()),
        "buffer_get_error" => buffer!(0.0, |buffer, _args| buffer.error),
        "buffer_clear_error" => change!(|buffer, _args| buffer.error = false),
        "buffer_clear" => change!(|buffer, _args| buffer.replace(Vec::new())),
        "buffer_set_pos" => change!(|buffer, args| buffer.set_position(real(args, 1))),
        "buffer_set_size" => change!(|buffer, args| {
            buffer.data.resize(real(args, 1) as u32 as usize, 0);
            buffer.position = buffer.position.min(buffer.data.len());
        }),
        // gm82net's version gives the address of a position in it
        "buffer_get_address" => |game, args| Ok(address(game, args).into()),
        "buffer_get_address_string" => |game, args| {
            let address = game.gm82.buffers.address(real(args, 0));
            Ok(if real(args, 1) >= 0.5 { format!("{:x}", address) } else { address.to_string() }.into())
        },
        "buffer_peek" => buffer!(0.0, |buffer, args| {
            let position = buffer.position;
            buffer.set_position(real(args, 1));
            let byte = buffer.read_array::<1>().map_or(0, |bytes| bytes[0]);
            buffer.position = position;
            byte
        }),
        "buffer_poke" => change!(|buffer, args| {
            let position = buffer.position;
            buffer.set_position(real(args, 1));
            buffer.write(&[real(args, 2) as u8]);
            buffer.position = position;
        }),

        "buffer_read_int8" => read!(i8),
        "buffer_read_uint8" => read!(u8),
        "buffer_read_int16" => read!(i16),
        "buffer_read_uint16" => read!(u16),
        "buffer_read_int32" => read!(i32),
        "buffer_read_uint32" => read!(u32),
        "buffer_read_int64" => read!(i64),
        "buffer_read_uint64" => read!(u64),
        "buffer_read_float32" => read!(f32),
        "buffer_read_float64" => read!(f64),
        "buffer_write_int8" => write!(i8),
        "buffer_write_uint8" => write!(u8),
        "buffer_write_int16" => write!(i16),
        "buffer_write_uint16" => write!(u16),
        "buffer_write_int32" => write!(i32),
        "buffer_write_uint32" => write!(u32),
        "buffer_write_int64" => write!(i64),
        "buffer_write_uint64" => write!(u64),
        "buffer_write_float64" => write!(f64),
        "buffer_write_float32" | "buffer_write_float32x2" | "buffer_write_float32x3" | "buffer_write_float32x4"
        | "buffer_write_float32x12" => change!(|buffer, args| {
            for i in 1..args.len() {
                buffer.write(&float32(real(args, i)).to_le_bytes());
            }
        }),
        "buffer_read_uintv" => buffer!(0.0, |buffer, _args| buffer.read_variable().unwrap_or(0)),
        "buffer_write_uintv" => change!(|buffer, args| buffer.write_variable(real(args, 1) as u32)),
        // How the ones with a sign look isn't known. They can be read back, which is all that's needed.
        "buffer_read_intv" => buffer!(0.0, |buffer, _args| {
            let x = buffer.read_variable().unwrap_or(0);
            (x >> 1) as i32 ^ -((x & 1) as i32)
        }),
        "buffer_write_intv" => change!(|buffer, args| {
            let x = real(args, 1) as i32;
            buffer.write_variable((x << 1 ^ x >> 31) as u32);
        }),

        "buffer_read_string" => buffer!("", |buffer, _args| {
            let rest = &buffer.data[buffer.position..];
            match rest.iter().position(|&b| b == 0).filter(|_| !buffer.error) {
                Some(length) => {
                    let text = rest[..length].to_vec();
                    buffer.position += length + 1;
                    text
                },
                None => {
                    buffer.error = true;
                    Vec::new()
                },
            }
        }),
        "buffer_write_string" => change!(|buffer, args| {
            buffer.write(super::text(args, 1));
            buffer.write(&[0]);
        }),
        "buffer_read_data" => buffer!("", |buffer, args| {
            buffer.read(real(args, 1) as u32 as usize).unwrap_or_default().to_vec()
        }),
        "buffer_write_data" => change!(|buffer, args| buffer.write(bytes(args, 1))),
        "buffer_to_string" => buffer!("", |buffer, _args| {
            buffer.data.split(|&b| b == 0).next().unwrap_or_default().to_vec()
        }),
        "buffer_read_hex" => buffer!("", |buffer, args| {
            formats::hex(buffer.read(real(args, 1) as u32 as usize).unwrap_or_default())
        }),
        // These two add to the end, wherever the position is
        "buffer_write_hex" => change!(|buffer, args| {
            let digit = |c: u8| (c as char).to_digit(16).unwrap_or(0) as u8;
            buffer.data.extend(super::text(args, 1).chunks_exact(2).map(|pair| digit(pair[0]) << 4 | digit(pair[1])));
        }),
        "buffer_decode_base64" | "buffer_write_base64" => {
            change!(|buffer, args| buffer.data.extend(formats::base64_decode(super::text(args, 1))))
        },
        "buffer_encode_base64" | "buffer_read_base64" => buffer!("", |buffer, args| {
            base64(buffer.read(real(args, 1) as u32 as usize).unwrap_or_default())
        }),
        "buffer_write_buffer" => |game, args| {
            let data = game.gm82.buffers.get(real(args, 1)).map(|from| from.data.clone());
            Ok(append(game, args, data).into())
        },
        "buffer_write_buffer_part" => |game, args| {
            let buffers = &game.gm82.buffers;
            let from = real(args, 1);
            let data = buffers.get(from).map(|_| buffers.part(from, real(args, 2), real(args, 3)).to_vec());
            Ok(append(game, args, data).into())
        },

        "buffer_read_from_file" => |game, args| {
            let data = read_file(game, args, 1);
            Ok(load(game, args, data).into())
        },
        "buffer_read_from_file_part" => |game, args| {
            let start = real(args, 2) as u32 as usize;
            let end = start + real(args, 3) as u32 as usize;
            let data = read_file(game, args, 1).and_then(|data| data.get(start..end).map(<[u8]>::to_vec));
            Ok(load(game, args, data).into())
        },
        "buffer_write_to_file" | "buffer_write_to_temp_file" => |game, args| {
            let path = path(game, args, 1);
            let buffer = game.gm82.buffers.get(real(args, 0));
            Ok(buffer.map_or(false, |buffer| std::fs::write(path, &buffer.data).is_ok()).into())
        },
        "buffer_append_to_file" => |game, args| {
            let path = path(game, args, 1);
            let buffer = game.gm82.buffers.get(real(args, 0));
            let file = || std::fs::OpenOptions::new().append(true).create(true).open(path);
            Ok(buffer.map_or(false, |buffer| file().and_then(|mut f| f.write_all(&buffer.data)).is_ok()).into())
        },
        // A pipe that the file functions can read the data from once. A file does the same.
        "buffer_make_pipe" => |game, args| {
            let state = &mut game.gm82.buffers;
            let Some(buffer) = state.buffers.get(&(real(args, 0) as u32)) else { return Ok("".into()) };
            let folder = String::from_utf8_lossy(game.temp_directory.as_ref()).into_owned();
            let name = |number: u32| format!("{}\\gm82netpipe.{}", folder, number);
            let file = name(state.pipes);
            if let Err(e) = std::fs::write(&*gml::file::to_path(&file), &buffer.data) {
                eprintln!("buffer_make_pipe: {}", e);
            }
            // One that wasn't read by now won't be
            if let Some(old) = state.pipes.checked_sub(64) {
                let _ = std::fs::remove_file(&*gml::file::to_path(&name(old)));
            }
            state.pipes += 1;
            Ok(file.into())
        },

        "buffer_rc4_crypt" => change!(|buffer, args| rc4(&mut buffer.data, bytes(args, 1))),
        "buffer_rc4_crypt_buffer" => |game, args| {
            let buffers = &mut game.gm82.buffers;
            let key = buffers.get(real(args, 1)).map(|key| key.data.clone());
            Ok(match (buffers.get_mut(real(args, 0)), key) {
                (Some(buffer), Some(key)) => {
                    rc4(&mut buffer.data, &key);
                    1.0
                },
                _ => 0.0,
            }
            .into())
        },
        "buffer_zlib_compress" => buffer!(0.0, |buffer, _args| {
            let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
            match encoder.write_all(&buffer.data).and_then(|_| encoder.finish()) {
                Ok(data) => {
                    buffer.replace(data);
                    true
                },
                Err(_) => false,
            }
        }),
        "buffer_zlib_uncompress" => buffer!(0.0, |buffer, _args| {
            let mut data = Vec::new();
            let good = ZlibDecoder::new(&buffer.data[..]).read_to_end(&mut data).is_ok();
            if good {
                buffer.replace(data);
            }
            good
        }),

        "md5_string" => checksum!(md5, string),
        "md5_file" => checksum!(md5, file),
        "md5_buffer" => checksum!(md5, buffer),
        "md5_buffer_part" => checksum!(md5, part),
        "sha1_string" => checksum!(sha1, string),
        "sha1_file" => checksum!(sha1, file),
        "sha1_buffer" => checksum!(sha1, buffer),
        "sha1_buffer_part" => checksum!(sha1, part),
        "crc32_string" => checksum!(crc32, string),
        "crc32_file" => checksum!(crc32, file),
        "crc32_buffer" => checksum!(crc32, buffer),
        "crc32_buffer_part" => checksum!(crc32, part),
        "md5_begin" => |game, _| {
            game.gm82.buffers.collected[0].clear();
            Ok(1.0.into())
        },
        "sha1_begin" => |game, _| {
            game.gm82.buffers.collected[1].clear();
            Ok(1.0.into())
        },
        "md5_read_string" => collect!(0, |game, args| Some(super::text(args, 0).to_vec())),
        "sha1_read_string" => collect!(1, |game, args| Some(super::text(args, 0).to_vec())),
        "md5_read_file" => collect!(0, |game, args| read_file(game, args, 0)),
        "sha1_read_file" => collect!(1, |game, args| read_file(game, args, 0)),
        "md5_read_buffer" => collect!(0, |game, args| whole(game, args)),
        "sha1_read_buffer" => collect!(1, |game, args| whole(game, args)),
        "md5_read_buffer_part" => collect!(0, |game, args| part(game, args)),
        "sha1_read_buffer_part" => collect!(1, |game, args| part(game, args)),
        "md5_end" => |game, _| {
            let state = &mut game.gm82.buffers;
            state.results[0] = md5(&state.collected[0]);
            Ok(1.0.into())
        },
        "sha1_end" => |game, _| {
            let state = &mut game.gm82.buffers;
            state.results[1] = sha1(&state.collected[1]);
            Ok(1.0.into())
        },
        "md5_result" => |game, _| Ok(game.gm82.buffers.results[0].clone().into()),
        "sha1_result" => |game, _| Ok(game.gm82.buffers.results[1].clone().into()),
        _ => return None,
    };
    Some(Function::Engine(function))
}

fn address(game: &mut Game, args: &[Value]) -> u32 {
    match game.gm82.buffers.address(real(args, 0)) {
        0 => 0,
        address => address.wrapping_add(real(args, 1) as u32),
    }
}

fn whole(game: &Game, args: &[Value]) -> Option<Vec<u8>> {
    game.gm82.buffers.get(real(args, 0)).map(|buffer| buffer.data.clone())
}

fn part(game: &Game, args: &[Value]) -> Option<Vec<u8>> {
    let buffers = &game.gm82.buffers;
    let id = real(args, 0);
    buffers.get(id).map(|_| buffers.part(id, real(args, 1), real(args, 2)).to_vec())
}

/// Adds data to the end of the first argument's buffer
fn append(game: &mut Game, args: &[Value], data: Option<Vec<u8>>) -> bool {
    match (game.gm82.buffers.get_mut(real(args, 0)), data) {
        (Some(buffer), Some(data)) => {
            buffer.data.extend(data);
            buffer.position = buffer.data.len();
            true
        },
        _ => false,
    }
}

/// Puts a file's data in the first argument's buffer, which is empty after a failure
fn load(game: &mut Game, args: &[Value], data: Option<Vec<u8>>) -> bool {
    match game.gm82.buffers.get_mut(real(args, 0)) {
        Some(buffer) => {
            let good = data.is_some();
            buffer.replace(data.unwrap_or_default());
            good
        },
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rc4_known_values() {
        let mut data = b"Plaintext".to_vec();
        rc4(&mut data, b"Key");
        assert_eq!(formats::hex(&data), "bbf316e8d940af0ad3");
        rc4(&mut data, b"Key");
        assert_eq!(data, b"Plaintext");
    }

    #[test]
    fn variable_numbers() {
        for x in [0, 1, 0x7F, 0x80, 0x407F, 0x4080, 0x20407F, 0x204080, 0x1FFFFFFF] {
            let mut buffer = Buffer::default();
            buffer.write_variable(x);
            buffer.position = 0;
            assert_eq!(buffer.read_variable(), Some(x));
            assert_eq!(buffer.position, buffer.data.len());
        }
    }

    #[test]
    fn reading_stops_at_the_end() {
        let mut buffer = Buffer { data: vec![1, 2, 3], ..Default::default() };
        assert_eq!(buffer.read_array::<2>(), Some([1, 2]));
        assert_eq!(buffer.read_array::<2>(), None);
        assert!(buffer.error);
        assert_eq!(buffer.read_array::<1>(), None);
        assert_eq!(buffer.position, 2);
    }

    #[test]
    fn addresses_dont_overlap() {
        let mut state = State::default();
        let ids: Vec<f64> = (0..50).map(|_| state.create().into()).collect();
        assert_eq!(state.address(ids[0]), 0);
        for turn in 0..4000 {
            // Buffers of many sizes come and go, and grow
            let id = ids[turn * 7 % 50];
            let Some(buffer) = state.get_mut(id) else { continue };
            let size = turn * 131 % 700_000 + 1;
            buffer.data = vec![(turn % 251) as u8; size];
            let start = state.address(id);
            assert!(ADDRESSES.contains(&start), "{:x}", start);
            assert_eq!(state.at(start.into(), size).map(|data| data[size - 1]), Some((turn % 251) as u8));
            assert!(state.at(f64::from(start) + 1.0, size).is_none());
        }
        let mut places: Vec<(u32, usize)> = state.buffers.values().filter_map(|buffer| buffer.address).collect();
        places.sort();
        assert!(places.windows(2).all(|pair| pair[0].0 as usize + pair[0].1 < pair[1].0 as usize));
        assert_eq!(places.len(), state.addresses.len());
        assert!(state.at(16.0, 1).is_none());
    }
}
