//! IWannaOpen: draws what a program on the small PC draws with Direct3D 9 (see minipc's graphics.rs), with OpenGL.
//!
//! Every picture is a texture of its own, with the top row first. Direct3D's settings are turned into OpenGL's before
//! each drawing, as far as they're different from what's set already, and what they say about colors and textures is
//! done by programs from programs.rs.
//!
//! To get the same pixels as Direct3D, two things have to be right. The middles of pixels are half a pixel further to
//! the right and down in OpenGL, so everything is moved there. And when an edge goes right through the middle of a
//! pixel, Direct3D fills it if it's a left or a top edge. OpenGL leaves that open, so this finds out what the graphics
//! card does. If it's something else, everything is moved by the finest steps that vertices can have.

use super::programs::{self, Key, Text, Way};
use crate::render::{
    opengl::{gl, native_gl, set_shader_source, shader_info_log, GLES, OPENGL_VERSION},
    placement, Scaling,
};
use gl::types::{GLenum, GLint, GLsizei, GLuint};
use minipc::graphics::{
    element, render, sampler, usage, Clear, Code, Constants, Draw, Element, Format, Graphics, Indices, Original,
    Primitive, Rectangle, State, Stream, Uniform, STAGES, TEXTURES,
};
use ramen::{connection::Connection, window::Window};
use std::{
    collections::{HashMap, HashSet},
    ffi::{CStr, CString},
    ptr,
    time::{Duration, Instant},
};

/// How far everything is moved if the graphics card doesn't fill the pixels right on an edge as Direct3D does, in
/// pixels to the right and down (see STUDIO_NUDGE in opengl.rs)
const MOVED: (f32, f32) = (-2.0 / 256.0, -1.0 / 256.0);
/// How far lines and points are moved. Right between two pixels, they're on the left or the upper one.
const MOVED_LINES: (f32, f32) = (-1.0 / 256.0, -1.0 / 256.0);


struct Picture {
    /// A texture, or a renderbuffer for depth
    name: GLuint,
    width: u32,
    height: u32,
    levels: u32,
    format: Format,
    /// Whether it can be drawn on. Others have red and blue the other way around, as Direct3D keeps them.
    target: bool,
}

/// A uniform with the numbers that it has now
struct Value {
    place: GLint,
    source: Source,
    set: Option<Vec<f32>>,
}

enum Source {
    /// One of `programs::VALUES`, and whether it's a matrix
    Own(&'static str, bool),
    /// Constants of a game's shaders, from this one on: OpenGL's type for it, and how many there are
    Constants { pixel: bool, first: usize, kind: GLenum, count: usize },
}

struct Program {
    name: GLuint,
    /// Where it takes the values of vertices from, and which ones (see `usage`)
    inputs: Vec<(GLuint, u8, u8)>,
    values: Vec<Value>,
    /// The textures that it uses
    textures: Vec<usize>,
}

/// A buffer that's filled from the start again once it's full
struct Ring {
    name: GLuint,
    kind: GLenum,
    size: usize,
    used: usize,
}

/// A small copy of a picture, on its way from the graphics card
struct Snapshot {
    texture: GLuint,
    frame: GLuint,
    buffer: GLuint,
    size: (GLint, GLint),
    waiting: bool,
}

/// What OpenGL has set
#[derive(Default)]
struct Set {
    switches: HashMap<GLenum, bool>,
    frame: Option<GLuint>,
    viewport: Option<([i32; 4], [f32; 2])>,
    scissor: Option<Rectangle>,
    blend: Option<[u32; 7]>,
    color_mask: Option<u32>,
    depth: Option<[u32; 2]>,
    stencil: Option<[u32; 8]>,
    cull: Option<u32>,
    bias: Option<[u32; 2]>,
    program: GLuint,
    textures: [Option<GLuint>; TEXTURES],
    /// What each sampler has, and how many levels its texture has
    samplers: [Option<([u32; 14], u32)>; TEXTURES],
    inputs: u32,
}

pub struct Renderer {
    imp: native_gl::PlatformImpl,
    gl: gl::Gl,
    pictures: HashMap<u32, Picture>,
    /// The framebuffers by the picture and its level that they draw on, and the one for depth
    frames: HashMap<(u32, u32, Option<u32>), GLuint>,
    shaders: HashMap<u32, Original>,
    /// The last shader for vertices. The next one for pixels belongs to it.
    last_shader: Option<u32>,
    programs: HashMap<Key, Option<Program>>,
    vertices: Ring,
    indices: Ring,
    /// What's put together for one of them
    data: Vec<u8>,
    samplers: Vec<GLuint>,
    set: Set,
    /// How far triangles are moved
    moved: (f32, f32),
    /// Whether what's around a texture can have a color (not in OpenGL ES before 3.2)
    has_border: bool,
    /// A framebuffer for getting at pictures that aren't drawn on
    other_frame: GLuint,
    snapshot: Option<Snapshot>,
    /// The picture that was shown last
    shown: Option<u32>,
    /// Whether pixels are smoothed if it's shown larger or smaller in the window than it is
    pub smooth: bool,
    window: (u32, u32),
    /// How long the app was paused since the last `take_paused`
    paused: Duration,
    /// What was written to the log already
    said: HashSet<String>,
    /// The graphics card
    card: String,
    errors: u32,
}

/// Direct3D's numbers for blending, comparing and what's done with stencils
fn blend_factor(number: u32) -> GLenum {
    match number {
        1 => gl::ZERO,
        3 => gl::SRC_COLOR,
        4 => gl::ONE_MINUS_SRC_COLOR,
        5 => gl::SRC_ALPHA,
        6 => gl::ONE_MINUS_SRC_ALPHA,
        7 => gl::DST_ALPHA,
        8 => gl::ONE_MINUS_DST_ALPHA,
        9 => gl::DST_COLOR,
        10 => gl::ONE_MINUS_DST_COLOR,
        11 => gl::SRC_ALPHA_SATURATE,
        14 => gl::CONSTANT_COLOR,
        15 => gl::ONE_MINUS_CONSTANT_COLOR,
        _ => gl::ONE,
    }
}

fn blend_operation(number: u32) -> GLenum {
    match number {
        2 => gl::FUNC_SUBTRACT,
        3 => gl::FUNC_REVERSE_SUBTRACT,
        4 => gl::MIN,
        5 => gl::MAX,
        _ => gl::FUNC_ADD,
    }
}

fn comparison(number: u32) -> GLenum {
    match number {
        1 => gl::NEVER,
        2 => gl::LESS,
        3 => gl::EQUAL,
        4 => gl::LEQUAL,
        5 => gl::GREATER,
        6 => gl::NOTEQUAL,
        7 => gl::GEQUAL,
        _ => gl::ALWAYS,
    }
}

fn stencil_operation(number: u32) -> GLenum {
    match number {
        2 => gl::ZERO,
        3 => gl::REPLACE,
        4 => gl::INCR,
        5 => gl::DECR,
        6 => gl::INVERT,
        7 => gl::INCR_WRAP,
        8 => gl::DECR_WRAP,
        _ => gl::KEEP,
    }
}

/// OpenGL's type for a value in vertices, how many there are, and whether whole numbers become 0 to 1
fn element_kind(kind: u8) -> (GLenum, GLint, bool) {
    match kind {
        element::FLOAT1 => (gl::FLOAT, 1, false),
        element::FLOAT2 => (gl::FLOAT, 2, false),
        element::FLOAT3 => (gl::FLOAT, 3, false),
        element::FLOAT4 => (gl::FLOAT, 4, false),
        element::UBYTE4 => (gl::UNSIGNED_BYTE, 4, false),
        element::COLOR | element::UBYTE4N => (gl::UNSIGNED_BYTE, 4, true),
        element::SHORT2 => (gl::SHORT, 2, false),
        element::SHORT4 => (gl::SHORT, 4, false),
        element::SHORT2N => (gl::SHORT, 2, true),
        element::SHORT4N => (gl::SHORT, 4, true),
        element::USHORT2N => (gl::UNSIGNED_SHORT, 2, true),
        element::USHORT4N => (gl::UNSIGNED_SHORT, 4, true),
        element::HALF2 => (gl::HALF_FLOAT, 2, false),
        _ => (gl::HALF_FLOAT, 4, false),
    }
}

fn swap_red_and_blue(pixels: &mut [u8]) {
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
}

/// The numbers of a constant of a game's shaders, in the order that OpenGL wants them
fn constants_of(constants: &Constants, pixel: bool, first: usize, kind: GLenum, count: usize) -> Vec<f32> {
    let rows = if pixel { &constants.pixel_floats[..] } else { &constants.vertex_floats[..] };
    let (height, width) = shape(kind);
    let mut values = Vec::with_capacity(count * height * width);
    for n in first..first + count * height {
        values.extend_from_slice(&rows.get(n).unwrap_or(&[0.0; 4])[..width]);
    }
    values
}

/// How many constants one value of OpenGL's type takes, and how many numbers there are in each one
fn shape(kind: GLenum) -> (usize, usize) {
    match kind {
        gl::FLOAT_VEC2 | gl::INT_VEC2 | gl::BOOL_VEC2 => (1, 2),
        gl::FLOAT_VEC3 | gl::INT_VEC3 | gl::BOOL_VEC3 => (1, 3),
        gl::FLOAT_VEC4 | gl::INT_VEC4 | gl::BOOL_VEC4 => (1, 4),
        gl::FLOAT_MAT2 => (2, 2),
        gl::FLOAT_MAT3 => (3, 3),
        gl::FLOAT_MAT4 => (4, 4),
        _ => (1, 1),
    }
}

/// The numbers of vertices for the same triangles one by one, each with its first vertex last. That's the one that
/// OpenGL ES takes the colors from if a triangle has the same color everywhere.
fn one_by_one(kind: Primitive, vertices: &[u32]) -> Vec<u32> {
    let count = vertices.len();
    let triangle = |n: usize| match kind {
        Primitive::Triangles => [3 * n + 1, 3 * n + 2, 3 * n],
        Primitive::TriangleStrip if n % 2 == 0 => [n + 1, n + 2, n],
        Primitive::TriangleStrip => [n + 2, n + 1, n],
        _ => [n + 2, 0, n + 1],
    };
    let triangles = if kind == Primitive::Triangles { count / 3 } else { count.saturating_sub(2) };
    (0..triangles).flat_map(triangle).map(|n| vertices[n]).collect()
}

impl Ring {
    fn new(gl: &gl::Gl, kind: GLenum) -> Self {
        let mut name = 0;
        unsafe { gl.GenBuffers(1, &mut name) };
        Self { name, kind, size: 0, used: 0 }
    }

    /// Puts data in it and says where. The buffer is bound then.
    unsafe fn put(&mut self, gl: &gl::Gl, data: &[u8]) -> usize {
        const SMALLEST: usize = 1 << 21;
        gl.BindBuffer(self.kind, self.name);
        let start = (self.used + 15) & !15;
        let start = if start + data.len() > self.size {
            // The graphics card may still use what's in there, so this gets a new one with the same name
            self.size = self.size.max(SMALLEST).max(2 * data.len());
            gl.BufferData(self.kind, self.size as _, ptr::null(), gl::STREAM_DRAW);
            0
        } else {
            start
        };
        self.used = start + data.len();
        if data.is_empty() {
            return start
        }
        let access = gl::MAP_WRITE_BIT | gl::MAP_INVALIDATE_RANGE_BIT | gl::MAP_UNSYNCHRONIZED_BIT;
        let memory = gl.MapBufferRange(self.kind, start as _, data.len() as _, access);
        if memory.is_null() {
            gl.BufferSubData(self.kind, start as _, data.len() as _, data.as_ptr().cast());
        } else {
            ptr::copy_nonoverlapping(data.as_ptr(), memory.cast(), data.len());
            gl.UnmapBuffer(self.kind);
        }
        start
    }
}

impl Renderer {
    pub fn new(connection: &Connection, window: &Window) -> Result<Self, String> {
        unsafe {
            let imp = native_gl::PlatformImpl::new(connection, window)?;
            let gl = gl::Gl::load_with(native_gl::PlatformImpl::get_function_loader()?);
            native_gl::PlatformImpl::clean_function_loader();
            let text = |name: GLenum| match gl.GetString(name) {
                text if text.is_null() => String::new(),
                text => CStr::from_ptr(text.cast()).to_string_lossy().into_owned(),
            };
            let (version, card) = (text(gl::VERSION), text(gl::RENDERER));
            let (mut major, mut minor) = (0, 0);
            gl.GetIntegerv(gl::MAJOR_VERSION, &mut major);
            gl.GetIntegerv(gl::MINOR_VERSION, &mut minor);
            let wanted = if GLES { (3, 0) } else { OPENGL_VERSION };
            if (major, minor) < wanted {
                return Err(format!("this needs OpenGL {}.{}, but there's only {}", wanted.0, wanted.1, version))
            }
            imp.set_swap_interval(0);

            let mut vertex_array = 0;
            gl.GenVertexArrays(1, &mut vertex_array);
            gl.BindVertexArray(vertex_array);
            let (vertices, indices) = (Ring::new(&gl, gl::ARRAY_BUFFER), Ring::new(&gl, gl::ELEMENT_ARRAY_BUFFER));
            let mut samplers = vec![0; TEXTURES];
            gl.GenSamplers(TEXTURES as _, samplers.as_mut_ptr());
            for (unit, sampler) in (0..).zip(&samplers) {
                gl.BindSampler(unit, *sampler);
            }
            let mut other_frame = 0;
            gl.GenFramebuffers(1, &mut other_frame);
            gl.Disable(gl::DITHER);
            if !GLES {
                gl.Enable(gl::PROGRAM_POINT_SIZE);
            }
            gl.PixelStorei(gl::PACK_ALIGNMENT, 1);
            gl.PixelStorei(gl::UNPACK_ALIGNMENT, 1);

            let mut renderer = Self {
                imp,
                gl,
                pictures: HashMap::new(),
                frames: HashMap::new(),
                shaders: HashMap::new(),
                last_shader: None,
                programs: HashMap::new(),
                vertices,
                indices,
                data: Vec::new(),
                samplers,
                set: Set::default(),
                moved: (0.0, 0.0),
                has_border: !GLES || (major, minor) >= (3, 2),
                other_frame,
                snapshot: None,
                shown: None,
                smooth: true,
                window: (0, 0),
                paused: Duration::ZERO,
                card,
                said: HashSet::new(),
                errors: 0,
            };
            if !renderer.fills_like_direct3d() {
                renderer.moved = MOVED;
            }
            eprintln!("drawing with {} on {}, everything is moved by {:?}", version, renderer.card, renderer.moved);
            match renderer.gl.GetError() {
                0 => Ok(renderer),
                error => Err(format!("OpenGL didn't start (error {:x})", error)),
            }
        }
    }

    /// Whether the graphics card fills a pixel whose middle is right on an edge if that's a left or a top one, and only
    /// then
    fn fills_like_direct3d(&mut self) -> bool {
        const TEST: u32 = u32::MAX;
        const SIZE: i32 = 8;
        self.create(TEST, SIZE as u32, SIZE as u32, 1, Format::Color, true);
        let mut state = State::new();
        state.target = (TEST, 0);
        state.viewport.width = SIZE;
        state.viewport.height = SIZE;
        state.render[render::LIGHTING] = 0;
        state.render[render::DEPTH_TEST] = 0;
        state.render[render::CULL_MODE] = 1;
        state.stages[0][1] = 1;
        state.layout = vec![Element { stream: 0, offset: 0, kind: element::FLOAT4, usage: usage::PLACE, index: 0 }];
        // The middles of pixels are at whole numbers
        let corners = [[2, 2], [6, 2], [2, 6], [6, 2], [6, 6], [2, 6]];
        let numbers = corners.iter().flat_map(|&[x, y]| [x as f32, y as f32, 0.0, 1.0]);
        let data: Vec<u8> = numbers.flat_map(f32::to_le_bytes).collect();
        let streams = vec![Stream { data: &data, stride: 16 }];
        self.draw(&state, &Draw { kind: Primitive::Triangles, count: 6, streams, indices: None });
        let pixels = self.read(TEST, 0, [0, 0, SIZE, SIZE]);
        self.remove(TEST);
        let filled = |x: usize, y: usize| pixels[4 * (8 * y + x)] > 127;
        (0..8).all(|y| (0..8).all(|x| filled(x, y) == ((2..6).contains(&x) && (2..6).contains(&y))))
    }

    /// Writes something to the log once
    fn say(&mut self, text: String) {
        if self.said.len() < 100 && !self.said.contains(&text) {
            eprintln!("small PC's graphics: {}", text);
            self.said.insert(text);
        }
    }

    unsafe fn switch(&mut self, what: GLenum, on: bool) {
        if self.set.switches.insert(what, on) != Some(on) {
            if on {
                self.gl.Enable(what);
            } else {
                self.gl.Disable(what);
            }
        }
    }

    unsafe fn use_frame(&mut self, frame: GLuint) {
        if self.set.frame != Some(frame) {
            self.gl.BindFramebuffer(gl::FRAMEBUFFER, frame);
            self.set.frame = Some(frame);
        }
    }

    /// Everything that's drawn goes to this picture from now on
    unsafe fn use_target(&mut self, target: (u32, u32), depth: Option<u32>) -> bool {
        let Some(picture) = self.pictures.get(&target.0) else { return false };
        let texture = picture.name;
        let depth = depth.filter(|depth| self.pictures.get(depth).map_or(false, |p| p.format == Format::Depth));
        let key = (target.0, target.1, depth);
        if let Some(&frame) = self.frames.get(&key) {
            self.use_frame(frame);
            return true
        }
        let mut frame = 0;
        self.gl.GenFramebuffers(1, &mut frame);
        self.use_frame(frame);
        self.gl.FramebufferTexture2D(
            gl::FRAMEBUFFER,
            gl::COLOR_ATTACHMENT0,
            gl::TEXTURE_2D,
            texture,
            target.1 as _,
        );
        if let Some(depth) = depth.and_then(|depth| self.pictures.get(&depth)) {
            self.gl.FramebufferRenderbuffer(
                gl::FRAMEBUFFER,
                gl::DEPTH_STENCIL_ATTACHMENT,
                gl::RENDERBUFFER,
                depth.name,
            );
        }
        let status = self.gl.CheckFramebufferStatus(gl::FRAMEBUFFER);
        self.frames.insert(key, frame);
        if status != gl::FRAMEBUFFER_COMPLETE {
            self.say(format!("can't draw on a picture ({:x})", status));
        }
        true
    }

    /// Makes a picture what's read from. Its framebuffer is bound for that then.
    unsafe fn read_from(&mut self, picture: u32, level: u32) -> bool {
        let Some(name) = self.pictures.get(&picture).filter(|p| p.format != Format::Depth).map(|p| p.name) else {
            return false
        };
        self.gl.BindFramebuffer(gl::READ_FRAMEBUFFER, self.other_frame);
        self.set.frame = None;
        self.gl.FramebufferTexture2D(gl::READ_FRAMEBUFFER, gl::COLOR_ATTACHMENT0, gl::TEXTURE_2D, name, level as _);
        true
    }

    unsafe fn use_texture(&mut self, unit: usize, name: GLuint) {
        if self.set.textures[unit] != Some(name) {
            self.gl.ActiveTexture(gl::TEXTURE0 + unit as GLenum);
            self.gl.BindTexture(gl::TEXTURE_2D, name);
            self.set.textures[unit] = Some(name);
        }
    }

    /// Sets how a texture is looked up
    unsafe fn use_sampler(&mut self, unit: usize, state: &State, levels: u32) {
        let values = &state.samplers[unit];
        if self.set.samplers[unit] == Some((*values, levels)) {
            return
        }
        self.set.samplers[unit] = Some((*values, levels));
        let object = self.samplers[unit];
        let wrap = |mode: u32| match mode {
            2 => gl::MIRRORED_REPEAT,
            4 if self.has_border => gl::CLAMP_TO_BORDER,
            3 | 4 | 5 => gl::CLAMP_TO_EDGE,
            _ => gl::REPEAT,
        };
        const POINT: u32 = 1;
        let smooth = |filter: usize| values[filter] > POINT;
        let magnify = if smooth(sampler::MAGNIFY) { gl::LINEAR } else { gl::NEAREST };
        let minify = match (smooth(sampler::MINIFY), if levels > 1 { values[sampler::LEVELS] } else { 0 }) {
            (true, 0) => gl::LINEAR,
            (false, 0) => gl::NEAREST,
            (true, 1) => gl::LINEAR_MIPMAP_NEAREST,
            (false, 1) => gl::NEAREST_MIPMAP_NEAREST,
            (true, _) => gl::LINEAR_MIPMAP_LINEAR,
            (false, _) => gl::NEAREST_MIPMAP_LINEAR,
        };
        for (what, value) in [
            (gl::TEXTURE_WRAP_S, wrap(values[sampler::WRAP_X])),
            (gl::TEXTURE_WRAP_T, wrap(values[sampler::WRAP_Y])),
            (gl::TEXTURE_MAG_FILTER, magnify),
            (gl::TEXTURE_MIN_FILTER, minify),
        ] {
            self.gl.SamplerParameteri(object, what, value as _);
        }
        self.gl.SamplerParameterf(object, gl::TEXTURE_MIN_LOD, values[sampler::FIRST_LEVEL].min(100) as f32);
        if self.has_border {
            let color = programs::split_color(values[sampler::BORDER_COLOR]);
            self.gl.SamplerParameterfv(object, gl::TEXTURE_BORDER_COLOR, color.as_ptr());
        }
    }

    /// Gives OpenGL everything that's set, apart from what programs do
    unsafe fn apply(&mut self, state: &State) {
        let view = &state.viewport;
        let wanted = ([view.x, view.y, view.width, view.height], [view.near, view.far]);
        if self.set.viewport != Some(wanted) {
            self.gl.Viewport(view.x, view.y, view.width, view.height);
            if self.gl.DepthRangef.is_loaded() {
                self.gl.DepthRangef(view.near, view.far);
            } else {
                self.gl.DepthRange(view.near.into(), view.far.into());
            }
            self.set.viewport = Some(wanted);
        }
        let setting = |n: usize| state.render[n];

        let scissor = state.is_on(render::SCISSOR_TEST);
        self.switch(gl::SCISSOR_TEST, scissor);
        if scissor {
            self.use_scissor(state.scissor);
        }

        let blend = state.is_on(render::BLEND);
        self.switch(gl::BLEND, blend);
        if blend {
            let color =
                [setting(render::SOURCE_BLEND), setting(render::TARGET_BLEND), setting(render::BLEND_OPERATION)];
            // Two old ways to say both at once
            let color = match color {
                [12, _, operation] => [5, 6, operation],
                [13, _, operation] => [6, 5, operation],
                color => color,
            };
            let alpha = if state.is_on(render::SEPARATE_ALPHA_BLEND) {
                [render::SOURCE_BLEND_ALPHA, render::TARGET_BLEND_ALPHA, render::BLEND_OPERATION_ALPHA].map(setting)
            } else {
                color
            };
            let factor = setting(render::BLEND_FACTOR);
            let wanted = [color[0], color[1], color[2], alpha[0], alpha[1], alpha[2], factor];
            if self.set.blend != Some(wanted) {
                self.set.blend = Some(wanted);
                self.gl.BlendFuncSeparate(
                    blend_factor(color[0]),
                    blend_factor(color[1]),
                    blend_factor(alpha[0]),
                    blend_factor(alpha[1]),
                );
                self.gl.BlendEquationSeparate(blend_operation(color[2]), blend_operation(alpha[2]));
                let [red, green, blue, alpha] = programs::split_color(factor);
                self.gl.BlendColor(red, green, blue, alpha);
            }
        }

        // The alpha of a solid picture always is 1
        let solid = self.pictures.get(&state.target.0).map_or(false, |picture| picture.format == Format::Solid);
        self.use_color_mask(if solid { setting(render::COLOR_WRITE) & 7 } else { setting(render::COLOR_WRITE) & 15 });

        let depth = state.depth.is_some() && state.is_on(render::DEPTH_TEST);
        self.switch(gl::DEPTH_TEST, depth);
        if depth {
            let wanted = [setting(render::DEPTH_FUNCTION), setting(render::DEPTH_WRITE)];
            if self.set.depth != Some(wanted) {
                self.gl.DepthFunc(comparison(wanted[0]));
                self.gl.DepthMask((wanted[1] != 0).into());
                self.set.depth = Some(wanted);
            }
        }

        let stencil = state.depth.is_some() && state.is_on(render::STENCIL_TEST);
        self.switch(gl::STENCIL_TEST, stencil);
        if stencil {
            let wanted = [
                render::STENCIL_FUNCTION,
                render::STENCIL_REFERENCE,
                render::STENCIL_MASK,
                render::STENCIL_WRITE_MASK,
                render::STENCIL_FAIL,
                render::STENCIL_DEPTH_FAIL,
                render::STENCIL_PASS,
                render::STENCIL_TEST,
            ]
            .map(setting);
            if self.set.stencil != Some(wanted) {
                let [function, reference, mask, write_mask, fail, depth_fail, pass, _] = wanted;
                self.gl.StencilFunc(comparison(function), reference as _, mask);
                self.gl.StencilMask(write_mask);
                self.gl.StencilOp(stencil_operation(fail), stencil_operation(depth_fail), stencil_operation(pass));
                self.set.stencil = Some(wanted);
            }
        }

        let cull = setting(render::CULL_MODE);
        self.switch(gl::CULL_FACE, matches!(cull, 2 | 3));
        if matches!(cull, 2 | 3) && self.set.cull != Some(cull) {
            // Everything is upside down for OpenGL, so what goes around clockwise there doesn't here
            const CLOCKWISE: u32 = 2;
            self.gl.FrontFace(gl::CCW);
            self.gl.CullFace(if cull == CLOCKWISE { gl::FRONT } else { gl::BACK });
            self.set.cull = Some(cull);
        }

        let bias = [setting(render::SLOPE_DEPTH_BIAS), setting(render::DEPTH_BIAS)];
        self.switch(gl::POLYGON_OFFSET_FILL, bias != [0, 0]);
        if bias != [0, 0] && self.set.bias != Some(bias) {
            let [slope, fixed] = bias.map(f32::from_bits);
            self.gl.PolygonOffset(slope, fixed * 16_777_215.0);
            self.set.bias = Some(bias);
        }
    }

    unsafe fn use_color_mask(&mut self, mask: u32) {
        if self.set.color_mask != Some(mask) {
            let on = |bit: u32| (mask >> bit & 1) as u8;
            self.gl.ColorMask(on(0), on(1), on(2), on(3));
            self.set.color_mask = Some(mask);
        }
    }

    unsafe fn use_scissor(&mut self, part: Rectangle) {
        if self.set.scissor != Some(part) {
            let [left, top, right, bottom] = part;
            self.gl.Scissor(left, top, (right - left).max(0), (bottom - top).max(0));
            self.set.scissor = Some(part);
        }
    }

    unsafe fn compile(&self, kind: GLenum, text: &str) -> Result<GLuint, String> {
        let shader = self.gl.CreateShader(kind);
        set_shader_source(&self.gl, shader, format!("{}\0", text).as_bytes());
        self.gl.CompileShader(shader);
        let mut done = 0;
        self.gl.GetShaderiv(shader, gl::COMPILE_STATUS, &mut done);
        if done == 0 {
            let error = shader_info_log(&self.gl, if kind == gl::VERTEX_SHADER { "vertex" } else { "pixel" }, shader);
            self.gl.DeleteShader(shader);
            return Err(error)
        }
        Ok(shader)
    }

    unsafe fn link(&mut self, text: &Text) -> Result<Program, String> {
        let vertex = self.compile(gl::VERTEX_SHADER, &text.vertex)?;
        let pixel = match self.compile(gl::FRAGMENT_SHADER, &text.pixel) {
            Ok(pixel) => pixel,
            Err(error) => {
                self.gl.DeleteShader(vertex);
                return Err(error)
            },
        };
        let gl = &self.gl;
        let name = gl.CreateProgram();
        gl.AttachShader(name, vertex);
        gl.AttachShader(name, pixel);
        gl.LinkProgram(name);
        gl.DeleteShader(vertex);
        gl.DeleteShader(pixel);
        let mut done = 0;
        gl.GetProgramiv(name, gl::LINK_STATUS, &mut done);
        if done == 0 {
            let mut error = vec![0u8; 4096];
            let mut length = 0;
            gl.GetProgramInfoLog(name, error.len() as _, &mut length, error.as_mut_ptr().cast());
            gl.DeleteProgram(name);
            return Err(String::from_utf8_lossy(&error[..length.max(0) as usize]).into_owned())
        }
        let inputs = text.inputs.iter().filter_map(|(input, what, index)| {
            let input = CString::new(input.as_str()).ok()?;
            let at = gl.GetAttribLocation(name, input.as_ptr());
            (at >= 0).then_some((at as GLuint, *what, *index))
        });
        let inputs = inputs.collect();
        let mut program = Program { name, inputs, values: Vec::new(), textures: Vec::new() };
        gl.UseProgram(name);
        self.set.program = name;
        let place = |uniform: &str| {
            CString::new(uniform).map_or(-1, |uniform| gl.GetUniformLocation(name, uniform.as_ptr()))
        };
        for &(own, matrix) in programs::VALUES {
            let at = place(own);
            if at >= 0 {
                program.values.push(Value { place: at, source: Source::Own(own, matrix), set: None });
            }
        }
        for unit in 0..STAGES {
            let at = place(&format!("texture{}", unit));
            if at >= 0 {
                gl.Uniform1i(at, unit as _);
                program.textures.push(unit);
            }
        }
        Ok(program)
    }

    /// Finds out where the uniforms of a game's own shaders are
    unsafe fn find_uniforms(&self, program: &mut Program, vertex: &Original, pixel: &Original) {
        let gl = &self.gl;
        let mut count = 0;
        gl.GetProgramiv(program.name, gl::ACTIVE_UNIFORMS, &mut count);
        for n in 0..count.max(0) as GLuint {
            let mut name = [0u8; 256];
            let (mut length, mut size, mut kind) = (0, 0, 0);
            gl.GetActiveUniform(
                program.name,
                n,
                name.len() as _,
                &mut length,
                &mut size,
                &mut kind,
                name.as_mut_ptr().cast(),
            );
            let full = String::from_utf8_lossy(&name[..length.max(0) as usize]).into_owned();
            let plain = full.strip_suffix("[0]").unwrap_or(&full);
            let Some((shader, uniform)) = [vertex, pixel].into_iter().find_map(|shader| {
                let is_it = |u: &&Uniform| programs::uniform_name(&u.name, shader.pixel) == plain;
                shader.uniforms.iter().find(is_it).map(|uniform| (shader, uniform))
            }) else {
                continue
            };
            let Ok(text) = CString::new(full.as_str()) else { continue };
            let place = gl.GetUniformLocation(program.name, text.as_ptr());
            if place < 0 {
                continue
            }
            const FOR_VERTICES: usize = 16;
            if uniform.sampler {
                let unit = uniform.register as usize + if shader.pixel { 0 } else { FOR_VERTICES };
                if unit < TEXTURES {
                    gl.Uniform1i(place, unit as _);
                    program.textures.push(unit);
                }
                continue
            }
            let source = Source::Constants {
                pixel: shader.pixel,
                first: uniform.register as usize,
                kind,
                count: size.max(1) as usize,
            };
            program.values.push(Value { place, source, set: None });
        }
    }

    /// Makes sure that there's a program for this, if there can be one
    fn prepare(&mut self, key: &Key) {
        if self.programs.contains_key(key) {
            return
        }
        let program = unsafe {
            match &key.way {
                Way::Fixed(fixed) => {
                    let text = programs::write_fixed(key, fixed, self.moved != (0.0, 0.0));
                    self.link(&text).map_err(|error| format!("{}\n{}\n{}", error, text.vertex, text.pixel))
                },
                Way::Shaders(vertex, pixel) => match (self.shaders.remove(vertex), self.shaders.remove(pixel)) {
                    (Some(first), Some(second)) => {
                        let write = |exact| programs::write_shaders(key, &first, &second, exact);
                        let result = self.link(&write(true)).or_else(|error| {
                            eprintln!("a shader doesn't work with exact functions: {}", error);
                            self.link(&write(false))
                        });
                        let result = result.map(|mut program| {
                            self.find_uniforms(&mut program, &first, &second);
                            program
                        });
                        self.shaders.extend([(*vertex, first), (*pixel, second)]);
                        result
                    },
                    (first, second) => {
                        self.shaders.extend(first.map(|shader| (*vertex, shader)));
                        self.shaders.extend(second.map(|shader| (*pixel, shader)));
                        Err("there's no text for a shader".into())
                    },
                },
            }
        };
        let program = program.map_err(|error| self.say(format!("a program doesn't work: {}", error))).ok();
        self.programs.insert(key.clone(), program);
    }

    /// Gives a program the numbers that have changed
    unsafe fn give_values(gl: &gl::Gl, program: &mut Program, state: &State, moved: (f32, f32)) {
        for value in &mut program.values {
            let numbers = match value.source {
                Source::Own(name, _) => programs::value(name, state, moved),
                Source::Constants { pixel, first, kind, count } => {
                    constants_of(&state.constants, pixel, first, kind, count)
                },
            };
            if value.set.as_ref() == Some(&numbers) {
                continue
            }
            let (place, count, data) = (value.place, numbers.len() as GLsizei, numbers.as_ptr());
            match value.source {
                Source::Own(_, true) => gl.UniformMatrix4fv(place, count / 16, gl::FALSE, data),
                Source::Own(..) => {
                    // (All of them are given as four numbers)
                    let mut numbers = numbers.clone();
                    numbers.resize((numbers.len() + 3) & !3, 0.0);
                    gl.Uniform4fv(place, numbers.len() as GLsizei / 4, numbers.as_ptr());
                },
                // Direct3D has the rows of matrices one after the other
                Source::Constants { kind, .. } => match kind {
                    gl::FLOAT => gl.Uniform1fv(place, count, data),
                    gl::FLOAT_VEC2 => gl.Uniform2fv(place, count / 2, data),
                    gl::FLOAT_VEC3 => gl.Uniform3fv(place, count / 3, data),
                    gl::FLOAT_VEC4 => gl.Uniform4fv(place, count / 4, data),
                    gl::FLOAT_MAT2 => gl.UniformMatrix2fv(place, count / 4, gl::TRUE, data),
                    gl::FLOAT_MAT3 => gl.UniformMatrix3fv(place, count / 9, gl::TRUE, data),
                    gl::FLOAT_MAT4 => gl.UniformMatrix4fv(place, count / 16, gl::TRUE, data),
                    _ => {
                        let is_switch = matches!(kind, gl::BOOL | gl::BOOL_VEC2 | gl::BOOL_VEC3 | gl::BOOL_VEC4);
                        let whole = |&x: &f32| if is_switch { i32::from(x != 0.0) } else { x as i32 };
                        let whole: Vec<i32> = numbers.iter().map(whole).collect();
                        match shape(kind).1 {
                            1 => gl.Uniform1iv(place, count, whole.as_ptr()),
                            2 => gl.Uniform2iv(place, count / 2, whole.as_ptr()),
                            3 => gl.Uniform3iv(place, count / 3, whole.as_ptr()),
                            _ => gl.Uniform4iv(place, count / 4, whole.as_ptr()),
                        }
                    },
                },
            }
            value.set = Some(numbers);
        }
    }

    /// Gives OpenGL the vertices, and says for each input of the program where its values are
    unsafe fn give_vertices(&mut self, inputs: &[(GLuint, u8, u8)], state: &State, draw: &Draw) {
        let mut starts = Vec::with_capacity(draw.streams.len());
        self.data.clear();
        for (n, stream) in draw.streams.iter().enumerate() {
            let start = (self.data.len() + 15) & !15;
            self.data.resize(start, 0);
            starts.push(start);
            if !state.layout.iter().any(|element| usize::from(element.stream) == n) {
                continue
            }
            self.data.extend_from_slice(stream.data);
            // Direct3D has blue before red
            let colors = state.layout.iter().filter(|e| usize::from(e.stream) == n && e.kind == element::COLOR);
            for color in colors {
                let vertices = self.data[start..].chunks_mut((stream.stride as usize).max(1));
                let vertices = vertices.take(if stream.stride == 0 { 0 } else { usize::MAX });
                let at = usize::from(color.offset);
                for vertex in vertices.filter(|vertex| vertex.len() >= at + 4) {
                    vertex.swap(at, at + 2);
                }
            }
        }
        let base = self.vertices.put(&self.gl, &self.data);
        let gl = &self.gl;
        let mut on = 0u32;
        for &(place, what, index) in inputs {
            let is_it = |e: &&Element| {
                let same = e.usage == what || what == usage::POSITION && e.usage == usage::PLACE;
                same && e.index == index
            };
            let found = state.layout.iter().find(is_it).and_then(|e| {
                let stream = draw.streams.get(usize::from(e.stream))?;
                (!stream.data.is_empty()).then_some((e, stream))
            });
            match found {
                Some((element, stream)) if stream.stride != 0 => {
                    let (kind, count, normalized) = element_kind(element.kind);
                    let at = base + starts[usize::from(element.stream)] + usize::from(element.offset);
                    let stride = stream.stride as GLsizei;
                    gl.VertexAttribPointer(place, count, kind, normalized.into(), stride, at as *const _);
                    on |= 1 << place;
                },
                Some((element, stream)) => {
                    // The same for all vertices
                    let [x, y, z, w] = one_value(stream.data, usize::from(element.offset), element.kind);
                    gl.VertexAttrib4f(place, x, y, z, w);
                },
                None if (what, index) == (usage::COLOR, 0) => gl.VertexAttrib4f(place, 1.0, 1.0, 1.0, 1.0),
                None => gl.VertexAttrib4f(place, 0.0, 0.0, 0.0, 1.0),
            }
        }
        let changed = on ^ self.set.inputs;
        for place in (0..32).filter(|place| changed >> place & 1 != 0) {
            if on >> place & 1 != 0 {
                gl.EnableVertexAttribArray(place);
            } else {
                gl.DisableVertexAttribArray(place);
            }
        }
        self.set.inputs = on;
    }

    /// The pixels of the picture that was shown last, from the top: its size, and red, green, blue and alpha
    pub fn shown(&mut self) -> Option<(u32, u32, Vec<u8>)> {
        let shown = self.shown?;
        let (width, height) = self.pictures.get(&shown).map(|picture| (picture.width, picture.height))?;
        let mut pixels = self.read(shown, 0, [0, 0, width as i32, height as i32]);
        swap_red_and_blue(&mut pixels);
        Some((width, height, pixels))
    }

    /// How long the app was paused since the last time
    pub fn take_paused(&mut self) -> Duration {
        std::mem::take(&mut self.paused)
    }

    pub fn describe(&self) -> String {
        format!(
            "{}, {} pictures, {} programs, moved by {:?}, {} errors",
            self.card,
            self.pictures.len(),
            self.programs.len(),
            self.moved,
            self.errors,
        )
    }

    /// The size of the window that pictures are shown in
    pub fn set_window(&mut self, width: u32, height: u32) {
        self.window = (width, height);
    }

    /// Where a picture of this size goes in the window: left, top, width and height. It fills the window as far as its
    /// aspect ratio allows, and on phones and tablets the player can zoom in.
    pub fn place(&self, width: u32, height: u32) -> (i32, i32, i32, i32) {
        let window = (self.window.0 as i32, self.window.1 as i32);
        let fitted = placement(window, (width as i32, height as i32), Scaling::Aspect(-1.0));
        if cfg!(target_os = "android") { crate::zoom::apply(fitted) } else { fitted }
    }

    /// Puts the picture that `read_from` has made ready in the window
    unsafe fn put_in_window(&mut self, width: u32, height: u32) {
        let (x, y, w, h) = self.place(width, height);
        // The window's rows count up from the bottom
        let y = self.window.1 as i32 - y - h;
        self.gl.BindFramebuffer(gl::DRAW_FRAMEBUFFER, 0);
        self.set.frame = None;
        self.use_color_mask(15);
        self.gl.ClearColor(0.0, 0.0, 0.0, 1.0);
        self.gl.Clear(gl::COLOR_BUFFER_BIT);
        self.gl.BlitFramebuffer(
            0,
            height as _,
            width as _,
            0,
            x,
            y,
            x + w,
            y + h,
            gl::COLOR_BUFFER_BIT,
            if self.smooth { gl::LINEAR } else { gl::NEAREST },
        );
    }

    /// Starts to copy the picture that was shown last for `take_snapshot`, not wider than this
    pub fn start_snapshot(&mut self, max_width: u32) {
        let Some(shown) = self.shown else { return };
        let Some(picture) = self.pictures.get(&shown) else { return };
        let (width, height) = (picture.width as GLint, picture.height as GLint);
        let small_width = width.min(max_width.max(1) as GLint);
        let size = (small_width, (height * small_width / width).max(1));
        unsafe {
            self.prepare_snapshot(size);
            if !self.read_from(shown, 0) {
                return
            }
            let Some(snapshot) = &mut self.snapshot else { return };
            self.set.switches.insert(gl::SCISSOR_TEST, false);
            self.gl.Disable(gl::SCISSOR_TEST);
            self.gl.BindFramebuffer(gl::DRAW_FRAMEBUFFER, snapshot.frame);
            self.gl.BlitFramebuffer(0, 0, width, height, 0, 0, size.0, size.1, gl::COLOR_BUFFER_BIT, gl::LINEAR);
            // Into a buffer on the graphics card's side, so that nothing has to wait for it
            self.gl.BindFramebuffer(gl::READ_FRAMEBUFFER, snapshot.frame);
            self.gl.BindBuffer(gl::PIXEL_PACK_BUFFER, snapshot.buffer);
            self.gl.ReadPixels(0, 0, size.0, size.1, gl::RGBA, gl::UNSIGNED_BYTE, ptr::null_mut());
            self.gl.BindBuffer(gl::PIXEL_PACK_BUFFER, 0);
            snapshot.waiting = true;
        }
    }

    unsafe fn prepare_snapshot(&mut self, size: (GLint, GLint)) {
        if self.snapshot.as_ref().map_or(false, |snapshot| snapshot.size == size) {
            return
        }
        if let Some(old) = self.snapshot.take() {
            self.gl.DeleteFramebuffers(1, &old.frame);
            self.gl.DeleteTextures(1, &old.texture);
            self.gl.DeleteBuffers(1, &old.buffer);
        }
        let texture = self.new_texture(size.0 as u32, size.1 as u32, 1, false);
        let (mut frame, mut buffer) = (0, 0);
        self.gl.GenFramebuffers(1, &mut frame);
        self.use_frame(frame);
        self.gl.FramebufferTexture2D(gl::FRAMEBUFFER, gl::COLOR_ATTACHMENT0, gl::TEXTURE_2D, texture, 0);
        self.gl.GenBuffers(1, &mut buffer);
        self.gl.BindBuffer(gl::PIXEL_PACK_BUFFER, buffer);
        self.gl.BufferData(gl::PIXEL_PACK_BUFFER, (size.0 * size.1 * 4) as _, ptr::null(), gl::STREAM_READ);
        self.gl.BindBuffer(gl::PIXEL_PACK_BUFFER, 0);
        self.snapshot = Some(Snapshot { texture, frame, buffer, size, waiting: false });
    }

    /// The last copy that `start_snapshot` started, once: its size, and red, green, blue and alpha from the top
    pub fn take_snapshot(&mut self) -> Option<(u32, u32, Box<[u8]>)> {
        let snapshot = self.snapshot.as_mut().filter(|snapshot| snapshot.waiting)?;
        snapshot.waiting = false;
        let (width, height) = snapshot.size;
        let length = (width * height * 4) as usize;
        unsafe {
            self.gl.BindBuffer(gl::PIXEL_PACK_BUFFER, snapshot.buffer);
            let data = self.gl.MapBufferRange(gl::PIXEL_PACK_BUFFER, 0, length as _, gl::MAP_READ_BIT);
            let pixels = (!data.is_null()).then(|| {
                let pixels = std::slice::from_raw_parts(data.cast::<u8>(), length).to_vec().into_boxed_slice();
                self.gl.UnmapBuffer(gl::PIXEL_PACK_BUFFER);
                pixels
            });
            self.gl.BindBuffer(gl::PIXEL_PACK_BUFFER, 0);
            Some((width as u32, height as u32, pixels?))
        }
    }

    /// Makes a texture with nothing in it. `swapped` ones give what's in them with red and blue the other way around.
    unsafe fn new_texture(&mut self, width: u32, height: u32, levels: u32, swapped: bool) -> GLuint {
        let mut name = 0;
        self.gl.GenTextures(1, &mut name);
        self.use_texture(0, name);
        self.gl.ActiveTexture(gl::TEXTURE0);
        self.gl.BindTexture(gl::TEXTURE_2D, name);
        for level in 0..levels {
            let (width, height) = ((width >> level).max(1), (height >> level).max(1));
            self.gl.TexImage2D(
                gl::TEXTURE_2D,
                level as _,
                gl::RGBA8 as _,
                width as _,
                height as _,
                0,
                gl::RGBA,
                gl::UNSIGNED_BYTE,
                ptr::null(),
            );
        }
        self.gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MAX_LEVEL, levels as GLint - 1);
        if swapped {
            self.gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_SWIZZLE_R, gl::BLUE as _);
            self.gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_SWIZZLE_B, gl::RED as _);
        }
        name
    }

    fn check_errors(&mut self) {
        // (Some drivers never stop to have one)
        for _ in 0..8 {
            let error = unsafe { self.gl.GetError() };
            if error == 0 {
                break
            }
            self.errors += 1;
            if self.errors <= 10 {
                eprintln!("small PC's graphics: OpenGL error {:x}", error);
            }
        }
    }
}

/// A value that's the same for all vertices
fn one_value(data: &[u8], offset: usize, kind: u8) -> [f32; 4] {
    let mut value = [0.0, 0.0, 0.0, 1.0];
    let (what, count, _) = element_kind(kind);
    match what {
        gl::FLOAT => {
            for (n, value) in value.iter_mut().enumerate().take(count as usize) {
                let Some(bytes) = data.get(offset + 4 * n..offset + 4 * n + 4) else { break };
                *value = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            }
        },
        gl::UNSIGNED_BYTE => {
            if let Some(bytes) = data.get(offset..offset + 4) {
                let scale = if kind == element::UBYTE4 { 1.0 } else { 255.0 };
                value = std::array::from_fn(|n| f32::from(bytes[n]) / scale);
                if kind == element::COLOR {
                    value.swap(0, 2);
                }
            }
        },
        _ => (),
    }
    value
}

impl Graphics for Renderer {
    fn create(&mut self, picture: u32, width: u32, height: u32, levels: u32, format: Format, target: bool) {
        self.remove(picture);
        let name = unsafe {
            if format == Format::Depth {
                let mut name = 0;
                self.gl.GenRenderbuffers(1, &mut name);
                self.gl.BindRenderbuffer(gl::RENDERBUFFER, name);
                self.gl.RenderbufferStorage(gl::RENDERBUFFER, gl::DEPTH24_STENCIL8, width as _, height as _);
                name
            } else {
                let name = self.new_texture(width, height, levels, !target);
                if format == Format::Solid {
                    self.gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_SWIZZLE_A, gl::ONE as _);
                }
                name
            }
        };
        self.pictures.insert(picture, Picture { name, width, height, levels, format, target });
        if target && format != Format::Depth {
            // Nothing's in it, instead of anything
            unsafe {
                if self.use_target((picture, 0), None) {
                    self.switch(gl::SCISSOR_TEST, false);
                    self.use_color_mask(15);
                    self.gl.ClearColor(0.0, 0.0, 0.0, if format == Format::Solid { 1.0 } else { 0.0 });
                    self.gl.Clear(gl::COLOR_BUFFER_BIT);
                }
            }
        }
        self.check_errors();
    }

    fn remove(&mut self, picture: u32) {
        let Some(old) = self.pictures.remove(&picture) else { return };
        unsafe {
            let uses = |key: &(u32, u32, Option<u32>)| key.0 == picture || key.2 == Some(picture);
            let gl = &self.gl;
            self.frames.retain(|key, frame| {
                let keep = !uses(key);
                if !keep {
                    gl.DeleteFramebuffers(1, frame);
                }
                keep
            });
            self.set.frame = None;
            if old.format == Format::Depth {
                gl.DeleteRenderbuffers(1, &old.name);
            } else {
                gl.DeleteTextures(1, &old.name);
                for texture in &mut self.set.textures {
                    // (Its number may come up again)
                    if *texture == Some(old.name) {
                        *texture = None;
                    }
                }
            }
        }
        if self.shown == Some(picture) {
            self.shown = None;
        }
    }

    fn write(&mut self, picture: u32, level: u32, part: Rectangle, pixels: &[u8]) {
        let Some(target) = self.pictures.get(&picture).filter(|p| p.format != Format::Depth) else { return };
        let (name, swap, solid) = (target.name, target.target, target.format == Format::Solid);
        let [left, top, right, bottom] = part;
        let (width, height) = (right - left, bottom - top);
        if width <= 0 || height <= 0 || pixels.len() < (width * height * 4) as usize {
            return
        }
        let mut changed = Vec::new();
        let pixels = if swap {
            changed.extend_from_slice(pixels);
            swap_red_and_blue(&mut changed);
            if solid {
                changed.iter_mut().skip(3).step_by(4).for_each(|alpha| *alpha = 255);
            }
            &changed[..]
        } else {
            pixels
        };
        unsafe {
            self.use_texture(0, name);
            self.gl.ActiveTexture(gl::TEXTURE0);
            self.gl.TexSubImage2D(
                gl::TEXTURE_2D,
                level as _,
                left,
                top,
                width,
                height,
                gl::RGBA,
                gl::UNSIGNED_BYTE,
                pixels.as_ptr().cast(),
            );
        }
        self.check_errors();
    }

    fn read(&mut self, picture: u32, level: u32, part: Rectangle) -> Vec<u8> {
        let [left, top, right, bottom] = part;
        let (width, height) = ((right - left).max(0), (bottom - top).max(0));
        let mut pixels = vec![0; (width * height * 4) as usize];
        let Some((swap, solid)) = self.pictures.get(&picture).map(|p| (p.target, p.format == Format::Solid)) else {
            return pixels
        };
        unsafe {
            if !pixels.is_empty() && self.read_from(picture, level) {
                let data = pixels.as_mut_ptr().cast();
                self.gl.ReadPixels(left, top, width, height, gl::RGBA, gl::UNSIGNED_BYTE, data);
            }
        }
        if swap {
            swap_red_and_blue(&mut pixels);
        }
        if solid {
            pixels.iter_mut().skip(3).step_by(4).for_each(|alpha| *alpha = 255);
        }
        self.check_errors();
        pixels
    }

    fn create_shader(&mut self, shader: u32, code: Code) {
        match code {
            Code::Original(original) => {
                self.shaders.insert(shader, original.clone());
                if !original.pixel {
                    self.last_shader = Some(shader);
                } else if let Some(vertex) = self.last_shader.take() {
                    // It takes a moment, so it's better now than in the middle of the game
                    self.prepare(&Key::usual(vertex, shader));
                }
            },
            Code::Compiled(_) => self.say("a shader is there only as Direct3D's code".into()),
        }
    }

    fn remove_shader(&mut self, shader: u32) {
        self.shaders.remove(&shader);
        let gl = &self.gl;
        self.programs.retain(|key, program| {
            let keep = !matches!(key.way, Way::Shaders(vertex, pixel) if vertex == shader || pixel == shader);
            if let (false, Some(program)) = (keep, program) {
                unsafe { gl.DeleteProgram(program.name) };
            }
            keep
        });
    }

    fn clear(&mut self, state: &State, clear: &Clear) {
        unsafe {
            if !self.use_target(state.target, state.depth) {
                return
            }
            let mut what = 0;
            if let Some(color) = clear.color {
                let [red, green, blue, alpha] = programs::split_color(color);
                let solid = self.pictures.get(&state.target.0).map_or(false, |p| p.format == Format::Solid);
                self.use_color_mask(15);
                self.gl.ClearColor(red, green, blue, if solid { 1.0 } else { alpha });
                what |= gl::COLOR_BUFFER_BIT;
            }
            if let Some(depth) = clear.depth.filter(|_| state.depth.is_some()) {
                self.gl.DepthMask(gl::TRUE);
                self.set.depth = None;
                if self.gl.ClearDepthf.is_loaded() {
                    self.gl.ClearDepthf(depth);
                } else {
                    self.gl.ClearDepth(depth.into());
                }
                what |= gl::DEPTH_BUFFER_BIT;
            }
            if let Some(stencil) = clear.stencil.filter(|_| state.depth.is_some()) {
                self.gl.StencilMask(u32::MAX);
                self.set.stencil = None;
                self.gl.ClearStencil(stencil as _);
                what |= gl::STENCIL_BUFFER_BIT;
            }
            let view = &state.viewport;
            let mut limit = [view.x, view.y, view.x + view.width, view.y + view.height];
            let cut = |a: Rectangle, b: Rectangle| [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])];
            if state.is_on(render::SCISSOR_TEST) {
                limit = cut(limit, state.scissor);
            }
            let size = self.pictures.get(&state.target.0).map(|p| [0, 0, p.width as i32, p.height as i32]);
            let all = clear.parts.is_empty() && size == Some(cut(limit, size.unwrap_or_default()));
            self.switch(gl::SCISSOR_TEST, !all);
            let whole = [limit];
            for part in if clear.parts.is_empty() { &whole[..] } else { clear.parts } {
                let part = cut(*part, limit);
                if part[0] < part[2] && part[1] < part[3] {
                    if !all {
                        self.use_scissor(part);
                    }
                    self.gl.Clear(what);
                }
            }
        }
    }

    fn draw(&mut self, state: &State, draw: &Draw) {
        let Some(key) = Key::new(state) else {
            self.say("something is drawn with only one shader".into());
            return
        };
        self.prepare(&key);
        let Some(Some(mut program)) = self.programs.remove(&key) else {
            self.programs.insert(key, None);
            return
        };
        unsafe {
            if self.use_target(state.target, state.depth) {
                self.apply(state);
                if self.set.program != program.name {
                    self.gl.UseProgram(program.name);
                    self.set.program = program.name;
                }
                let area =
                    matches!(draw.kind, Primitive::Triangles | Primitive::TriangleStrip | Primitive::TriangleFan);
                Self::give_values(&self.gl, &mut program, state, if area { self.moved } else { MOVED_LINES });
                for &unit in &program.textures {
                    let picture = state.textures[unit].and_then(|texture| self.pictures.get(&texture));
                    let (name, levels) = picture.map_or((0, 1), |picture| (picture.name, picture.levels));
                    self.use_texture(unit, name);
                    self.use_sampler(unit, state, levels);
                }
                self.give_vertices(&program.inputs, state, draw);
                self.draw_vertices(draw, area && matches!(&key.way, Way::Fixed(fixed) if fixed.is_flat()));
            }
        }
        self.programs.insert(key, Some(program));
    }

    fn stretch(&mut self, from: (u32, u32), from_part: Rectangle, to: (u32, u32), to_part: Rectangle, smooth: bool) {
        let (Some(source), Some(target)) = (self.pictures.get(&from.0), self.pictures.get(&to.0)) else { return };
        if source.target != target.target {
            // Red and blue are the other way around in one of them
            let size = [0, 0, from_part[2] - from_part[0], from_part[3] - from_part[1]];
            let pixels = self.read(from.0, from.1, from_part);
            const HELPER: u32 = u32::MAX - 1;
            let like_target = self.pictures.get(&to.0).map_or(true, |target| target.target);
            self.create(HELPER, size[2].max(1) as u32, size[3].max(1) as u32, 1, Format::Color, like_target);
            self.write(HELPER, 0, size, &pixels);
            self.stretch((HELPER, 0), size, to, to_part, smooth);
            self.remove(HELPER);
            return
        }
        unsafe {
            if !self.use_target(to, None) {
                return
            }
            let Some(&frame) = self.frames.get(&(to.0, to.1, None)) else { return };
            if !self.read_from(from.0, from.1) {
                return
            }
            self.gl.BindFramebuffer(gl::DRAW_FRAMEBUFFER, frame);
            self.set.frame = None;
            self.switch(gl::SCISSOR_TEST, false);
            self.use_color_mask(15);
            let [x0, y0, x1, y1] = from_part;
            let [left, top, right, bottom] = to_part;
            let same = (x1 - x0, y1 - y0) == (right - left, bottom - top);
            let filter = if smooth && !same { gl::LINEAR } else { gl::NEAREST };
            self.gl.BlitFramebuffer(x0, y0, x1, y1, left, top, right, bottom, gl::COLOR_BUFFER_BIT, filter);
        }
        self.check_errors();
    }

    fn present(&mut self, picture: u32) {
        let Some((width, height)) = self.pictures.get(&picture).map(|p| (p.width, p.height)) else { return };
        self.shown = Some(picture);
        if self.window.0 == 0 || self.window.1 == 0 {
            return
        }
        let before = Instant::now();
        unsafe {
            self.switch(gl::SCISSOR_TEST, false);
            if !self.read_from(picture, 0) {
                return
            }
            self.put_in_window(width, height);
            #[cfg(not(target_os = "android"))]
            self.imp.swap_buffers();
            // While the app is paused this waits. If the player zooms meanwhile, the picture is shown again in its new
            // place, and drawn once more to be shown when the game goes on.
            #[cfg(target_os = "android")]
            while !self.imp.swap_buffers() {
                self.put_in_window(width, height);
                self.imp.show_paused();
                self.put_in_window(width, height);
            }
        }
        // This takes a few milliseconds at most, unless it had to wait for the app to go on
        self.paused += Some(before.elapsed()).filter(|&time| time > Duration::from_millis(200)).unwrap_or_default();
        self.check_errors();
    }
}

impl Renderer {
    /// Draws the vertices that `give_vertices` has given
    unsafe fn draw_vertices(&mut self, draw: &Draw, flat: bool) {
        let mode = match draw.kind {
            Primitive::Points => gl::POINTS,
            Primitive::Lines => gl::LINES,
            Primitive::LineStrip => gl::LINE_STRIP,
            Primitive::Triangles => gl::TRIANGLES,
            Primitive::TriangleStrip => gl::TRIANGLE_STRIP,
            Primitive::TriangleFan => gl::TRIANGLE_FAN,
        };
        if flat {
            let vertices: Vec<u32> = match draw.indices {
                None => (0..draw.count).collect(),
                Some(Indices::Short(data)) => {
                    data.chunks_exact(2).map(|n| u16::from_le_bytes([n[0], n[1]]).into()).collect()
                },
                Some(Indices::Long(data)) => {
                    data.chunks_exact(4).map(|n| u32::from_le_bytes([n[0], n[1], n[2], n[3]])).collect()
                },
            };
            let vertices = one_by_one(draw.kind, &vertices);
            let data: Vec<u8> = vertices.iter().flat_map(|n| n.to_le_bytes()).collect();
            let at = self.indices.put(&self.gl, &data);
            self.gl.DrawElements(gl::TRIANGLES, vertices.len() as _, gl::UNSIGNED_INT, at as *const _);
            return
        }
        let (data, kind, size) = match draw.indices {
            None => {
                self.gl.DrawArrays(mode, 0, draw.count as _);
                return
            },
            Some(Indices::Short(data)) => (data, gl::UNSIGNED_SHORT, 2),
            Some(Indices::Long(data)) => (data, gl::UNSIGNED_INT, 4),
        };
        let at = self.indices.put(&self.gl, data);
        self.gl.DrawElements(mode, (draw.count as usize).min(data.len() / size) as _, kind, at as *const _);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn triangles_one_by_one() {
        let vertices = [10, 11, 12, 13, 14];
        assert_eq!(one_by_one(Primitive::Triangles, &vertices), [11, 12, 10]);
        assert_eq!(one_by_one(Primitive::TriangleStrip, &vertices), [11, 12, 10, 13, 12, 11, 13, 14, 12]);
        assert_eq!(one_by_one(Primitive::TriangleFan, &vertices), [12, 10, 11, 13, 10, 12, 14, 10, 13]);
    }

    #[test]
    fn constants_are_taken_apart() {
        let mut constants = State::new().constants;
        constants.pixel_floats[3] = [1.0, 2.0, 3.0, 4.0];
        constants.pixel_floats[4] = [5.0, 6.0, 7.0, 8.0];
        assert_eq!(constants_of(&constants, true, 3, gl::FLOAT_MAT2, 1), [1.0, 2.0, 5.0, 6.0]);
        assert_eq!(constants_of(&constants, true, 3, gl::FLOAT, 2), [1.0, 5.0]);
        assert_eq!(constants_of(&constants, true, 223, gl::FLOAT_VEC2, 2), [0.0; 4]);
    }
}
