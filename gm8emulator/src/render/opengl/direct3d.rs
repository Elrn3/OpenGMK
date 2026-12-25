//! IWannaOpen: the OpenGL side of GameMaker 8.2's Direct3D extensions (see render/direct3d.rs).
//!
//! Games with one of the extensions are drawn with programs of their own: vertex.glsl and fragment.glsl with GM82
//! defined, or the games' shaders in place of one or both of them. What the extension sets is kept in uniform buffers,
//! which stay as they are when the program changes, like Direct3D's registers do.
//!
//! Whatever changes how things look first has what's waiting to be drawn drawn (`flush_queue`), and is only given to
//! OpenGL right before the next drawing (`prepare`).

use super::{
    build_program,
    gl::{
        self,
        types::{GLenum, GLint, GLuint},
    },
    GLBool, RendererImpl,
};
use crate::render::{
    atlas::{AtlasRect, AtlasRef},
    d3d9_shader::{self, attribute_place, Semantic, Shader, Stage},
    direct3d::{
        BufferDraw, Cull, Direct3d, Fill, FogKind, FullLight, LightKind, Points, Registers, Sampler, SamplerTexture,
        PIXEL_SAMPLERS, VERTEX_SAMPLERS,
    },
    BlendType, Fog, PrimitiveType, RendererTrait,
};
use crate::types::Colour;
use std::{
    collections::HashMap,
    mem::{size_of, size_of_val},
    ptr,
    rc::Rc,
};

const STATE: &str = include_str!("../glsl/direct3d.glsl");
const VERTEX: &str = include_str!("../glsl/direct3d_vertex.glsl");
const PIXEL: &str = include_str!("../glsl/direct3d_pixel.glsl");
const OWN_VERTEX: &str = include_str!("../glsl/vertex.glsl");
const OWN_PIXEL: &str = include_str!("../glsl/fragment.glsl");

const SAMPLERS: usize = PIXEL_SAMPLERS + VERTEX_SAMPLERS;

/// The program for plain 2D drawing: what GameMaker does itself, without what that rarely needs (PLAIN in the shaders)
pub(super) unsafe fn plain_program(gl: &gl::Gl, gm82: bool, studio: bool) -> Result<GLuint, String> {
    let program = if gm82 {
        const DEFINED: &str = "#define GM82\n#define PLAIN\n";
        let vertex = source(DEFINED, &[STATE, VERTEX, OWN_VERTEX]);
        build_program(gl, &vertex, &source(DEFINED, &[STATE, PIXEL, OWN_PIXEL]))?
    } else {
        const DEFINED: &str = "#define PLAIN\n";
        build_program(gl, &source(DEFINED, &[OWN_VERTEX]), &source(DEFINED, &[OWN_PIXEL]))?
    };
    bind_blocks(gl, program);
    set_uniforms(gl, program, &[("tex", 0), ("studio", studio.into())]);
    Ok(program)
}

/// Tells a program where the buffers for its uniform blocks are
unsafe fn bind_blocks(gl: &gl::Gl, program: GLuint) {
    let blocks = ["RenderState", "Direct3d", "VertexRegisters", "PixelRegisters", "Samplers"];
    for (i, name) in blocks.into_iter().enumerate() {
        let block = gl.GetUniformBlockIndex(program, format!("{}\0", name).as_ptr().cast());
        if block != u32::MAX {
            gl.UniformBlockBinding(program, block, i as GLuint + 1);
        }
    }
}

/// Sets those of these uniforms that a program has, and goes back to the program that was in use
pub(super) unsafe fn set_uniforms(gl: &gl::Gl, program: GLuint, uniforms: &[(&str, GLint)]) {
    let mut before = 0;
    gl.GetIntegerv(gl::CURRENT_PROGRAM, &mut before);
    gl.UseProgram(program);
    for (name, value) in uniforms {
        let location = gl.GetUniformLocation(program, format!("{}\0", name).as_ptr().cast());
        if location >= 0 {
            gl.Uniform1i(location, *value);
        }
    }
    gl.UseProgram(before as GLuint);
}

/// Puts a program's source together. The version has to come first in it.
fn source(defined: &str, parts: &[&str]) -> String {
    const VERSION: &str = "#version 330 core";
    let mut text = format!("{}\n{}", VERSION, defined);
    for part in parts {
        text.push_str(part.strip_prefix(VERSION).unwrap_or(part));
        text.push('\n');
    }
    text
}

fn vertex_source(vertex: Option<&Shader>, pixel: Option<&Shader>) -> Result<String, String> {
    let wanted = pixel.map(Shader::wanted);
    Ok(match (vertex, wanted) {
        (Some(vertex), wanted) => {
            source("", &[STATE, VERTEX, &d3d9_shader::vertex_glsl(vertex, wanted.as_ref())?])
        },
        (None, Some(wanted)) => source("#define GM82\n#define FOR_PIXEL_SHADER\n", &[
            STATE,
            VERTEX,
            OWN_VERTEX,
            &d3d9_shader::fixed_vertex_glsl(&wanted),
        ]),
        (None, None) => source("#define GM82\n", &[STATE, VERTEX, OWN_VERTEX]),
    })
}

fn pixel_source(pixel: Option<&Shader>) -> Result<String, String> {
    Ok(match pixel {
        Some(pixel) => source("", &[STATE, PIXEL, &d3d9_shader::pixel_glsl(pixel)?]),
        None => source("#define GM82\n", &[STATE, PIXEL, OWN_PIXEL]),
    })
}

/// `ExtraLight` in direct3d.glsl
#[derive(Clone, Copy, PartialEq)]
#[repr(C)]
struct ExtraLight {
    direction: [f32; 4],
    specular: [f32; 4],
    attenuation: [f32; 4],
    cone: [f32; 4],
}

/// `Direct3d` in direct3d.glsl
#[derive(Clone, PartialEq)]
#[repr(C)]
struct Block {
    view: [f32; 16],
    clip_fix: [f32; 4],
    point_size: [f32; 4],
    point_scale: [f32; 4],
    extra_lights: [ExtraLight; 8],
    specular_power: f32,
    specular_enabled: GLBool,
    fog_mode: i32,
    range_fog: GLBool,
    alpha_function: i32,
    alpha_reference: f32,
    texture_mode: i32,
    bgra_inputs: i32,
    drawing_sprite_points: GLBool,
    padding: [u32; 3],
}

impl Default for Block {
    fn default() -> Self {
        Self {
            view: [0.0; 16],
            clip_fix: [0.0, 0.0, 1.0, 0.0],
            point_size: [1.0, 1.0, 64.0, 1.0],
            point_scale: [1.0, 0.0, 0.0, 0.0],
            extra_lights: [ExtraLight {
                direction: [0.0; 4],
                specular: [0.0; 4],
                attenuation: [0.0; 4],
                cone: [0.0; 4],
            }; 8],
            specular_power: 0.0,
            specular_enabled: GLBool::False,
            fog_mode: 1,
            range_fog: GLBool::False,
            alpha_function: 0,
            alpha_reference: 0.0,
            texture_mode: 0,
            bgra_inputs: 0,
            drawing_sprite_points: GLBool::False,
            padding: [0; 3],
        }
    }
}

pub(super) struct State {
    block: Block,
    block_changed: bool,
    /// The uniform buffers: `Direct3d`, `VertexRegisters`, `PixelRegisters` and `Samplers`
    uniform_buffers: [GLuint; 4],

    shaders: [Option<(usize, Rc<Shader>)>; 2],
    shaders_changed: bool,
    /// The program for each pair of shaders, or None if OpenGL won't have it
    programs: HashMap<[Option<usize>; 2], Option<GLuint>>,
    /// `VertexRegisters` and `PixelRegisters` as they are in memory: float4 ones, 16 int4 ones and 16 bool ones
    registers: [Vec<[u32; 4]>; 2],
    registers_changed: [bool; 2],
    samplers: [Sampler; SAMPLERS],
    samplers_changed: bool,
    /// The program for the current shaders, if any is set
    pub(super) program: Option<GLuint>,
    /// What the first sampler's `mode` is now: it depends on what's drawn
    first_mode: [i32; 4],
    /// OpenGL's sampler objects, by addressing and whether they blend
    sampler_objects: HashMap<([u8; 2], bool), GLuint>,

    fill: Fill,
    fog_kind: FogKind,
    points: Points,
    /// The depths of the nearest and farthest things, and what's added to all depths
    depth_range: (f32, f32),
    depth_bias: f32,
    alpha_blend: Option<(BlendType, BlendType)>,

    /// A framebuffer that has another surface's depth buffer, and its own one
    borrowed_depth: Option<(GLuint, GLuint)>,
    /// The framebuffer that has extra surfaces
    extra_targets: Option<(GLuint, [GLuint; 3])>,

    /// The renderer's own vertex array and buffer, and the vertex array for `draw_buffers`
    main_array: GLuint,
    main_buffer: GLuint,
    array: GLuint,
    buffer_sizes: HashMap<GLuint, usize>,
}

/// Where the float registers end
fn float_registers(stage: Stage) -> usize {
    match stage {
        Stage::Vertex => 256,
        Stage::Pixel => 224,
    }
}

fn put<T: PartialEq>(slot: &mut T, value: T, changed: &mut bool) {
    if *slot != value {
        *slot = value;
        *changed = true;
    }
}

/// How OpenGL calls an addressing it knows too
fn wrap_mode(address: u8) -> Option<GLenum> {
    match address {
        1 => Some(gl::REPEAT),
        2 => Some(gl::MIRRORED_REPEAT),
        3 => Some(gl::CLAMP_TO_EDGE),
        _ => None,
    }
}

fn depth_function(function: u8) -> GLenum {
    match function {
        1 => gl::NEVER,
        2 => gl::LESS,
        3 => gl::EQUAL,
        5 => gl::GREATER,
        6 => gl::NOTEQUAL,
        7 => gl::GEQUAL,
        8 => gl::ALWAYS,
        _ => gl::LEQUAL,
    }
}

impl State {
    fn depths_changed(&mut self) {
        let (nearest, farthest) = self.depth_range;
        self.block.clip_fix[2] = farthest - nearest;
        self.block.clip_fix[3] = nearest + self.depth_bias;
        self.block_changed = true;
    }

    unsafe fn new(gl: &gl::Gl) -> Self {
        let (mut main_array, mut main_buffer, mut array) = (0, 0, 0);
        gl.GetIntegerv(gl::VERTEX_ARRAY_BINDING, &mut main_array);
        gl.GetIntegerv(gl::ARRAY_BUFFER_BINDING, &mut main_buffer);
        gl.GenVertexArrays(1, &mut array);
        let mut uniform_buffers = [0; 4];
        gl.GenBuffers(4, uniform_buffers.as_mut_ptr());
        for (i, buffer) in uniform_buffers.into_iter().enumerate() {
            gl.BindBufferBase(gl::UNIFORM_BUFFER, i as GLuint + 2, buffer);
        }
        let registers = |stage| {
            let floats = float_registers(stage);
            vec![[0; 4]; floats + 32]
        };
        Self {
            block: Block::default(),
            block_changed: true,
            uniform_buffers,
            shaders: [None, None],
            shaders_changed: false,
            programs: HashMap::new(),
            registers: [registers(Stage::Vertex), registers(Stage::Pixel)],
            registers_changed: [true; 2],
            samplers: Default::default(),
            samplers_changed: true,
            program: None,
            first_mode: [0; 4],
            sampler_objects: HashMap::new(),
            fill: Fill::Solid,
            fog_kind: FogKind::Pixel,
            points: Points::default(),
            depth_range: (0.0, 1.0),
            depth_bias: 0.0,
            alpha_blend: None,
            borrowed_depth: None,
            extra_targets: None,
            main_array: main_array as GLuint,
            main_buffer: main_buffer as GLuint,
            array,
            buffer_sizes: HashMap::new(),
        }
    }

    unsafe fn upload<T>(&self, gl: &gl::Gl, which: usize, data: &[T]) {
        gl.BindBuffer(gl::UNIFORM_BUFFER, self.uniform_buffers[which]);
        gl.BufferData(gl::UNIFORM_BUFFER, size_of_val(data) as _, data.as_ptr().cast(), gl::STREAM_DRAW);
    }

    /// A sampler object for this addressing. Only textures without smaller versions are used with them.
    unsafe fn sampler_object(&mut self, gl: &gl::Gl, address: [u8; 2], linear: bool) -> GLuint {
        *self.sampler_objects.entry((address, linear)).or_insert_with(|| {
            let mut object = 0;
            gl.GenSamplers(1, &mut object);
            let filter = if linear { gl::LINEAR } else { gl::NEAREST } as GLint;
            gl.SamplerParameteri(object, gl::TEXTURE_MIN_FILTER, filter);
            gl.SamplerParameteri(object, gl::TEXTURE_MAG_FILTER, filter);
            for (axis, address) in [gl::TEXTURE_WRAP_S, gl::TEXTURE_WRAP_T].into_iter().zip(address) {
                gl.SamplerParameteri(object, axis, wrap_mode(address).unwrap_or(gl::CLAMP_TO_EDGE) as GLint);
            }
            object
        })
    }

    /// Whether nothing is set that PLAIN's shaders leave out
    pub(super) fn is_plain(&self) -> bool {
        self.block.alpha_function == 0
            && self.block.texture_mode == 0
            && self.block.drawing_sprite_points == GLBool::False
    }

    /// The program for the current shaders. One that OpenGL can't use is replaced by GameMaker's own way of drawing.
    unsafe fn link_program(&mut self, renderer: &RendererImpl) -> Option<GLuint> {
        let [vertex, pixel] = [&self.shaders[0], &self.shaders[1]];
        let key = [vertex.as_ref().map(|s| s.0), pixel.as_ref().map(|s| s.0)];
        if key == [None, None] {
            return None
        }
        if let Some(program) = self.programs.get(&key) {
            return *program
        }
        let program = link(renderer, vertex.as_ref().map(|s| &*s.1), pixel.as_ref().map(|s| &*s.1));
        if let Err(e) = &program {
            eprintln!("a shader of the game can't be used: {}", e);
        }
        let program = program.ok();
        self.programs.insert(key, program);
        program
    }

    /// Gives OpenGL everything that's changed since the last drawing
    unsafe fn prepare(&mut self, renderer: &RendererImpl, atlas_id: u32, points: bool) {
        let gl = &renderer.gl;
        if self.shaders_changed {
            self.shaders_changed = false;
            self.program = self.link_program(renderer);
            if self.shaders[1].is_none() {
                // The texture's own settings count again
                gl.BindSampler(0, 0);
                self.first_mode = [0; 4];
            }
            // Which of them are used may have changed
            self.samplers_changed = true;
        }

        let state = &renderer.queue_render_state;
        let [_, _, width, height] = renderer.viewport;
        let (block, changed) = (&mut self.block, &mut self.block_changed);
        put(&mut block.view, state.view_matrix, changed);
        put(&mut block.clip_fix[0], 1.0 / width.max(1) as f32, changed);
        put(&mut block.clip_fix[1], 1.0 / height.max(1) as f32, changed);
        put(&mut block.point_size[3], height as f32, changed);
        put(&mut block.drawing_sprite_points, (points && self.points.sprite).into(), changed);
        // Direct3D's fog goes by the distance as soon as things get smaller with it
        let proj = &state.proj_matrix;
        let by_distance = [proj[3], proj[7], proj[11]] != [0.0; 3];
        let mode = match self.fog_kind {
            FogKind::Pixel => if by_distance { 3 } else { 1 },
            FogKind::Vertex | FogKind::Range => 2,
        };
        put(&mut block.fog_mode, mode, changed);
        put(&mut block.range_fog, (self.fog_kind == FogKind::Range).into(), changed);
        if self.block_changed {
            self.block_changed = false;
            self.upload(gl, 0, std::slice::from_ref(&self.block));
        }

        if self.shaders.iter().all(Option::is_none) {
            return
        }
        for i in 0..2 {
            if self.registers_changed[i] && self.shaders[i].is_some() {
                self.registers_changed[i] = false;
                self.upload(gl, i + 1, &self.registers[i]);
            }
        }
        let own_texture = |rect: &AtlasRect| rect.atlas_id as usize >= renderer.atlas_packers.len();
        if self.shaders[1].is_some() {
            // The first texture is the one that's being drawn
            let Sampler { address, linear, .. } = self.samplers[0];
            let native = atlas_id as usize >= renderer.atlas_packers.len()
                && address.iter().all(|&a| wrap_mode(a).is_some());
            let mode = [address[0].into(), address[1].into(), linear.into(), native.into()];
            if self.first_mode != mode {
                self.first_mode = mode;
                self.samplers_changed = true;
            }
        }
        if !self.samplers_changed {
            return
        }
        self.samplers_changed = false;
        let used = |stage: usize| self.shaders[stage].as_ref().map_or(0, |s| s.1.samplers);
        let used = (used(1) & 0xFF) | (used(0) & 0xF) << PIXEL_SAMPLERS;
        // Places, modes and borders for pixel shaders, then the same for vertex shaders
        let mut data = [[0u32; 4]; SAMPLERS * 3];
        for i in 0..SAMPLERS {
            if used & (1 << i) == 0 {
                continue
            }
            let sampler = self.samplers[i];
            let (first, count, n) =
                if i < PIXEL_SAMPLERS { (0, PIXEL_SAMPLERS, i) } else { (PIXEL_SAMPLERS * 3, VERTEX_SAMPLERS, i - PIXEL_SAMPLERS) };
            data[first + count * 2 + n] = sampler.border.map(f32::to_bits);
            let mode = &mut data[first + count + n];
            if i == 0 {
                *mode = self.first_mode.map(|x| x as u32);
                let object = if self.first_mode[3] != 0 {
                    self.sampler_object(gl, sampler.address, sampler.linear)
                } else {
                    self.sampler_object(gl, [3, 3], true)
                };
                gl.BindSampler(0, object);
                continue
            }
            let rect = match sampler.texture {
                SamplerTexture::None => None,
                SamplerTexture::White => Some(renderer.white_pixel),
                SamplerTexture::Texture(texture) => renderer.get_rect(texture).copied(),
            };
            let texture =
                rect.and_then(|rect| renderer.texture_ids.get(rect.atlas_id as usize).copied().flatten());
            let native = rect.map_or(false, |rect| own_texture(&rect))
                && sampler.address.iter().all(|&a| wrap_mode(a).is_some());
            *mode = [
                sampler.address[0].into(),
                sampler.address[1].into(),
                sampler.linear.into(),
                (native && texture.is_some()).into(),
            ];
            if let (Some(rect), Some(_)) = (rect, texture) {
                data[first + n] = <[f32; 4]>::from(rect).map(f32::to_bits);
            }
            let object = if native {
                self.sampler_object(gl, sampler.address, sampler.linear)
            } else {
                self.sampler_object(gl, [3, 3], true)
            };
            gl.ActiveTexture(gl::TEXTURE0 + i as GLuint);
            gl.BindTexture(gl::TEXTURE_2D, texture.unwrap_or(0));
            gl.BindSampler(i as GLuint, object);
        }
        gl.ActiveTexture(gl::TEXTURE0);
        self.upload(gl, 3, &data);
    }

    /// Gives a framebuffer its own depth buffer back, and nothing but its own surface to draw to
    unsafe fn release_target(&mut self, gl: &gl::Gl) {
        if self.borrowed_depth.is_none() && self.extra_targets.is_none() {
            return
        }
        let mut before = 0;
        gl.GetIntegerv(gl::DRAW_FRAMEBUFFER_BINDING, &mut before);
        if let Some((framebuffer, depth)) = self.borrowed_depth.take() {
            gl.BindFramebuffer(gl::DRAW_FRAMEBUFFER, framebuffer);
            gl.FramebufferTexture2D(gl::DRAW_FRAMEBUFFER, gl::DEPTH_ATTACHMENT, gl::TEXTURE_2D, depth, 0);
        }
        if let Some((framebuffer, _)) = self.extra_targets.take() {
            gl.BindFramebuffer(gl::DRAW_FRAMEBUFFER, framebuffer);
            gl.DrawBuffers(1, &gl::COLOR_ATTACHMENT0);
            for i in 1..4 {
                gl.FramebufferTexture2D(gl::DRAW_FRAMEBUFFER, gl::COLOR_ATTACHMENT0 + i, gl::TEXTURE_2D, 0, 0);
            }
        }
        gl.BindFramebuffer(gl::DRAW_FRAMEBUFFER, before as GLuint);
    }
}

/// Makes a program out of a game's shaders, with GameMaker's own way in place of a missing one
unsafe fn link(renderer: &RendererImpl, vertex: Option<&Shader>, pixel: Option<&Shader>) -> Result<GLuint, String> {
    let gl = &renderer.gl;
    let program = build_program(gl, &vertex_source(vertex, pixel)?, &pixel_source(pixel)?)?;
    bind_blocks(gl, program);
    let mut normalize = 0;
    gl.GetUniformiv(renderer.program, renderer.loc_gm81_normalize, &mut normalize);
    set_uniforms(gl, program, &[("gm81_normalize", normalize), ("tex", 0)]);
    let samplers = (0..PIXEL_SAMPLERS).map(|i| (format!("ps{}", i), i as GLint));
    let samplers = samplers.chain((0..VERTEX_SAMPLERS).map(|i| (format!("vs{}", i), (PIXEL_SAMPLERS + i) as GLint)));
    let samplers = samplers.collect::<Vec<_>>();
    set_uniforms(gl, program, &samplers.iter().map(|(name, i)| (&name[..], *i)).collect::<Vec<_>>());
    match gl.GetError() {
        0 => Ok(program),
        e => {
            gl.DeleteProgram(program);
            Err(format!("OpenGL error {} while setting up the shader", e))
        },
    }
}

impl RendererImpl {
    /// Has what's waiting drawn before the extension changes something, and gives its state
    fn change(&mut self) -> Option<&mut State> {
        if self.direct3d.is_some() {
            self.flush_queue();
        }
        self.direct3d.as_deref_mut()
    }

    /// Called right before each drawing, with the texture that's drawn
    pub(super) fn prepare_direct3d(&mut self, atlas_id: u32, points: bool) {
        // Taken out for a moment, as it needs the rest of the renderer
        if let Some(mut state) = self.direct3d.take() {
            unsafe {
                state.prepare(self, atlas_id, points);
            }
            self.direct3d = Some(state);
        }
    }

    /// How triangles are filled, if they aren't
    pub(super) fn unusual_fill(&self) -> Option<Fill> {
        self.direct3d.as_ref().map(|d| d.fill).filter(|&fill| fill != Fill::Solid)
    }

    pub(super) fn separate_alpha_blend(&self) -> Option<(BlendType, BlendType)> {
        self.direct3d.as_ref().and_then(|d| d.alpha_blend)
    }

    /// Called when GameMaker sets the first texture's addressing or blending, which are Direct3D's states as well
    pub(super) fn first_sampler_changed(&mut self, address: Option<[u8; 2]>, linear: Option<bool>) {
        let Some(state) = self.direct3d.as_deref() else { return };
        let mut sampler = state.samplers[0];
        sampler.address = address.unwrap_or(sampler.address);
        sampler.linear = linear.unwrap_or(sampler.linear);
        if sampler != state.samplers[0] {
            self.flush_queue();
            if let Some(state) = self.direct3d.as_deref_mut() {
                state.samplers[0] = sampler;
                state.samplers_changed = true;
            }
        }
    }

    /// Called when GameMaker defines a light of its own
    pub(super) fn own_light_set(&mut self, id: usize) {
        if self.direct3d.as_ref().map_or(false, |d| d.block.extra_lights[id].direction[3] != 0.0) {
            if let Some(state) = self.change() {
                state.block.extra_lights[id].direction[3] = 0.0;
                state.block_changed = true;
            }
        }
    }

    /// Called when GameMaker sets its fog, which goes by pixels
    pub(super) fn own_fog_set(&mut self) {
        if self.direct3d.as_ref().map_or(false, |d| d.fog_kind != FogKind::Pixel) {
            if let Some(state) = self.change() {
                state.fog_kind = FogKind::Pixel;
            }
        }
    }

    /// Called when GameMaker turns culling on or off
    pub(super) fn own_culling_set(&mut self) {
        if self.direct3d.is_some() {
            self.flush_queue();
            unsafe {
                self.gl.CullFace(gl::BACK);
            }
        }
    }

    /// Called before the target changes, or a surface is deleted
    pub(super) fn release_target(&mut self) {
        let RendererImpl { gl, direct3d, .. } = self;
        if let Some(state) = direct3d {
            unsafe {
                state.release_target(gl);
            }
            // A sampler may have the surface that's gone
            state.samplers_changed = true;
        }
    }

    fn draw_framebuffer(&self) -> GLuint {
        let mut framebuffer = 0;
        unsafe {
            self.gl.GetIntegerv(gl::DRAW_FRAMEBUFFER_BINDING, &mut framebuffer);
        }
        framebuffer as GLuint
    }
}

impl Direct3d for RendererImpl {
    fn start(&mut self) -> Result<(), String> {
        if self.direct3d.is_some() {
            return Ok(())
        }
        self.flush_queue();
        unsafe {
            // What's used from now on when a game has no shader of its own set
            let program = link(self, None, None)?;
            let plain = plain_program(&self.gl, true, self.studio)?;
            self.gl.UseProgram(program);
            self.current_program.set(program);
            self.gl.DeleteProgram(self.program);
            self.gl.DeleteProgram(self.plain_program);
            self.program = program;
            self.plain_program = plain;
            self.loc_gm81_normalize =
                self.gl.GetUniformLocation(program, b"gm81_normalize\0".as_ptr().cast());
            self.loc_tex = self.gl.GetUniformLocation(program, b"tex\0".as_ptr().cast());
            let mut state = Box::new(State::new(&self.gl));
            for i in 0..2 {
                state.upload(&self.gl, i + 1, &state.registers[i]);
            }
            state.upload(&self.gl, 3, &[[0u32; 4]; SAMPLERS * 3]);
            state.samplers[0].linear = self.next_render_state.interpolate_pixels.into();
            #[cfg(not(target_os = "android"))]
            self.gl.Enable(gl::PROGRAM_POINT_SIZE);
            assert_eq!(self.gl.GetError(), 0);
            self.direct3d = Some(state);
        }
        Ok(())
    }

    fn reset_states(&mut self) {
        self.set_depth_range(0.0, 1.0);
        self.set_depth_bias(0.0);
        self.set_depth_function(4);
        self.set_fill_mode(Fill::Solid);
        self.set_alpha_test(None);
        self.set_alpha_blend(None);
        self.set_fog_kind(FogKind::Pixel);
        self.set_points(Points::default());
        self.set_texture_mode(0);
        if let Some(state) = self.change() {
            state.block.specular_enabled = GLBool::False;
            state.block_changed = true;
        }
        self.set_colour_mask([true; 4]);
    }

    fn set_region(&mut self, size: Option<(u32, u32)>) {
        self.region = size;
    }

    fn framebuffer_size(&self) -> (u32, u32) {
        let (width, height) = unsafe {
            self.gl.BindTexture(gl::TEXTURE_2D, self.framebuffer.texture);
            self.bound_texture_size(self.framebuffer.texture)
        };
        (width.max(0) as u32, height.max(0) as u32)
    }

    fn target_size(&self) -> (u32, u32) {
        match self.target.and_then(|target| self.get_rect(target)) {
            Some(rect) => (rect.w.max(0) as u32, rect.h.max(0) as u32),
            None => self.framebuffer_size(),
        }
    }

    fn viewport(&self) -> [i32; 4] {
        self.viewport
    }

    fn set_viewport(&mut self, viewport: [i32; 4]) {
        let [x, y, w, h] = viewport;
        let (width, height) = self.target_size();
        // Direct3D refuses what isn't inside the target
        let fits = |at: i32, size: i32, limit: u32| {
            at >= 0 && size > 0 && i64::from(at) + i64::from(size) <= i64::from(limit)
        };
        if !fits(x, w, width) || !fits(y, h, height) || viewport == self.viewport {
            return
        }
        self.flush_queue();
        unsafe {
            self.gl.Viewport(x, y, w, h);
            self.gl.Scissor(x, y, w, h);
            assert_eq!(self.gl.GetError(), 0);
        }
        self.viewport = viewport;
        self.matrix_outdated = true;
        self.render_state_updated = true;
    }

    fn matrices(&self) -> ([f32; 16], [f32; 16]) {
        (self.next_render_state.view_matrix, self.next_render_state.proj_matrix)
    }

    fn set_depth_range(&mut self, nearest: f32, farthest: f32) {
        if let Some(state) = self.change() {
            state.depth_range = (nearest, farthest);
            state.depths_changed();
        }
    }

    fn set_depth_bias(&mut self, bias: f32) {
        if let Some(state) = self.change() {
            state.depth_bias = bias;
            state.depths_changed();
        }
    }

    fn set_depth_function(&mut self, function: u8) {
        if self.change().is_some() {
            unsafe {
                self.gl.DepthFunc(depth_function(function));
            }
        }
    }

    fn clear_depth(&mut self) {
        self.flush_queue();
        let write = self.queue_render_state.write_depth;
        unsafe {
            // Clearing doesn't depend on whether drawing writes depths in Direct3D
            self.gl.DepthMask(gl::TRUE);
            self.gl.Clear(gl::DEPTH_BUFFER_BIT);
            self.gl.DepthMask(write as _);
        }
    }

    fn set_depth_surface(&mut self, surface: AtlasRef) -> bool {
        let buffer = |atlas: usize| self.zbuf_ids.get(atlas).copied().flatten();
        let Some(depth) = self.get_rect(surface).and_then(|rect| buffer(rect.atlas_id as usize)) else {
            return false
        };
        let own = match self.target {
            Some(target) => {
                self.get_rect(target).and_then(|rect| buffer(rect.atlas_id as usize)).unwrap_or(0)
            },
            None => self.framebuffer.zbuf,
        };
        let framebuffer = self.draw_framebuffer();
        let Some(state) = self.change() else { return false };
        state.borrowed_depth = Some((framebuffer, own));
        unsafe {
            self.gl.FramebufferTexture2D(gl::DRAW_FRAMEBUFFER, gl::DEPTH_ATTACHMENT, gl::TEXTURE_2D, depth, 0);
            assert_eq!(self.gl.GetError(), 0);
        }
        true
    }

    fn set_extra_target(&mut self, index: usize, surface: Option<AtlasRef>) -> bool {
        if !(1..4).contains(&index) {
            return false
        }
        let texture = match surface {
            Some(surface) => {
                let rect = self.get_rect(surface);
                match rect.and_then(|rect| self.texture_ids.get(rect.atlas_id as usize).copied().flatten()) {
                    Some(texture) => texture,
                    None => return false,
                }
            },
            None => 0,
        };
        let framebuffer = self.draw_framebuffer();
        let Some(state) = self.change() else { return false };
        let mut targets = state.extra_targets.filter(|t| t.0 == framebuffer).map_or([0; 3], |t| t.1);
        targets[index - 1] = texture;
        state.extra_targets = Some((framebuffer, targets));
        let mut buffers = [gl::COLOR_ATTACHMENT0; 4];
        for i in 1..4 {
            buffers[i] = if targets[i - 1] == 0 { gl::NONE } else { gl::COLOR_ATTACHMENT0 + i as GLenum };
        }
        unsafe {
            let attachment = gl::COLOR_ATTACHMENT0 + index as GLenum;
            self.gl.FramebufferTexture2D(gl::DRAW_FRAMEBUFFER, attachment, gl::TEXTURE_2D, texture, 0);
            self.gl.DrawBuffers(4, buffers.as_ptr());
            assert_eq!(self.gl.GetError(), 0);
        }
        true
    }

    fn set_cull_mode(&mut self, cull: Cull) {
        self.set_culling(cull != Cull::None);
        if self.direct3d.is_some() {
            unsafe {
                // Everything is drawn upside down here, which turns the other way around
                self.gl.CullFace(if cull == Cull::Clockwise { gl::FRONT } else { gl::BACK });
            }
        }
    }

    fn set_fill_mode(&mut self, fill: Fill) {
        if self.direct3d.as_ref().map_or(false, |d| d.fill != fill) {
            if let Some(state) = self.change() {
                state.fill = fill;
            }
        }
    }

    fn set_alpha_test(&mut self, test: Option<(u8, u8)>) {
        let (function, reference) = test.unwrap_or((0, 0));
        if let Some(state) = self.change() {
            state.block.alpha_function = function.into();
            state.block.alpha_reference = reference.into();
            state.block_changed = true;
        }
    }

    fn set_alpha_blend(&mut self, blend: Option<(BlendType, BlendType)>) {
        if self.separate_alpha_blend() == blend {
            return
        }
        // The next state may have another mode already, and what's waiting needs the old one
        self.update_render_state();
        if let Some(state) = self.change() {
            state.alpha_blend = blend;
            self.apply_blend_mode(self.queue_render_state.blend_mode);
        }
    }

    fn set_fog_kind(&mut self, kind: FogKind) {
        if self.direct3d.as_ref().map_or(false, |d| d.fog_kind != kind) {
            if let Some(state) = self.change() {
                state.fog_kind = kind;
            }
        }
    }

    fn fog(&self) -> Fog {
        let state = &self.next_render_state;
        let [red, green, blue, _] = state.fog_colour.map(f64::from);
        Fog {
            colour: u32::from(Colour::from((red, green, blue))) as i32,
            begin: state.fog_begin,
            end: state.fog_end,
        }
    }

    fn set_full_light(&mut self, id: usize, light: FullLight) {
        if id >= 8 {
            return
        }
        let Some(state) = self.change() else { return };
        let four = |[x, y, z]: [f32; 3], w: f32| [x, y, z, w];
        state.block.extra_lights[id] = ExtraLight {
            direction: four(light.direction, light.kind as u8 as f32),
            specular: four(light.specular, 0.0),
            attenuation: four(light.attenuation, light.falloff),
            cone: [(light.theta / 2.0).cos(), (light.phi / 2.0).cos(), light.theta, light.phi],
        };
        state.block_changed = true;
        let own = &mut self.next_render_state.lights[id];
        own.pos = four(light.position, 0.0);
        own.colour = four(light.diffuse, 1.0);
        own.enabled = GLBool::True;
        own.is_point = (light.kind != LightKind::Sun).into();
        own.range = light.range;
        self.render_state_updated = true;
    }

    fn full_light(&self, id: usize) -> FullLight {
        let three = |v: [f32; 4]| [v[0], v[1], v[2]];
        let own = self.next_render_state.lights[id.min(7)];
        let point = own.is_point == GLBool::True;
        let extra = self.direct3d.as_ref().map(|d| d.block.extra_lights[id.min(7)]);
        match extra.filter(|extra| extra.direction[3] != 0.0) {
            Some(extra) => FullLight {
                kind: match extra.direction[3] as u8 {
                    1 => LightKind::Point,
                    2 => LightKind::Spot,
                    _ => LightKind::Sun,
                },
                position: three(own.pos),
                direction: three(extra.direction),
                range: own.range,
                diffuse: three(own.colour),
                specular: three(extra.specular),
                attenuation: three(extra.attenuation),
                falloff: extra.attenuation[3],
                theta: extra.cone[2],
                phi: extra.cone[3],
            },
            None => FullLight {
                kind: if point { LightKind::Point } else { LightKind::Sun },
                position: if point { three(own.pos) } else { [0.0; 3] },
                direction: if point { [0.0; 3] } else { three(own.pos) },
                range: own.range,
                diffuse: three(own.colour),
                specular: [0.0; 3],
                attenuation: if point { [1.0, 4.0 / own.range, 0.0] } else { [0.0; 3] },
                falloff: 0.0,
                theta: 0.0,
                phi: 0.0,
            },
        }
    }

    fn set_specular_power(&mut self, power: f32) {
        if let Some(state) = self.change() {
            state.block.specular_power = power;
            state.block.specular_enabled = GLBool::True;
            state.block_changed = true;
        }
    }

    fn set_points(&mut self, points: Points) {
        if let Some(state) = self.change() {
            state.points = points;
            let height = state.block.point_size[3];
            state.block.point_size = [points.size, points.smallest, points.biggest, height];
            let [a, b, c] = points.scale.unwrap_or([1.0, 0.0, 0.0]);
            state.block.point_scale = [a, b, c, if points.scale.is_some() { 1.0 } else { 0.0 }];
            state.block_changed = true;
        }
    }

    fn set_texture_mode(&mut self, mode: i32) {
        if self.direct3d.as_ref().map_or(false, |d| d.block.texture_mode != mode) {
            if let Some(state) = self.change() {
                state.block.texture_mode = mode;
                state.block_changed = true;
            }
        }
    }

    fn write_pixels(&mut self, surface: AtlasRef, width: i32, height: i32, rgba: &[u8]) {
        let Some(rect) = self.get_rect(surface).copied() else { return };
        let Some(texture) = self.texture_ids.get(rect.atlas_id as usize).copied().flatten() else { return };
        let (w, h) = (width.min(rect.w), height.min(rect.h));
        if w <= 0 || h <= 0 || rgba.len() < width as usize * height as usize * 4 {
            return
        }
        self.flush_queue();
        unsafe {
            self.gl.BindTexture(gl::TEXTURE_2D, texture);
            self.gl.PixelStorei(gl::UNPACK_ROW_LENGTH, width);
            self.gl.TexSubImage2D(
                gl::TEXTURE_2D,
                0,
                rect.x,
                rect.y,
                w,
                h,
                gl::RGBA,
                gl::UNSIGNED_BYTE,
                rgba.as_ptr().cast(),
            );
            self.gl.PixelStorei(gl::UNPACK_ROW_LENGTH, 0);
            assert_eq!(self.gl.GetError(), 0);
        }
    }

    fn set_shader(&mut self, stage: Stage, shader: Option<(usize, Rc<Shader>)>) {
        let i = stage as usize;
        let now = self.direct3d.as_ref().and_then(|d| d.shaders[i].as_ref().map(|s| s.0));
        if now != shader.as_ref().map(|s| s.0) {
            if let Some(state) = self.change() {
                state.shaders[i] = shader;
                state.shaders_changed = true;
                state.registers_changed[i] = true;
            }
        }
    }

    fn shaders_work(&self) -> bool {
        self.direct3d.as_ref().map_or(false, |d| {
            let key = [&d.shaders[0], &d.shaders[1]].map(|s| s.as_ref().map(|s| s.0));
            key == [None, None] || matches!(d.programs.get(&key), Some(Some(_)))
        })
    }

    fn forget_shader(&mut self, number: usize) {
        let Some(state) = self.change() else { return };
        let mut gone = Vec::new();
        state.programs.retain(|key, program| {
            let keep = !key.contains(&Some(number));
            if !keep {
                gone.extend(*program);
            }
            keep
        });
        // If it's still being drawn with, it's made again for that
        state.shaders_changed = true;
        unsafe {
            for program in gone {
                self.gl.DeleteProgram(program);
            }
        }
    }

    fn set_registers(&mut self, stage: Stage, first: usize, values: Registers) {
        let i = stage as usize;
        let floats = float_registers(stage);
        let (start, limit, values): (usize, usize, Vec<[u32; 4]>) = match values {
            Registers::Float(v) => (0, floats, v.iter().map(|v| v.map(f32::to_bits)).collect()),
            Registers::Int(v) => (floats, 16, v.iter().map(|v| v.map(|x| x as u32)).collect()),
            Registers::Bool(v) => (floats + 16, 16, v.iter().map(|&b| [b.into(), 0, 0, 0]).collect()),
        };
        // Direct3D refuses what goes over the end
        if first + values.len() > limit {
            return
        }
        let range = start + first..start + first + values.len();
        if self.direct3d.as_ref().map_or(true, |d| d.registers[i][range.clone()] == values[..]) {
            return
        }
        if let Some(state) = self.change() {
            state.registers[i][range].copy_from_slice(&values);
            state.registers_changed[i] = true;
        }
    }

    fn sampler(&self, index: usize) -> Sampler {
        self.direct3d.as_ref().and_then(|d| d.samplers.get(index).copied()).unwrap_or_default()
    }

    fn set_sampler(&mut self, index: usize, sampler: Sampler) {
        if index >= SAMPLERS || self.sampler(index) == sampler {
            return
        }
        if index == 0 {
            // GameMaker's own states too
            self.set_pixel_interpolation(sampler.linear);
            self.set_texture_repeat(sampler.address == [1, 1]);
        }
        if let Some(state) = self.change() {
            state.samplers[index] = sampler;
            state.samplers_changed = true;
        }
    }

    fn write_buffer(&mut self, buffer: Option<u32>, data: &[u8]) -> u32 {
        let Some(state) = self.change() else { return 0 };
        let mut id = buffer.unwrap_or(0);
        let main = state.main_buffer;
        unsafe {
            if id == 0 {
                self.gl.GenBuffers(1, &mut id);
            }
            self.gl.BindBuffer(gl::ARRAY_BUFFER, id);
            let data_start = if data.is_empty() { ptr::null() } else { data.as_ptr().cast() };
            self.gl.BufferData(gl::ARRAY_BUFFER, data.len() as _, data_start, gl::STATIC_DRAW);
            self.gl.BindBuffer(gl::ARRAY_BUFFER, main);
            assert_eq!(self.gl.GetError(), 0);
        }
        if let Some(state) = self.direct3d.as_deref_mut() {
            state.buffer_sizes.insert(id, data.len());
        }
        id
    }

    fn delete_buffer(&mut self, buffer: u32) {
        if let Some(state) = self.change() {
            if state.buffer_sizes.remove(&buffer).is_some() {
                unsafe {
                    self.gl.DeleteBuffers(1, &buffer);
                }
            }
        }
    }

    fn draw_buffers(&mut self, draw: &BufferDraw) {
        self.flush_queue();
        self.update_render_state();
        let rect = draw.texture.and_then(|t| self.get_rect(t).copied()).unwrap_or(self.white_pixel);
        let Some(texture) = self.texture_ids.get(rect.atlas_id as usize).copied().flatten() else { return };
        let Some(state) = self.direct3d.as_deref_mut() else { return };

        // Where each value goes, and in which form
        let places = match &state.shaders[0] {
            Some((_, shader)) => shader.attributes(),
            None => [Semantic::POSITION, Semantic::COLOUR, Semantic::TEXCOORD, Semantic::NORMAL]
                .into_iter()
                .filter_map(|semantic| Some((semantic, attribute_place(semantic)?)))
                .collect(),
        };
        struct Input {
            place: GLuint,
            buffer: GLuint,
            stride: usize,
            offset: usize,
            per_instance: u32,
            form: (GLint, GLenum, bool),
        }
        let mut inputs: Vec<Input> = Vec::new();
        let mut bgra = 0;
        let mut count = draw.count;
        let mut instances = draw.instances;
        for element in draw.elements {
            let Some(&(_, place)) = places.iter().find(|(semantic, _)| *semantic == element.semantic) else { continue };
            let Some(stream) = draw.streams.get(element.slot).copied().flatten() else { continue };
            let form = match element.kind {
                n @ 0..=3 => (GLint::from(n) + 1, gl::FLOAT, false),
                4 => {
                    bgra |= 1 << place;
                    (4, gl::UNSIGNED_BYTE, true)
                },
                5 => (4, gl::UNSIGNED_BYTE, false),
                6 => (2, gl::SHORT, false),
                7 => (4, gl::SHORT, false),
                8 => (4, gl::UNSIGNED_BYTE, true),
                9 => (2, gl::SHORT, true),
                10 => (4, gl::SHORT, true),
                11 => (2, gl::UNSIGNED_SHORT, true),
                12 => (4, gl::UNSIGNED_SHORT, true),
                13 => (4, gl::UNSIGNED_INT_2_10_10_10_REV, false),
                14 => (4, gl::INT_2_10_10_10_REV, true),
                15 => (2, gl::HALF_FLOAT, false),
                16 => (4, gl::HALF_FLOAT, false),
                _ => continue,
            };
            // Nothing may be read from after the buffer's end
            let held = state.buffer_sizes.get(&stream.buffer).copied().unwrap_or(0) / stream.stride.max(1);
            if stream.per_instance > 0 {
                instances = instances.min(held * stream.per_instance as usize);
            } else if draw.indices.is_none() {
                count = count.min(held);
            }
            inputs.push(Input {
                place,
                buffer: stream.buffer,
                stride: stream.stride,
                offset: element.offset,
                per_instance: stream.per_instance,
                form,
            });
        }
        if let Some((buffer, wide)) = draw.indices {
            let size = if wide { 4 } else { 2 };
            count = count.min(state.buffer_sizes.get(&buffer).copied().unwrap_or(0) / size);
        }
        let (kind, whole) = match draw.primitive {
            PrimitiveType::PointList => (gl::POINTS, count),
            PrimitiveType::LineList => (gl::LINES, count / 2 * 2),
            PrimitiveType::LineStrip => (gl::LINE_STRIP, if count < 2 { 0 } else { count }),
            PrimitiveType::TriList => (gl::TRIANGLES, count / 3 * 3),
            PrimitiveType::TriStrip => (gl::TRIANGLE_STRIP, if count < 3 { 0 } else { count }),
            PrimitiveType::TriFan => (gl::TRIANGLE_FAN, if count < 3 { 0 } else { count }),
        };
        if whole == 0 || instances == 0 || !inputs.iter().any(|input| input.place == 0) {
            return
        }
        state.block.bgra_inputs = bgra;
        state.block_changed = true;
        let (array, main_array, main_buffer) = (state.array, state.main_array, state.main_buffer);
        let fixed = state.shaders[0].is_none();
        self.prepare_direct3d(rect.atlas_id, kind == gl::POINTS);
        self.choose_program(false);

        let gl = &self.gl;
        unsafe {
            gl.BindTexture(gl::TEXTURE_2D, texture);
            let filter = if self.queue_render_state.interpolate_pixels.into() { gl::LINEAR } else { gl::NEAREST };
            gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, filter as _);
            gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MAG_FILTER, filter as _);

            gl.BindVertexArray(array);
            for place in 0..16 {
                match inputs.iter().find(|input| input.place == place) {
                    Some(input) => {
                        let (size, kind, normalized) = input.form;
                        gl.BindBuffer(gl::ARRAY_BUFFER, input.buffer);
                        gl.EnableVertexAttribArray(place);
                        gl.VertexAttribPointer(
                            place,
                            size,
                            kind,
                            normalized as _,
                            input.stride as _,
                            input.offset as *const _,
                        );
                        gl.VertexAttribDivisor(place, input.per_instance);
                    },
                    None => {
                        gl.DisableVertexAttribArray(place);
                        match place {
                            // Vertices without a colour are white, and there's always a place in the texture
                            1 if fixed => gl.VertexAttrib4f(place, 1.0, 1.0, 1.0, 1.0),
                            4 => {
                                let [x, y, w, h] = <[f32; 4]>::from(rect);
                                gl.VertexAttrib4f(place, x, y, w, h)
                            },
                            _ => gl.VertexAttrib4f(place, 0.0, 0.0, 0.0, 1.0),
                        }
                    },
                }
            }
            match draw.indices {
                Some((buffer, wide)) => {
                    gl.BindBuffer(gl::ELEMENT_ARRAY_BUFFER, buffer);
                    let form = if wide { gl::UNSIGNED_INT } else { gl::UNSIGNED_SHORT };
                    gl.DrawElementsInstanced(kind, whole as _, form, ptr::null(), instances as _);
                },
                None => gl.DrawArraysInstanced(kind, 0, whole as _, instances as _),
            }
            gl.BindVertexArray(main_array);
            gl.BindBuffer(gl::ARRAY_BUFFER, main_buffer);
            assert_eq!(gl.GetError(), 0);
        }
        if let Some(state) = self.direct3d.as_deref_mut() {
            state.block.bgra_inputs = 0;
            state.block_changed = true;
        }
    }
}

const _: () = {
    // std140 wants whole vec4s
    assert!(size_of::<Block>() % 16 == 0);
};
