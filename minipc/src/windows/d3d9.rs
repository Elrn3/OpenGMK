//! Direct3D 9: what the program has made and set. The drawing itself is up to the front end (see graphics.rs).
//!
//! Pictures, which are textures and what can be drawn on, belong to the front end. They only are in the PC's memory
//! while the program has them locked. The ones that are only for the program (system memory) always are there. Vertices
//! are in the PC's memory as well, and go to the front end each time something is drawn.

use super::{
    com::{Kind, NO_INTERFACE},
    functions, Event, Pc, Reply,
};
use crate::{
    graphics::{
        element, render, usage, Clear, Code, Draw, Element, Format, Indices, Light, Material, Matrix, Primitive,
        Rectangle, State, Stream, Viewport, IDENTITY, STAGES, TEXTURES,
    },
    memory::Memory,
};
use std::collections::HashMap;

const OK: u32 = 0;
const NOT_FOUND: u32 = 0x8876_0866;
const NOT_AVAILABLE: u32 = 0x8876_086a;
const INVALID_CALL: u32 = 0x8876_086c;

/// Formats of pictures
pub(super) const A8R8G8B8: u32 = 21;
const X8R8G8B8: u32 = 22;
const D24S8: u32 = 75;
const DEPTH_FORMATS: [u32; 5] = [80, 75, 77, 71, 83];

/// Where something is kept: the system memory ones are only there for the program itself
const SYSTEM_MEMORY: u32 = 2;
const SCRATCH: u32 = 3;

/// Flags for locking something
const READ_ONLY: u32 = 0x10;
const DISCARD: u32 = 0x2000;

const TARGET_USAGE: u32 = 1;

/// The largest texture. It's the same everywhere, so that programs do the same everywhere.
pub(super) const LARGEST: u32 = 8192;
/// How the screen is set
const SCREEN: (u32, u32, u32) = (1920, 1080, 60);

/// How many streams of vertices there can be
const STREAMS: usize = 16;

/// A picture, or one level of a texture
struct Image {
    width: u32,
    height: u32,
    format: u32,
    pool: u32,
    /// The front end's number for it, and the level, unless it's only in memory
    picture: Option<(u32, u32)>,
    /// Where it is in the PC's memory, if it's there now
    memory: u32,
    /// What's locked, and whether the program may have changed it
    locked: Option<(Rectangle, bool)>,
    /// Nothing was ever put in it
    empty: bool,
}

/// How to find one
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    Surface(u32),
    Level(u32, u32),
}

struct Texture {
    levels: Vec<Image>,
    /// The levels as objects, for those that the program asked for
    surfaces: Vec<u32>,
    usage: u32,
}

/// Vertices, or numbers of vertices
struct Buffer {
    memory: u32,
    size: u32,
    format: u32,
    usage: u32,
    pool: u32,
}

/// Which object some of the settings came from
#[derive(Default)]
struct Bound {
    textures: [u32; TEXTURES],
    /// Buffers, where in there the first vertex is, and how many bytes each one takes
    streams: [(u32, u32, u32); STREAMS],
    indices: u32,
    declaration: u32,
    vertex_format: u32,
    vertex_shader: u32,
    pixel_shader: u32,
    targets: [u32; 4],
    depth: u32,
}

#[derive(Default)]
pub(super) struct Video {
    state: State,
    bound: Bound,
    direct3d: u32,
    device: u32,
    /// The picture that Present shows, and the depth that belongs to it
    back: u32,
    back_depth: u32,
    /// How the device was made: the window, the flags, and the 14 presentation parameters
    window: u32,
    flags: u32,
    parameters: [u32; 14],
    textures: HashMap<u32, Texture>,
    /// Surfaces that aren't part of a texture, and which level of which texture the others are
    surfaces: HashMap<u32, Image>,
    levels: HashMap<u32, (u32, u32)>,
    buffers: HashMap<u32, Buffer>,
    declarations: HashMap<u32, Vec<Element>>,
    shaders: HashMap<u32, Vec<u32>>,
    blocks: HashMap<u32, Box<State>>,
    queries: HashMap<u32, u32>,
}

impl Video {
    fn image(&mut self, place: Place) -> Option<&mut Image> {
        let (texture, level) = match place {
            Place::Surface(surface) => match self.levels.get(&surface) {
                Some(&level) => level,
                None => return self.surfaces.get_mut(&surface),
            },
            Place::Level(texture, level) => (texture, level),
        };
        self.textures.get_mut(&texture)?.levels.get_mut(level as usize)
    }

    fn size(&mut self, surface: u32) -> (u32, u32) {
        self.image(Place::Surface(surface)).map_or((0, 0), |image| (image.width, image.height))
    }
}

/// How many bytes a pixel takes, for formats that can be locked
fn pixel_size(format: u32) -> Option<u32> {
    Some(match format {
        A8R8G8B8 | X8R8G8B8 | 32 | 33 => 4,
        20 => 3,
        23..=26 | 30 | 51 => 2,
        28 | 50 => 1,
        _ => return None,
    })
}

/// Turns pixels of any of those formats into blue, green, red and alpha
fn to_color(format: u32, data: &[u8], out: &mut Vec<u8>) {
    let size = pixel_size(format).unwrap_or(4) as usize;
    if format == A8R8G8B8 {
        return out.extend_from_slice(data)
    }
    for pixel in data.chunks_exact(size) {
        let value = pixel.iter().rev().fold(0, |value, &byte| value << 8 | u32::from(byte));
        let part = |shift: u32, bits: u32| {
            let most = (1 << bits) - 1;
            (((value >> shift & most) * 255 + most / 2) / most) as u8
        };
        out.extend_from_slice(&match format {
            20 | X8R8G8B8 => [part(0, 8), part(8, 8), part(16, 8), 255],
            32 => [part(16, 8), part(8, 8), part(0, 8), part(24, 8)],
            33 => [part(16, 8), part(8, 8), part(0, 8), 255],
            23 => [part(0, 5), part(5, 6), part(11, 5), 255],
            24 => [part(0, 5), part(5, 5), part(10, 5), 255],
            25 => [part(0, 5), part(5, 5), part(10, 5), part(15, 1)],
            26 => [part(0, 4), part(4, 4), part(8, 4), part(12, 4)],
            30 => [part(0, 4), part(4, 4), part(8, 4), 255],
            28 => [0, 0, 0, part(0, 8)],
            50 => [part(0, 8), part(0, 8), part(0, 8), 255],
            51 => [part(0, 8), part(0, 8), part(0, 8), part(8, 8)],
            _ => [0; 4],
        });
    }
}

/// The other way round
fn from_color(format: u32, pixels: &[u8]) -> Vec<u8> {
    let size = pixel_size(format).unwrap_or(4) as usize;
    let mut out = Vec::with_capacity(pixels.len() / 4 * size);
    for pixel in pixels.chunks_exact(4) {
        let [blue, green, red, alpha] = [0, 1, 2, 3].map(|n| u32::from(pixel[n]));
        let part = |value: u32, bits: u32| (value * ((1 << bits) - 1) + 127) / 255;
        let value = match format {
            20 => red << 16 | green << 8 | blue,
            X8R8G8B8 => 0xff << 24 | red << 16 | green << 8 | blue,
            32 => alpha << 24 | blue << 16 | green << 8 | red,
            33 => 0xff << 24 | blue << 16 | green << 8 | red,
            23 => part(red, 5) << 11 | part(green, 6) << 5 | part(blue, 5),
            24 => 1 << 15 | part(red, 5) << 10 | part(green, 5) << 5 | part(blue, 5),
            25 => part(alpha, 1) << 15 | part(red, 5) << 10 | part(green, 5) << 5 | part(blue, 5),
            26 | 30 => part(alpha, 4) << 12 | part(red, 4) << 8 | part(green, 4) << 4 | part(blue, 4),
            28 => alpha,
            50 => red,
            51 => alpha << 8 | red,
            _ => alpha << 24 | red << 16 | green << 8 | blue,
        };
        out.extend_from_slice(&value.to_le_bytes()[..size]);
    }
    out
}

/// The elements of a vertex by the short way to describe it
fn elements_of(format: u32) -> Vec<Element> {
    let mut elements = Vec::new();
    let mut offset = 0;
    let mut add = |kind: u8, its_usage: u8, index: u8| {
        elements.push(Element { stream: 0, offset, kind, usage: its_usage, index });
        offset += element_size(kind);
    };
    const FLOATS: [u8; 4] = [element::FLOAT1, element::FLOAT2, element::FLOAT3, element::FLOAT4];
    match format & 0x400e {
        0x2 => add(element::FLOAT3, usage::POSITION, 0),
        0x4 => add(element::FLOAT4, usage::PLACE, 0),
        0x4002 => add(element::FLOAT4, usage::POSITION, 0),
        weights @ 0x6..=0xe => {
            add(element::FLOAT3, usage::POSITION, 0);
            add(FLOATS[(((weights - 6) / 2) as usize).min(3)], usage::BLEND_WEIGHT, 0);
            if weights == 0xe {
                add(element::UBYTE4, usage::BLEND_INDICES, 0);
            }
        },
        _ => (),
    }
    if format & 0x10 != 0 {
        add(element::FLOAT3, usage::NORMAL, 0);
    }
    if format & 0x20 != 0 {
        add(element::FLOAT1, usage::POINT_SIZE, 0);
    }
    for (flag, index) in [(0x40, 0), (0x80, 1)] {
        if format & flag != 0 {
            add(element::COLOR, usage::COLOR, index);
        }
    }
    for n in 0..(format >> 8 & 15).min(8) {
        // How many numbers there are is written a bit oddly
        let kind = [element::FLOAT2, element::FLOAT3, element::FLOAT4, element::FLOAT1];
        add(kind[(format >> (16 + 2 * n) & 3) as usize], usage::TEXTURE_COORDINATES, n as u8);
    }
    elements
}

fn element_size(kind: u8) -> u16 {
    match kind {
        element::FLOAT2 | element::SHORT4 | element::SHORT4N | element::USHORT4N | element::HALF4 => 8,
        element::FLOAT3 => 12,
        element::FLOAT4 => 16,
        _ => 4,
    }
}

/// How long the code of a shader is, in values of 32 bits
fn shader_length(memory: &Memory, at: u32) -> u32 {
    const END: u32 = 0xffff;
    const COMMENT: u32 = 0xfffe;
    let version = memory.u32(at) & 0xffff;
    let mut n = 1;
    while !memory.has_fault() {
        let token = memory.u32(at + 4 * n);
        n += 1;
        match token & 0xffff {
            _ if token == END => break,
            COMMENT => n += token >> 16 & 0x7fff,
            // Constants are written out in it, which could be anything
            0x51 | 0x30 if version < 0x200 => n += 5,
            _ if version < 0x200 => (),
            _ => n += token >> 24 & 15,
        }
    }
    n
}

fn read_rectangle(memory: &Memory, at: u32, width: u32, height: u32) -> Rectangle {
    if at == 0 {
        return [0, 0, width as i32, height as i32]
    }
    let [left, top, right, bottom] = [0, 4, 8, 12].map(|n| memory.get::<i32>(at + n));
    [
        left.clamp(0, width as i32),
        top.clamp(0, height as i32),
        right.clamp(0, width as i32),
        bottom.clamp(0, height as i32),
    ]
}

fn read_floats<const N: usize>(memory: &Memory, at: u32) -> [f32; N] {
    std::array::from_fn(|n| memory.f32(at + 4 * n as u32))
}

fn write_floats(memory: &mut Memory, at: u32, values: &[f32]) {
    for (n, value) in (0..).zip(values) {
        memory.set(at + 4 * n, value.to_bits());
    }
}

/// a, then b
fn multiply(a: &Matrix, b: &Matrix) -> Matrix {
    std::array::from_fn(|n| (0..4).map(|k| a[n / 4 * 4 + k] * b[4 * k + n % 4]).sum())
}

/// Which of the 20 textures a program means
fn texture_place(n: u32) -> Option<usize> {
    const FIRST_FOR_VERTICES: u32 = 257;
    match n {
        0..=15 => Some(n as usize),
        FIRST_FOR_VERTICES..=260 => Some((n - FIRST_FOR_VERTICES) as usize + 16),
        _ => None,
    }
}

impl Pc {
    /// Writes what the program's graphics card can do
    fn write_caps(&mut self, out: u32) {
        let memory = &mut self.cpu.memory;
        memory.fill(out, 304, 0);
        const LARGE: u32 = 0x5015_02f9; // 1e10
        for (offset, value) in [
            (0, 1),
            (8, 0x2_0000),
            (12, 0xe000_0000 | 0x2_0000),
            (16, 0x320),
            (20, 0x8000_000f),
            (24, 1),
            (28, 0x001b_be50),
            (32, 0x002f_cef2),
            (36, 0x0773_2191),
            (40, 0xff),
            (44, 0x3fff),
            (48, 0x3fff),
            (52, 0xff),
            (56, 0x0008_4208),
            // Textures of any size
            (60, 0x0001_ec45),
            (64, 0x0703_0700),
            (68, 0x0303_0300),
            (72, 0x0303_0300),
            (76, 0x3f),
            (80, 0x3f),
            (84, 0x1f),
            (88, LARGEST),
            (92, LARGEST),
            (96, 2048),
            (100, LARGEST),
            (104, LARGEST),
            (108, 16),
            (112, LARGE),
            (116, LARGE | 1 << 31),
            (120, LARGE | 1 << 31),
            (124, LARGE),
            (128, LARGE),
            (136, 0x1ff),
            (140, 0x0010_0008),
            (144, 0x03fe_ffff),
            (148, 8),
            (152, 8),
            (156, 0x0000_017b),
            (160, 8),
            (164, 6),
            (168, 4),
            (176, 0x4380_0000), // 256.0
            (180, 0x000f_ffff),
            (184, 0x00ff_ffff),
            (188, STREAMS as u32),
            (192, 508),
            (196, 0xfffe_0300),
            (200, 256),
            (204, 0xffff_0300),
            (208, LARGE),
            (212, 0x51),
            (232, 1),
            (236, 0x30f),
            (240, 4),
            (244, 0x0300_0300),
            (248, 1),
            (252, 24),
            (256, 32),
            (260, 4),
            (264, 0x1f),
            (268, 24),
            (272, 32),
            (276, 4),
            (280, 512),
            (284, 0x0303_0300),
            (288, u32::MAX),
            (292, u32::MAX),
            (296, 32768),
            (300, 32768),
        ] {
            memory.set(out + offset, value);
        }
    }

    fn write_display_mode(&mut self, out: u32) -> u32 {
        for (n, value) in (0..).zip([SCREEN.0, SCREEN.1, SCREEN.2, X8R8G8B8]) {
            self.cpu.memory.set(out + 4 * n, value);
        }
        OK
    }

    fn create_device(&mut self, window: u32, flags: u32, parameters: u32, out: u32) -> Reply {
        const KEEP_FPU: u32 = 2;
        if flags & KEEP_FPU == 0 {
            // Direct3D makes the thread calculate with 24 bits
            const PRECISION: u16 = 0x300;
            let control = self.cpu.now.fpu.control() & !PRECISION;
            self.cpu.now.fpu.set_control(control);
        }
        let device = self.new_object(Kind::Device, None);
        self.video.device = device;
        self.video.window = window;
        self.video.flags = flags;
        self.cpu.memory.set(out, device);
        self.set_up(parameters)
    }

    /// Gets everything ready for drawing in the window or on the whole screen, at first or after Reset
    fn set_up(&mut self, parameters: u32) -> Reply {
        let mut values: [u32; 14] = std::array::from_fn(|n| self.cpu.memory.u32(parameters + 4 * n as u32));
        let window = if values[7] != 0 { values[7] } else { self.video.window };
        let (width, height) = self.inside_of(window);
        // What isn't given is the same as for the window
        values[0] = if values[0] == 0 { width.max(1) } else { values[0] };
        values[1] = if values[1] == 0 { height.max(1) } else { values[1] };
        values[2] = if values[2] == 0 { X8R8G8B8 } else { values[2] };
        values[3] = values[3].max(1);
        for (n, value) in (0..).zip(values) {
            self.cpu.memory.set(parameters + 4 * n, value);
        }
        let flags = self.video.flags;
        self.note(format_args!(
            "the picture is {}x{} (parameters {:x?}, flags {:x})",
            values[0], values[1], values, flags
        ));
        self.unbind_all();
        for old in [self.video.back, self.video.back_depth] {
            self.use_object(old, false);
        }
        self.video.parameters = values;
        self.video.state = State::new();
        let own = |pc: &mut Self, format| {
            let surface = pc.new_surface(values[0], values[1], format, 0);
            pc.use_object(surface, true);
            pc.release(surface);
            surface
        };
        self.video.back = own(self, values[2]);
        self.video.back_depth = if values[9] != 0 { own(self, values[10]) } else { 0 };
        self.video.state.render[render::DEPTH_TEST] = u32::from(values[9] != 0);
        let (back, depth) = (self.video.back, self.video.back_depth);
        self.set_target(0, back);
        self.set_depth(depth);
        let is_windowed = values[8] != 0;
        if is_windowed { OK.into() } else { self.cover_screen(window, values[0], values[1]) }
    }

    fn unbind_all(&mut self) {
        let bound = std::mem::take(&mut self.video.bound);
        let others = [bound.indices, bound.declaration, bound.vertex_shader, bound.pixel_shader, bound.depth];
        let streams = bound.streams.map(|stream| stream.0);
        for object in bound.textures.into_iter().chain(others).chain(streams).chain(bound.targets) {
            self.use_object(object, false);
        }
    }

    /// An object isn't needed any more
    pub(super) fn drop_graphics(&mut self, address: u32) {
        let video = &mut self.video;
        if let Some(texture) = video.textures.remove(&address) {
            for surface in texture.surfaces {
                self.video.levels.remove(&surface);
                self.remove_object(surface);
            }
            for image in &texture.levels {
                self.free(image.memory);
            }
            if texture.levels[0].picture.is_some() {
                self.host.graphics().remove(address);
            }
        } else if let Some(image) = video.surfaces.remove(&address) {
            self.free(image.memory);
            if image.picture.is_some() {
                self.host.graphics().remove(address);
            }
        } else if let Some(buffer) = video.buffers.remove(&address) {
            self.free(buffer.memory);
        } else if video.shaders.remove(&address).is_some() {
            self.host.graphics().remove_shader(address);
        } else {
            video.declarations.remove(&address);
            video.blocks.remove(&address);
            video.queries.remove(&address);
        }
    }

    pub(super) fn new_texture(
        &mut self,
        width: u32,
        height: u32,
        levels: u32,
        usage: u32,
        format: u32,
        pool: u32,
    ) -> u32 {
        // All of them, down to a single pixel, if it doesn't say how many
        let most = 32 - width.max(height).leading_zeros();
        let levels = if levels == 0 { most } else { levels.min(most) };
        let texture = self.new_object(Kind::Texture, None);
        let in_memory = matches!(pool, SYSTEM_MEMORY | SCRATCH);
        let images = (0..levels).map(|n| Image {
            width: (width >> n).max(1),
            height: (height >> n).max(1),
            format,
            pool,
            picture: (!in_memory).then_some((texture, n)),
            memory: 0,
            locked: None,
            empty: true,
        });
        let images = images.collect();
        self.video.textures.insert(texture, Texture { levels: images, surfaces: vec![0; levels as usize], usage });
        if !in_memory {
            let kind = kind_of(format);
            self.host.graphics().create(texture, width, height, levels, kind, usage & TARGET_USAGE != 0);
        }
        texture
    }

    fn create_texture(&mut self, size: (u32, u32), levels: u32, usage: u32, format: u32, pool: u32, out: u32) -> u32 {
        let (width, height) = size;
        self.cpu.memory.set(out, 0u32);
        let known = pixel_size(format).is_some();
        if width == 0 || height == 0 || width > LARGEST || height > LARGEST || !known {
            self.note(format_args!("there can't be a texture of {}x{} in format {}", width, height, format));
            return INVALID_CALL
        }
        let texture = self.new_texture(width, height, levels, usage, format, pool);
        self.cpu.memory.set(out, texture);
        OK
    }

    fn new_surface(&mut self, width: u32, height: u32, format: u32, pool: u32) -> u32 {
        let surface = self.new_object(Kind::Surface, None);
        let picture = (!matches!(pool, SYSTEM_MEMORY | SCRATCH)).then_some((surface, 0));
        let image = Image { width, height, format, pool, picture, memory: 0, locked: None, empty: true };
        self.video.surfaces.insert(surface, image);
        if picture.is_some() {
            self.host.graphics().create(surface, width, height, 1, kind_of(format), true);
        }
        surface
    }

    fn create_surface(&mut self, width: u32, height: u32, format: u32, pool: u32, out: u32) -> u32 {
        self.cpu.memory.set(out, 0u32);
        let known = pixel_size(format).is_some() || DEPTH_FORMATS.contains(&format);
        if width == 0 || height == 0 || width > LARGEST || height > LARGEST || !known {
            return INVALID_CALL
        }
        let surface = self.new_surface(width, height, format, pool);
        self.cpu.memory.set(out, surface);
        OK
    }

    /// The object for a level of a texture
    fn level_surface(&mut self, texture: u32, level: u32) -> Option<u32> {
        let known = *self.video.textures.get(&texture)?.surfaces.get(level as usize)?;
        if known != 0 {
            return Some(known)
        }
        let surface = self.new_object(Kind::Surface, Some(texture));
        self.video.levels.insert(surface, (texture, level));
        self.video.textures.get_mut(&texture)?.surfaces[level as usize] = surface;
        Some(surface)
    }

    /// Lets the program get at an image's pixels
    fn lock(&mut self, place: Place, out: u32, part: u32, flags: u32) -> u32 {
        let Some(image) = self.video.image(place) else { return INVALID_CALL };
        let (width, height, format, picture) = (image.width, image.height, image.format, image.picture);
        let (empty, known) = (image.empty, image.memory);
        let Some(size) = pixel_size(format).filter(|_| image.locked.is_none()) else { return INVALID_CALL };
        let part = read_rectangle(&self.cpu.memory, part, width, height);
        let pitch = (width * size + 3) & !3;
        let memory = if known != 0 { known } else { self.allocate_zeroed(pitch * height) };
        if let Some((picture, level)) = picture.filter(|_| !empty && flags & DISCARD == 0) {
            let pixels = self.host.graphics().read(picture, level, part);
            let pixels = if format == A8R8G8B8 { pixels } else { from_color(format, &pixels) };
            let row = ((part[2] - part[0]) as u32 * size) as usize;
            for (y, row) in (part[1] as u32..).zip(pixels.chunks_exact(row.max(1))) {
                self.cpu.memory.write(memory + y * pitch + part[0] as u32 * size, row);
            }
        }
        if let Some(image) = self.video.image(place) {
            image.memory = memory;
            image.locked = Some((part, flags & READ_ONLY == 0));
        }
        self.cpu.memory.set(out, pitch);
        self.cpu.memory.set(out + 4, memory + part[1] as u32 * pitch + part[0] as u32 * size);
        OK
    }

    fn unlock(&mut self, place: Place) -> u32 {
        let Some(image) = self.video.image(place) else { return INVALID_CALL };
        let Some((part, changed)) = image.locked.take() else { return INVALID_CALL };
        if image.picture.is_none() {
            return OK
        }
        let memory = std::mem::take(&mut image.memory);
        if changed {
            let pixels = self.pixels(place, memory, part);
            self.write_picture(place, part, &pixels);
        }
        self.free(memory);
        OK
    }

    /// Reads a part of an image out of the PC's memory
    fn pixels(&mut self, place: Place, memory: u32, part: Rectangle) -> Vec<u8> {
        let Some(image) = self.video.image(place) else { return Vec::new() };
        let size = pixel_size(image.format).unwrap_or(4);
        let pitch = (image.width * size + 3) & !3;
        let row = (part[2] - part[0]).max(0) as u32 * size;
        let mut pixels = Vec::with_capacity((row / size * 4) as usize * (part[3] - part[1]).max(0) as usize);
        for y in part[1]..part[3] {
            let at = memory + y as u32 * pitch + part[0] as u32 * size;
            to_color(image.format, self.cpu.memory.slice(at, row as usize), &mut pixels);
        }
        pixels
    }

    fn write_picture(&mut self, place: Place, part: Rectangle, pixels: &[u8]) {
        let Some(image) = self.video.image(place) else { return };
        image.empty = false;
        if let Some((picture, level)) = image.picture {
            if part[0] < part[2] && part[1] < part[3] {
                self.host.graphics().write(picture, level, part, pixels);
            }
        }
    }

    /// Makes a texture out of pixels
    pub(super) fn fill_texture(&mut self, texture: u32, pixels: &[u8]) {
        let place = Place::Level(texture, 0);
        if let Some(image) = self.video.image(place) {
            let part = [0, 0, image.width as i32, image.height as i32];
            self.write_picture(place, part, pixels);
        }
    }

    /// Puts pixels of one image in another one, at least one of which is in memory
    fn copy_image(&mut self, from: Place, part: Rectangle, to: Place, x: i32, y: i32) -> u32 {
        let (Some(source), size) = (self.video.image(from), (part[2] - part[0], part[3] - part[1])) else {
            return INVALID_CALL
        };
        let (memory, picture) = (source.memory, source.picture);
        let pixels = match picture {
            Some((picture, level)) => self.host.graphics().read(picture, level, part),
            None if memory == 0 => vec![0; (size.0 * size.1).max(0) as usize * 4],
            None => self.pixels(from, memory, part),
        };
        let part = [x, y, x + size.0, y + size.1];
        let Some(target) = self.video.image(to) else { return INVALID_CALL };
        if part[2] > target.width as i32 || part[3] > target.height as i32 {
            return INVALID_CALL
        }
        if target.picture.is_some() {
            self.write_picture(to, part, &pixels);
            return OK
        }
        let (format, width, height, memory) = (target.format, target.width, target.height, target.memory);
        let bytes = pixel_size(format).unwrap_or(4);
        let pitch = (width * bytes + 3) & !3;
        let memory = if memory == 0 { self.allocate_zeroed(pitch * height) } else { memory };
        if let Some(target) = self.video.image(to) {
            target.memory = memory;
        }
        let data = from_color(format, &pixels);
        for (y, row) in (y as u32..).zip(data.chunks_exact(((size.0 as u32 * bytes) as usize).max(1))) {
            self.cpu.memory.write(memory + y * pitch + x as u32 * bytes, row);
        }
        OK
    }

    fn set_target(&mut self, n: u32, surface: u32) -> u32 {
        if n > 3 || surface == 0 && n == 0 {
            return INVALID_CALL
        }
        self.use_object(surface, true);
        let old = std::mem::replace(&mut self.video.bound.targets[n as usize], surface);
        self.use_object(old, false);
        if n > 0 {
            if surface != 0 {
                self.note(format_args!("the program draws on several pictures at once"));
            }
            return OK
        }
        let Some(image) = self.video.image(Place::Surface(surface)) else { return INVALID_CALL };
        let (width, height) = (image.width as i32, image.height as i32);
        // It's not empty once it can be drawn on
        image.empty = false;
        let target = image.picture.unwrap_or_default();
        let state = &mut self.video.state;
        state.target = target;
        state.viewport = Viewport { x: 0, y: 0, width, height, near: 0.0, far: 1.0 };
        state.scissor = [0, 0, width, height];
        OK
    }

    fn set_depth(&mut self, surface: u32) -> u32 {
        self.use_object(surface, true);
        let old = std::mem::replace(&mut self.video.bound.depth, surface);
        self.use_object(old, false);
        self.video.state.depth = (surface != 0).then_some(surface);
        OK
    }

    fn set_texture(&mut self, n: u32, texture: u32) -> u32 {
        let Some(n) = texture_place(n) else { return INVALID_CALL };
        if self.video.bound.textures[n] != texture {
            self.use_object(texture, true);
            let old = std::mem::replace(&mut self.video.bound.textures[n], texture);
            self.use_object(old, false);
            self.video.state.textures[n] = (texture != 0).then_some(texture);
        }
        OK
    }

    fn transform(&mut self, n: u32) -> Option<&mut Matrix> {
        let state = &mut self.video.state;
        match n {
            2 => Some(&mut state.view),
            3 => Some(&mut state.projection),
            16..=23 => state.texture_matrices.get_mut(n as usize - 16),
            256 => Some(&mut state.world),
            _ => None,
        }
    }

    fn create_buffer(&mut self, kind: Kind, size: u32, usage: u32, format: u32, pool: u32, out: u32) -> u32 {
        let memory = self.allocate_zeroed(size);
        let buffer = self.new_object(kind, None);
        self.video.buffers.insert(buffer, Buffer { memory, size, format, usage, pool });
        self.cpu.memory.set(out, buffer);
        OK
    }

    fn create_shader(&mut self, kind: Kind, code: u32, out: u32) -> u32 {
        let length = shader_length(&self.cpu.memory, code);
        let code: Vec<u32> = (0..length).map(|n| self.cpu.memory.u32(code + 4 * n)).collect();
        let shader = self.new_object(kind, None);
        let original = self.original(&code);
        let what = original.as_deref().map_or(Code::Compiled(&code), Code::Original);
        self.host.graphics().create_shader(shader, what);
        self.video.shaders.insert(shader, code);
        self.cpu.memory.set(out, shader);
        OK
    }

    /// Draws vertices from the buffers that are set
    fn draw_streams(
        &mut self,
        kind: u32,
        count: u32,
        first: i64,
        vertices: Option<u32>,
        indices: Option<(u32, u32)>,
    ) -> u32 {
        let Some(kind) = Primitive::new(kind) else { return INVALID_CALL };
        let number = kind.vertices(count);
        let video = &self.video;
        let memory = &self.cpu.memory;
        let last = video.state.layout.iter().map(|element| element.stream).max().unwrap_or(0);
        let streams = (0..=usize::from(last).min(STREAMS - 1)).map(|n| {
            let (buffer, offset, stride) = video.bound.streams[n];
            let Some(buffer) = video.buffers.get(&buffer) else { return Stream { data: &[], stride: 0 } };
            let start = (i64::from(offset) + first * i64::from(stride)).clamp(0, buffer.size.into()) as u32;
            let length = u64::from(vertices.unwrap_or(number)) * u64::from(stride);
            let length = if stride == 0 { 64 } else { length }.min(u64::from(buffer.size - start));
            Stream { data: memory.slice(buffer.memory + start, length as usize), stride }
        });
        let streams = streams.collect();
        let indices = match indices {
            None => None,
            Some((buffer, first)) => {
                let Some(buffer) = video.buffers.get(&buffer) else { return INVALID_CALL };
                const LONG: u32 = 102;
                let size = if buffer.format == LONG { 4 } else { 2 };
                let start = (first * size).min(buffer.size);
                let data = memory.slice(buffer.memory + start, (number * size).min(buffer.size - start) as usize);
                Some(if size == 4 { Indices::Long(data) } else { Indices::Short(data) })
            },
        };
        if count > 0 {
            self.host.graphics().draw(&video.state, &Draw { kind, count: number, streams, indices });
        }
        OK
    }

    /// Draws vertices that are somewhere in the PC's memory
    fn draw_memory(&mut self, kind: u32, count: u32, data: u32, stride: u32, indices: Option<(u32, u32, u32)>) -> u32 {
        let Some(kind) = Primitive::new(kind) else { return INVALID_CALL };
        let number = kind.vertices(count);
        let vertices = indices.map_or(number, |(_, _, vertices)| vertices);
        let memory = &self.cpu.memory;
        let streams = vec![Stream { data: memory.slice(data, (vertices * stride) as usize), stride }];
        let indices = indices.map(|(at, format, _)| match format {
            102 => Indices::Long(memory.slice(at, 4 * number as usize)),
            _ => Indices::Short(memory.slice(at, 2 * number as usize)),
        });
        if count > 0 {
            self.host.graphics().draw(&self.video.state, &Draw { kind, count: number, streams, indices });
        }
        let (buffer, ..) = std::mem::take(&mut self.video.bound.streams[0]);
        self.use_object(buffer, false);
        OK
    }

    fn present(&mut self) -> Reply {
        let back = self.video.back;
        self.host.graphics().present(back);
        self.picture_shown();
        self.frames += 1;
        self.event = Some(Event::Frame);
        OK.into()
    }

    fn write_surface_description(&mut self, place: Place, out: u32) -> u32 {
        const SURFACE: u32 = 1;
        let texture_usage = match place {
            Place::Level(texture, _) => self.video.textures.get(&texture).map_or(0, |texture| texture.usage),
            Place::Surface(_) => 0,
        };
        let Some(image) = self.video.image(place) else { return INVALID_CALL };
        let fields = [image.format, SURFACE, texture_usage, image.pool, 0, 0, image.width, image.height];
        for (n, value) in (0..).zip(fields) {
            self.cpu.memory.set(out + 4 * n, value);
        }
        OK
    }

    fn write_object(&mut self, object: u32, out: u32) -> u32 {
        self.add_reference(object);
        self.cpu.memory.set(out, object);
        OK
    }

    /// Reads or writes constants of shaders: `n` rows of four values
    fn constants(&mut self, which: Which, first: u32, data: u32, count: u32, set: bool) -> u32 {
        let constants = &mut self.video.state.constants;
        let memory = &mut self.cpu.memory;
        for n in 0..count {
            let (row, at) = ((first + n) as usize, data + 16 * n);
            macro_rules! exchange {
                ($list:expr) => {{
                    let Some(row) = $list.get_mut(row) else { return INVALID_CALL };
                    for (k, value) in (0..).zip(row) {
                        if set {
                            *value = memory.get(at + 4 * k);
                        } else {
                            memory.set(at + 4 * k, *value);
                        }
                    }
                }};
            }
            match which {
                Which::VertexFloats => exchange!(constants.vertex_floats),
                Which::VertexIntegers => exchange!(constants.vertex_integers),
                Which::PixelFloats => exchange!(constants.pixel_floats),
                Which::PixelIntegers => exchange!(constants.pixel_integers),
                Which::VertexSwitches | Which::PixelSwitches => {
                    let vertex = matches!(which, Which::VertexSwitches);
                    let list = if vertex { &mut constants.vertex_switches } else { &mut constants.pixel_switches };
                    let Some(value) = list.get_mut(row) else { return INVALID_CALL };
                    if set {
                        *value = memory.u32(data + 4 * n) != 0;
                    } else {
                        memory.set(data + 4 * n, u32::from(*value));
                    }
                },
            }
        }
        OK
    }

    fn light(&mut self, index: u32) -> &mut Light {
        let lights = &mut self.video.state.lights;
        let n = match lights.iter().position(|light| light.0 == index) {
            Some(n) => n,
            None => {
                const DIRECTIONAL: u32 = 3;
                let light = Light {
                    kind: DIRECTIONAL,
                    diffuse: [1.0, 1.0, 1.0, 0.0],
                    direction: [0.0, 0.0, 1.0],
                    ..Light::default()
                };
                lights.push((index, light));
                lights.len() - 1
            },
        };
        &mut lights[n].1
    }

    /// The size of a window's inside
    fn inside_of(&mut self, window: u32) -> (u32, u32) {
        self.window_size(window).unwrap_or((640, 480))
    }
}

#[derive(Clone, Copy)]
enum Which {
    VertexFloats,
    VertexIntegers,
    VertexSwitches,
    PixelFloats,
    PixelIntegers,
    PixelSwitches,
}

fn kind_of(format: u32) -> Format {
    match format {
        _ if DEPTH_FORMATS.contains(&format) => Format::Depth,
        X8R8G8B8 | 20 | 23 | 24 | 30 | 33 | 50 => Format::Solid,
        _ => Format::Color,
    }
}

functions! { FUNCTIONS, stdcall, pc:
    Direct3DCreate9(_version) {
        let object = pc.new_object(Kind::Direct3D, None);
        pc.video.direct3d = object;
        object
    }
    Direct3DCreate9Ex(_version, out) {
        // (As before Windows Vista. The program then does it the other way.)
        pc.cpu.memory.set(out, 0u32);
        NOT_AVAILABLE
    }
    D3DPERF_BeginEvent(_color, _name) { 0 }
    D3DPERF_EndEvent() { 0 }
    D3DPERF_SetMarker(_color, _name) {}
    D3DPERF_SetOptions(_options) {}
    D3DPERF_GetStatus() { 0 }
}

functions! { DIRECT3D, stdcall, pc:
    QueryInterface(this, id, out) { pc.query_interface(this, id, out) }
    AddRef(this) { pc.add_reference(this) }
    Release(this) { pc.release(this) }
    RegisterSoftwareDevice(_this, _function) { INVALID_CALL }
    GetAdapterCount(_this) { 1 }
    GetAdapterIdentifier(_this, _adapter, _flags, out) {
        pc.cpu.memory.fill(out, 1100, 0);
        for (at, text) in [(0, "display.dll"), (512, "Display"), (1024, r"\\.\DISPLAY1")] {
            pc.put_text(out + at, 32, text, false);
        }
        OK
    }
    GetAdapterModeCount(_this, _adapter, format) { u32::from(format == X8R8G8B8) }
    EnumAdapterModes(_this, _adapter, format, n, out) {
        if format == X8R8G8B8 && n == 0 { pc.write_display_mode(out) } else { INVALID_CALL }
    }
    GetAdapterDisplayMode(_this, _adapter, out) { pc.write_display_mode(out) }
    CheckDeviceType(_this, _adapter, _kind, _display, _back, _windowed) { OK }
    CheckDeviceFormat(_this, _adapter, _kind, _display, usage, _resource, format) {
        const DEPTH_USAGE: u32 = 2;
        let known = if usage & DEPTH_USAGE != 0 {
            [D24S8, 77, 80].contains(&format)
        } else {
            pixel_size(format).is_some() && (usage & TARGET_USAGE == 0 || matches!(format, A8R8G8B8 | X8R8G8B8))
        };
        if known { OK } else { NOT_AVAILABLE }
    }
    CheckDeviceMultiSampleType(_this, _adapter, _kind, _format, _windowed, samples, quality) {
        if quality != 0 {
            pc.cpu.memory.set(quality, 1u32);
        }
        if matches!(samples, 0 | 2 | 4 | 8) { OK } else { NOT_AVAILABLE }
    }
    CheckDepthStencilMatch(_this, _adapter, _kind, _display, _target, _depth) { OK }
    CheckDeviceFormatConversion(_this, _adapter, _kind, _from, _to) { OK }
    GetDeviceCaps(_this, _adapter, _kind, out) {
        pc.write_caps(out);
        OK
    }
    GetAdapterMonitor(_this, _adapter) { super::user::MONITOR }
    CreateDevice(_this, _adapter, _kind, window, flags, parameters, out) {
        pc.create_device(window, flags, parameters, out)
    }
}

functions! { DEVICE, stdcall, pc:
    QueryInterface(this, id, out) { pc.query_interface(this, id, out) }
    AddRef(this) { pc.add_reference(this) }
    Release(this) { pc.release(this) }
    TestCooperativeLevel(_this) { OK }
    GetAvailableTextureMem(_this) { 512 << 20 }
    EvictManagedResources(_this) { OK }
    GetDirect3D(_this, out) {
        let object = pc.video.direct3d;
        pc.write_object(object, out)
    }
    GetDeviceCaps(_this, out) {
        pc.write_caps(out);
        OK
    }
    GetDisplayMode(_this, _chain, out) { pc.write_display_mode(out) }
    GetCreationParameters(_this, out) {
        for (n, value) in (0..).zip([0, 1, pc.video.window, pc.video.flags]) {
            pc.cpu.memory.set(out + 4 * n, value);
        }
        OK
    }
    SetCursorProperties(_this, _x, _y, _picture) { OK }
    SetCursorPosition(_this, _x, _y, _flags) {}
    ShowCursor(_this, _show) { 1 }
    CreateAdditionalSwapChain(_this, _parameters, _out) { NOT_AVAILABLE }
    GetSwapChain(_this, _n, out) {
        let object = pc.new_object(Kind::SwapChain, None);
        pc.cpu.memory.set(out, object);
        OK
    }
    GetNumberOfSwapChains(_this) { 1 }
    Reset(_this, parameters) { pc.set_up(parameters) }
    Present(_this, _from, _to, _window, _region) { pc.present() }
    GetBackBuffer(_this, _chain, _n, _kind, out) {
        let object = pc.video.back;
        pc.write_object(object, out)
    }
    GetRasterStatus(_this, _chain, out) {
        pc.cpu.memory.set(out, 0u64);
        OK
    }
    SetDialogBoxMode(_this, _on) { OK }
    SetGammaRamp(_this, _chain, _flags, _ramp) {}
    GetGammaRamp(_this, _chain, _ramp) {}
    CreateTexture(_this, width, height, levels, usage, format, pool, out, _shared) {
        pc.create_texture((width, height), levels, usage, format, pool, out)
    }
    CreateVolumeTexture(_this, _w, _h, _d, _levels, _usage, _format, _pool, _out, _shared) { NOT_AVAILABLE }
    CreateCubeTexture(_this, _edge, _levels, _usage, _format, _pool, _out, _shared) { NOT_AVAILABLE }
    CreateVertexBuffer(_this, size, usage, format, pool, out, _shared) {
        pc.create_buffer(Kind::VertexBuffer, size, usage, format, pool, out)
    }
    CreateIndexBuffer(_this, size, usage, format, pool, out, _shared) {
        pc.create_buffer(Kind::IndexBuffer, size, usage, format, pool, out)
    }
    CreateRenderTarget(_this, width, height, format, _samples, _quality, _lockable, out, _shared) {
        pc.create_surface(width, height, format, 0, out)
    }
    CreateDepthStencilSurface(_this, width, height, format, _samples, _quality, _discard, out, _shared) {
        pc.create_surface(width, height, format, 0, out)
    }
    UpdateSurface(_this, from, part, to, point) {
        let (width, height) = pc.video.size(from);
        let part = read_rectangle(&pc.cpu.memory, part, width, height);
        let (x, y) = if point == 0 { (0, 0) } else { (pc.cpu.memory.get(point), pc.cpu.memory.get(point + 4)) };
        pc.copy_image(Place::Surface(from), part, Place::Surface(to), x, y)
    }
    UpdateTexture(_this, from, to) {
        let levels = |pc: &Pc, texture| pc.video.textures.get(&texture).map_or(0, |texture| texture.levels.len());
        for n in 0..levels(pc, from).min(levels(pc, to)) as u32 {
            let place = Place::Level(from, n);
            if let Some(image) = pc.video.image(place) {
                let part = [0, 0, image.width as i32, image.height as i32];
                pc.copy_image(place, part, Place::Level(to, n), 0, 0);
            }
        }
        OK
    }
    GetRenderTargetData(_this, from, to) {
        let (width, height) = pc.video.size(from);
        pc.copy_image(Place::Surface(from), [0, 0, width as i32, height as i32], Place::Surface(to), 0, 0)
    }
    GetFrontBufferData(_this, _chain, to) {
        // What was shown last isn't kept apart from what's being drawn
        let from = pc.video.back;
        let (width, height) = pc.video.size(from);
        pc.copy_image(Place::Surface(from), [0, 0, width as i32, height as i32], Place::Surface(to), 0, 0)
    }
    StretchRect(_this, from, from_part, to, to_part, filter) {
        const LINEAR: u32 = 2;
        let (from_size, to_size) = (pc.video.size(from), pc.video.size(to));
        let from_part = read_rectangle(&pc.cpu.memory, from_part, from_size.0, from_size.1);
        let to_part = read_rectangle(&pc.cpu.memory, to_part, to_size.0, to_size.1);
        let source = pc.video.image(Place::Surface(from)).and_then(|image| image.picture);
        let target = pc.video.image(Place::Surface(to)).and_then(|image| {
            image.empty = false;
            image.picture
        });
        match (source, target) {
            (Some(source), Some(target)) => {
                pc.host.graphics().stretch(source, from_part, target, to_part, filter == LINEAR);
                OK
            },
            _ => INVALID_CALL,
        }
    }
    ColorFill(_this, surface, part, color) {
        let (width, height) = pc.video.size(surface);
        let part = read_rectangle(&pc.cpu.memory, part, width, height);
        let count = ((part[2] - part[0]) * (part[3] - part[1])).max(0) as usize;
        let pixels: Vec<u8> = std::iter::repeat(color.to_le_bytes()).take(count).flatten().collect();
        pc.write_picture(Place::Surface(surface), part, &pixels);
        OK
    }
    CreateOffscreenPlainSurface(_this, width, height, format, pool, out, _shared) {
        pc.create_surface(width, height, format, pool, out)
    }
    SetRenderTarget(_this, n, surface) { pc.set_target(n, surface) }
    GetRenderTarget(_this, n, out) {
        match pc.video.bound.targets.get(n as usize) {
            Some(&surface) if surface != 0 => pc.write_object(surface, out),
            _ => {
                pc.cpu.memory.set(out, 0u32);
                NOT_FOUND
            },
        }
    }
    SetDepthStencilSurface(_this, surface) { pc.set_depth(surface) }
    GetDepthStencilSurface(_this, out) {
        match pc.video.bound.depth {
            0 => {
                pc.cpu.memory.set(out, 0u32);
                NOT_FOUND
            },
            surface => pc.write_object(surface, out),
        }
    }
    BeginScene(_this) { OK }
    EndScene(_this) { OK }
    Clear(_this, count, parts, flags, color, depth, stencil) {
        let memory = &pc.cpu.memory;
        let count = if parts == 0 { 0 } else { count.min(1000) };
        let parts: Vec<Rectangle> =
            (0..count).map(|n| [0, 4, 8, 12].map(|k| memory.get::<i32>(parts + 16 * n + k))).collect();
        let clear = Clear {
            parts: &parts,
            color: (flags & 1 != 0).then_some(color),
            depth: (flags & 2 != 0).then_some(f32::from_bits(depth)),
            stencil: (flags & 4 != 0).then_some(stencil),
        };
        pc.host.graphics().clear(&pc.video.state, &clear);
        OK
    }
    SetTransform(_this, n, matrix) {
        let values = read_floats(&pc.cpu.memory, matrix);
        if let Some(matrix) = pc.transform(n) {
            *matrix = values;
        }
        OK
    }
    GetTransform(_this, n, out) {
        let values = pc.transform(n).map_or(IDENTITY, |matrix| *matrix);
        write_floats(&mut pc.cpu.memory, out, &values);
        OK
    }
    MultiplyTransform(_this, n, matrix) {
        let values = read_floats(&pc.cpu.memory, matrix);
        if let Some(matrix) = pc.transform(n) {
            *matrix = multiply(&values, matrix);
        }
        OK
    }
    SetViewport(_this, at) {
        let memory = &pc.cpu.memory;
        let [x, y, width, height] = [0, 4, 8, 12].map(|n| memory.get(at + n));
        pc.video.state.viewport = Viewport { x, y, width, height, near: memory.f32(at + 16), far: memory.f32(at + 20) };
        OK
    }
    GetViewport(_this, out) {
        let Viewport { x, y, width, height, near, far } = pc.video.state.viewport;
        for (n, value) in (0..).zip([x, y, width, height]) {
            pc.cpu.memory.set(out + 4 * n, value);
        }
        write_floats(&mut pc.cpu.memory, out + 16, &[near, far]);
        OK
    }
    SetMaterial(_this, at) {
        let memory = &pc.cpu.memory;
        pc.video.state.material = Material {
            diffuse: read_floats(memory, at),
            ambient: read_floats(memory, at + 16),
            specular: read_floats(memory, at + 32),
            emissive: read_floats(memory, at + 48),
            power: memory.f32(at + 64),
        };
        OK
    }
    GetMaterial(_this, out) {
        let material = pc.video.state.material;
        let colors = [material.diffuse, material.ambient, material.specular, material.emissive];
        for (n, color) in (0..).zip(&colors) {
            write_floats(&mut pc.cpu.memory, out + 16 * n, color);
        }
        write_floats(&mut pc.cpu.memory, out + 64, &[material.power]);
        OK
    }
    SetLight(_this, index, at) {
        let on = pc.light(index).on;
        let memory = &pc.cpu.memory;
        let light = Light {
            on,
            kind: memory.u32(at),
            diffuse: read_floats(memory, at + 4),
            specular: read_floats(memory, at + 20),
            ambient: read_floats(memory, at + 36),
            position: read_floats(memory, at + 52),
            direction: read_floats(memory, at + 64),
            range: memory.f32(at + 76),
            falloff: memory.f32(at + 80),
            attenuation: read_floats(memory, at + 84),
            angles: read_floats(memory, at + 96),
        };
        *pc.light(index) = light;
        OK
    }
    GetLight(_this, index, out) {
        let light = *pc.light(index);
        let memory = &mut pc.cpu.memory;
        memory.set(out, light.kind);
        write_floats(memory, out + 4, &light.diffuse);
        write_floats(memory, out + 20, &light.specular);
        write_floats(memory, out + 36, &light.ambient);
        write_floats(memory, out + 52, &light.position);
        write_floats(memory, out + 64, &light.direction);
        write_floats(memory, out + 76, &[light.range, light.falloff]);
        write_floats(memory, out + 84, &light.attenuation);
        write_floats(memory, out + 96, &light.angles);
        OK
    }
    LightEnable(_this, index, on) {
        pc.light(index).on = on != 0;
        OK
    }
    GetLightEnable(_this, index, out) {
        let on = pc.light(index).on;
        pc.cpu.memory.set(out, u32::from(on));
        OK
    }
    SetClipPlane(_this, n, at) {
        let values = read_floats(&pc.cpu.memory, at);
        match pc.video.state.clip_planes.get_mut(n as usize) {
            Some(plane) => {
                *plane = values;
                OK
            },
            None => INVALID_CALL,
        }
    }
    GetClipPlane(_this, n, out) {
        match pc.video.state.clip_planes.get(n as usize) {
            Some(plane) => {
                write_floats(&mut pc.cpu.memory, out, plane);
                OK
            },
            None => INVALID_CALL,
        }
    }
    SetRenderState(_this, n, value) {
        if let Some(state) = pc.video.state.render.get_mut(n as usize) {
            *state = value;
        }
        OK
    }
    GetRenderState(_this, n, out) {
        let value = pc.video.state.render.get(n as usize).copied().unwrap_or(0);
        pc.cpu.memory.set(out, value);
        OK
    }
    CreateStateBlock(_this, _kind, out) {
        let block = pc.new_object(Kind::StateBlock, None);
        pc.video.blocks.insert(block, Box::new(pc.video.state.clone()));
        pc.cpu.memory.set(out, block);
        OK
    }
    BeginStateBlock(_this) {
        pc.note(format_args!("the program records what it sets, which isn't done"));
        OK
    }
    EndStateBlock(_this, out) {
        let block = pc.new_object(Kind::StateBlock, None);
        pc.video.blocks.insert(block, Box::new(pc.video.state.clone()));
        pc.cpu.memory.set(out, block);
        OK
    }
    SetClipStatus(_this, _status) { OK }
    GetClipStatus(_this, out) {
        pc.cpu.memory.set(out, 0u64);
        OK
    }
    GetTexture(_this, n, out) {
        let texture = texture_place(n).map_or(0, |n| pc.video.bound.textures[n]);
        pc.write_object(texture, out)
    }
    SetTexture(_this, n, texture) { pc.set_texture(n, texture) }
    GetTextureStageState(_this, n, kind, out) {
        let stage = pc.video.state.stages.get(n as usize);
        let value = stage.and_then(|stage| stage.get(kind as usize)).copied().unwrap_or(0);
        pc.cpu.memory.set(out, value);
        OK
    }
    SetTextureStageState(_this, n, kind, value) {
        let stage = pc.video.state.stages.get_mut(n as usize).filter(|_| (n as usize) < STAGES);
        if let Some(state) = stage.and_then(|stage| stage.get_mut(kind as usize)) {
            *state = value;
        }
        OK
    }
    GetSamplerState(_this, n, kind, out) {
        let sampler = texture_place(n).map(|n| &pc.video.state.samplers[n]);
        let value = sampler.and_then(|sampler| sampler.get(kind as usize)).copied().unwrap_or(0);
        pc.cpu.memory.set(out, value);
        OK
    }
    SetSamplerState(_this, n, kind, value) {
        let sampler = texture_place(n).map(|n| &mut pc.video.state.samplers[n]);
        if let Some(state) = sampler.and_then(|sampler| sampler.get_mut(kind as usize)) {
            *state = value;
        }
        OK
    }
    ValidateDevice(_this, passes) {
        pc.cpu.memory.set(passes, 1u32);
        OK
    }
    SetPaletteEntries(_this, _n, _entries) { OK }
    GetPaletteEntries(_this, _n, _entries) { INVALID_CALL }
    SetCurrentTexturePalette(_this, _n) { OK }
    GetCurrentTexturePalette(_this, out) {
        pc.cpu.memory.set(out, 0u32);
        OK
    }
    SetScissorRect(_this, at) {
        pc.video.state.scissor = [0, 4, 8, 12].map(|n| pc.cpu.memory.get(at + n));
        OK
    }
    GetScissorRect(_this, out) {
        for (n, value) in (0..).zip(pc.video.state.scissor) {
            pc.cpu.memory.set(out + 4 * n, value);
        }
        OK
    }
    SetSoftwareVertexProcessing(_this, _on) { OK }
    GetSoftwareVertexProcessing(_this) { 0 }
    SetNPatchMode(_this, _segments) { OK }
    GetNPatchMode(_this) { Reply::Number(0.0) }
    DrawPrimitive(_this, kind, first, count) { pc.draw_streams(kind, count, first.into(), None, None) }
    DrawIndexedPrimitive(_this, kind, base, lowest, vertices, first, count) {
        let indices = pc.video.bound.indices;
        pc.draw_streams(kind, count, (base as i32).into(), Some(lowest + vertices), Some((indices, first)))
    }
    DrawPrimitiveUP(_this, kind, count, data, stride) { pc.draw_memory(kind, count, data, stride, None) }
    DrawIndexedPrimitiveUP(_this, kind, lowest, vertices, count, indices, format, data, stride) {
        pc.draw_memory(kind, count, data, stride, Some((indices, format, lowest + vertices)))
    }
    ProcessVertices(_this, _first, _to, _count, _buffer, _declaration, _flags) { INVALID_CALL }
    CreateVertexDeclaration(_this, elements, out) {
        const END: u16 = 0xff;
        let memory = &pc.cpu.memory;
        let places = (0..64).map(|n| elements + 8 * n).take_while(|&at| memory.u16(at) != END);
        let list = places.map(|at| Element {
            stream: memory.u16(at) as u8,
            offset: memory.u16(at + 2),
            kind: memory.u8(at + 4),
            usage: memory.u8(at + 6),
            index: memory.u8(at + 7),
        });
        let list = list.collect();
        let declaration = pc.new_object(Kind::Declaration, None);
        pc.video.declarations.insert(declaration, list);
        pc.cpu.memory.set(out, declaration);
        OK
    }
    SetVertexDeclaration(_this, declaration) {
        pc.use_object(declaration, true);
        let old = std::mem::replace(&mut pc.video.bound.declaration, declaration);
        pc.use_object(old, false);
        pc.video.bound.vertex_format = 0;
        pc.video.state.layout = pc.video.declarations.get(&declaration).cloned().unwrap_or_default();
        OK
    }
    GetVertexDeclaration(_this, out) {
        let declaration = pc.video.bound.declaration;
        pc.write_object(declaration, out)
    }
    SetFVF(_this, format) {
        if format != pc.video.bound.vertex_format {
            let old = std::mem::take(&mut pc.video.bound.declaration);
            pc.use_object(old, false);
            pc.video.bound.vertex_format = format;
            pc.video.state.layout = elements_of(format);
        }
        OK
    }
    GetFVF(_this, out) {
        pc.cpu.memory.set(out, pc.video.bound.vertex_format);
        OK
    }
    CreateVertexShader(_this, code, out) { pc.create_shader(Kind::VertexShader, code, out) }
    SetVertexShader(_this, shader) {
        pc.use_object(shader, true);
        let old = std::mem::replace(&mut pc.video.bound.vertex_shader, shader);
        pc.use_object(old, false);
        pc.video.state.vertex_shader = (shader != 0).then_some(shader);
        OK
    }
    GetVertexShader(_this, out) {
        let shader = pc.video.bound.vertex_shader;
        pc.write_object(shader, out)
    }
    SetVertexShaderConstantF(_this, first, data, count) { pc.constants(Which::VertexFloats, first, data, count, true) }
    GetVertexShaderConstantF(_this, first, data, count) { pc.constants(Which::VertexFloats, first, data, count, false) }
    SetVertexShaderConstantI(_this, first, data, count) {
        pc.constants(Which::VertexIntegers, first, data, count, true)
    }
    GetVertexShaderConstantI(_this, first, data, count) {
        pc.constants(Which::VertexIntegers, first, data, count, false)
    }
    SetVertexShaderConstantB(_this, first, data, count) {
        pc.constants(Which::VertexSwitches, first, data, count, true)
    }
    GetVertexShaderConstantB(_this, first, data, count) {
        pc.constants(Which::VertexSwitches, first, data, count, false)
    }
    SetStreamSource(_this, n, buffer, offset, stride) {
        if n as usize >= STREAMS {
            return INVALID_CALL.into()
        }
        pc.use_object(buffer, true);
        let (old, ..) = std::mem::replace(&mut pc.video.bound.streams[n as usize], (buffer, offset, stride));
        pc.use_object(old, false);
        OK
    }
    GetStreamSource(_this, n, out, offset, stride) {
        let Some(&stream) = pc.video.bound.streams.get(n as usize) else { return INVALID_CALL.into() };
        pc.cpu.memory.set(offset, stream.1);
        pc.cpu.memory.set(stride, stream.2);
        pc.write_object(stream.0, out)
    }
    SetStreamSourceFreq(_this, _n, _setting) { OK }
    GetStreamSourceFreq(_this, _n, out) {
        pc.cpu.memory.set(out, 1u32);
        OK
    }
    SetIndices(_this, buffer) {
        pc.use_object(buffer, true);
        let old = std::mem::replace(&mut pc.video.bound.indices, buffer);
        pc.use_object(old, false);
        OK
    }
    GetIndices(_this, out) {
        let buffer = pc.video.bound.indices;
        pc.write_object(buffer, out)
    }
    CreatePixelShader(_this, code, out) { pc.create_shader(Kind::PixelShader, code, out) }
    SetPixelShader(_this, shader) {
        pc.use_object(shader, true);
        let old = std::mem::replace(&mut pc.video.bound.pixel_shader, shader);
        pc.use_object(old, false);
        pc.video.state.pixel_shader = (shader != 0).then_some(shader);
        OK
    }
    GetPixelShader(_this, out) {
        let shader = pc.video.bound.pixel_shader;
        pc.write_object(shader, out)
    }
    SetPixelShaderConstantF(_this, first, data, count) { pc.constants(Which::PixelFloats, first, data, count, true) }
    GetPixelShaderConstantF(_this, first, data, count) { pc.constants(Which::PixelFloats, first, data, count, false) }
    SetPixelShaderConstantI(_this, first, data, count) {
        pc.constants(Which::PixelIntegers, first, data, count, true)
    }
    GetPixelShaderConstantI(_this, first, data, count) {
        pc.constants(Which::PixelIntegers, first, data, count, false)
    }
    SetPixelShaderConstantB(_this, first, data, count) {
        pc.constants(Which::PixelSwitches, first, data, count, true)
    }
    GetPixelShaderConstantB(_this, first, data, count) {
        pc.constants(Which::PixelSwitches, first, data, count, false)
    }
    DrawRectPatch(_this, _handle, _segments, _information) { INVALID_CALL }
    DrawTriPatch(_this, _handle, _segments, _information) { INVALID_CALL }
    DeletePatch(_this, _handle) { INVALID_CALL }
    CreateQuery(_this, kind, out) {
        if out != 0 {
            let query = pc.new_object(Kind::Query, None);
            pc.video.queries.insert(query, kind);
            pc.cpu.memory.set(out, query);
        }
        OK
    }
}

functions! { TEXTURE, stdcall, pc:
    QueryInterface(this, id, out) { pc.query_interface(this, id, out) }
    AddRef(this) { pc.add_reference(this) }
    Release(this) { pc.release(this) }
    GetDevice(_this, out) {
        let device = pc.video.device;
        pc.write_object(device, out)
    }
    SetPrivateData(_this, _id, _data, _size, _flags) { OK }
    GetPrivateData(_this, _id, _data, _size) { NOT_FOUND }
    FreePrivateData(_this, _id) { NOT_FOUND }
    SetPriority(_this, _priority) { 0 }
    GetPriority(_this) { 0 }
    PreLoad(_this) {}
    GetType(_this) { 3 }
    SetLOD(_this, _level) { 0 }
    GetLOD(_this) { 0 }
    GetLevelCount(this) { pc.video.textures.get(&this).map_or(0, |texture| texture.levels.len() as u32) }
    SetAutoGenFilterType(_this, _filter) { OK }
    GetAutoGenFilterType(_this) { 2 }
    GenerateMipSubLevels(_this) {}
    GetLevelDesc(this, level, out) { pc.write_surface_description(Place::Level(this, level), out) }
    GetSurfaceLevel(this, level, out) {
        match pc.level_surface(this, level) {
            Some(surface) => pc.write_object(surface, out),
            None => INVALID_CALL,
        }
    }
    LockRect(this, level, out, part, flags) { pc.lock(Place::Level(this, level), out, part, flags) }
    UnlockRect(this, level) { pc.unlock(Place::Level(this, level)) }
    AddDirtyRect(_this, _part) { OK }
}

functions! { SURFACE, stdcall, pc:
    QueryInterface(this, id, out) { pc.query_interface(this, id, out) }
    AddRef(this) { pc.add_reference(this) }
    Release(this) { pc.release(this) }
    GetDevice(_this, out) {
        let device = pc.video.device;
        pc.write_object(device, out)
    }
    SetPrivateData(_this, _id, _data, _size, _flags) { OK }
    GetPrivateData(_this, _id, _data, _size) { NOT_FOUND }
    FreePrivateData(_this, _id) { NOT_FOUND }
    SetPriority(_this, _priority) { 0 }
    GetPriority(_this) { 0 }
    PreLoad(_this) {}
    GetType(_this) { 1 }
    GetContainer(this, _id, out) {
        match pc.video.levels.get(&this) {
            Some(&(texture, _)) => pc.write_object(texture, out),
            None => {
                pc.cpu.memory.set(out, 0u32);
                NO_INTERFACE
            },
        }
    }
    GetDesc(this, out) { pc.write_surface_description(Place::Surface(this), out) }
    LockRect(this, out, part, flags) { pc.lock(Place::Surface(this), out, part, flags) }
    UnlockRect(this) { pc.unlock(Place::Surface(this)) }
    GetDC(_this, _out) { INVALID_CALL }
    ReleaseDC(_this, _context) { INVALID_CALL }
}

functions! { BUFFER, stdcall, pc:
    QueryInterface(this, id, out) { pc.query_interface(this, id, out) }
    AddRef(this) { pc.add_reference(this) }
    Release(this) { pc.release(this) }
    GetDevice(_this, out) {
        let device = pc.video.device;
        pc.write_object(device, out)
    }
    SetPrivateData(_this, _id, _data, _size, _flags) { OK }
    GetPrivateData(_this, _id, _data, _size) { NOT_FOUND }
    FreePrivateData(_this, _id) { NOT_FOUND }
    SetPriority(_this, _priority) { 0 }
    GetPriority(_this) { 0 }
    PreLoad(_this) {}
    GetType(this) { if pc.objects.kind(this) == Some(Kind::VertexBuffer) { 6 } else { 7 } }
    Lock(this, offset, _size, out, _flags) {
        match pc.video.buffers.get(&this) {
            Some(buffer) => {
                pc.cpu.memory.set(out, buffer.memory + offset);
                OK
            },
            None => INVALID_CALL,
        }
    }
    Unlock(_this) { OK }
    GetDesc(this, out) {
        let Some(buffer) = pc.video.buffers.get(&this) else { return INVALID_CALL.into() };
        let vertices = pc.objects.kind(this) == Some(Kind::VertexBuffer);
        // Those for vertices don't have a format of their own, but what's in them can have one
        let (format, kind) = if vertices { (100, 6) } else { (buffer.format, 7) };
        let fields = [format, kind, buffer.usage, buffer.pool, buffer.size, buffer.format];
        for (n, value) in (0..).zip(fields).take(if vertices { 6 } else { 5 }) {
            pc.cpu.memory.set(out + 4 * n, value);
        }
        OK
    }
}

functions! { DECLARATION, stdcall, pc:
    QueryInterface(this, id, out) { pc.query_interface(this, id, out) }
    AddRef(this) { pc.add_reference(this) }
    Release(this) { pc.release(this) }
    GetDevice(_this, out) {
        let device = pc.video.device;
        pc.write_object(device, out)
    }
    GetDeclaration(this, out, count) {
        let elements = pc.video.declarations.get(&this).cloned().unwrap_or_default();
        pc.cpu.memory.set(count, elements.len() as u32 + 1);
        if out != 0 {
            let end = Element { stream: 0xff, offset: 0, kind: 17, usage: 0, index: 0 };
            for (n, element) in (0..).zip(elements.into_iter().chain([end])) {
                let Element { stream, offset, kind, usage, index } = element;
                pc.cpu.memory.set(out + 8 * n, u32::from(stream) | u32::from(offset) << 16);
                pc.cpu.memory.set(out + 8 * n + 4, u32::from_le_bytes([kind, 0, usage, index]));
            }
        }
        OK
    }
}

functions! { SHADER, stdcall, pc:
    QueryInterface(this, id, out) { pc.query_interface(this, id, out) }
    AddRef(this) { pc.add_reference(this) }
    Release(this) { pc.release(this) }
    GetDevice(_this, out) {
        let device = pc.video.device;
        pc.write_object(device, out)
    }
    GetFunction(this, out, size) {
        let code = pc.video.shaders.get(&this).cloned().unwrap_or_default();
        pc.cpu.memory.set(size, 4 * code.len() as u32);
        if out != 0 {
            for (n, value) in (0..).zip(code) {
                pc.cpu.memory.set(out + 4 * n, value);
            }
        }
        OK
    }
}

functions! { STATE_BLOCK, stdcall, pc:
    QueryInterface(this, id, out) { pc.query_interface(this, id, out) }
    AddRef(this) { pc.add_reference(this) }
    Release(this) { pc.release(this) }
    GetDevice(_this, out) {
        let device = pc.video.device;
        pc.write_object(device, out)
    }
    Capture(this) {
        pc.video.blocks.insert(this, Box::new(pc.video.state.clone()));
        OK
    }
    Apply(this) {
        // Everything but what's an object of its own
        if let Some(block) = pc.video.blocks.get(&this) {
            let mut state = State::clone(block);
            let now = &mut pc.video.state;
            state.textures = now.textures;
            (state.vertex_shader, state.pixel_shader) = (now.vertex_shader, now.pixel_shader);
            (state.target, state.depth) = (now.target, now.depth);
            state.layout = std::mem::take(&mut now.layout);
            *now = state;
        }
        OK
    }
}

functions! { SWAP_CHAIN, stdcall, pc:
    QueryInterface(this, id, out) { pc.query_interface(this, id, out) }
    AddRef(this) { pc.add_reference(this) }
    Release(this) { pc.release(this) }
    Present(_this, _from, _to, _window, _region, _flags) { pc.present() }
    GetFrontBufferData(_this, _to) { INVALID_CALL }
    GetBackBuffer(_this, _n, _kind, out) {
        let back = pc.video.back;
        pc.write_object(back, out)
    }
    GetRasterStatus(_this, out) {
        pc.cpu.memory.set(out, 0u64);
        OK
    }
    GetDisplayMode(_this, out) { pc.write_display_mode(out) }
    GetDevice(_this, out) {
        let device = pc.video.device;
        pc.write_object(device, out)
    }
    GetPresentParameters(_this, out) {
        for (n, value) in (0..).zip(pc.video.parameters) {
            pc.cpu.memory.set(out + 4 * n, value);
        }
        OK
    }
}

functions! { QUERY, stdcall, pc:
    QueryInterface(this, id, out) { pc.query_interface(this, id, out) }
    AddRef(this) { pc.add_reference(this) }
    Release(this) { pc.release(this) }
    GetDevice(_this, out) {
        let device = pc.video.device;
        pc.write_object(device, out)
    }
    GetType(this) { pc.video.queries.get(&this).copied().unwrap_or(0) }
    GetDataSize(_this) { 4 }
    Issue(_this, _flags) { OK }
    GetData(_this, out, size, _flags) {
        // Everything is always done, and something could be seen
        if out != 0 && size != 0 {
            pc.cpu.memory.fill(out, size as usize, 0);
            pc.cpu.memory.set(out, 1u8);
        }
        OK
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertices() {
        // What GameMaker draws with: a place, a color, and coordinates of a texture
        let elements = elements_of(0x142);
        let kinds: Vec<_> = elements.iter().map(|element| (element.offset, element.kind, element.usage)).collect();
        assert_eq!(kinds, [(0, 2, 0), (12, 4, 10), (16, 1, 5)]);
    }

    #[test]
    fn formats() {
        let pixels = [0u8, 0, 0, 255, 255, 255, 255, 255, 255, 0, 0, 255];
        for format in [20, 21, 22, 23, 24, 25, 26, 32, 33] {
            let mut out = Vec::new();
            to_color(format, &from_color(format, &pixels), &mut out);
            assert_eq!(out, pixels, "{}", format);
        }
    }

    #[test]
    fn matrices() {
        let mut move_by = IDENTITY;
        move_by[12] = 3.0;
        let mut scale = IDENTITY;
        scale[0] = 2.0;
        assert_eq!(multiply(&move_by, &scale)[12], 6.0);
        assert_eq!(multiply(&scale, &move_by)[12], 3.0);
    }
}
