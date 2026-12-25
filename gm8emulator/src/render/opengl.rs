use crate::{
    render::{
        atlas::{AtlasBuilder, AtlasRect, AtlasRef},
        direct3d::{Direct3d, Fill},
        mat4mult, placement, BlendType, Fog, Light, PrimitiveBuilder, PrimitiveShape, PrimitiveType, RendererOptions,
        RendererTrait, SavedTexture, Scaling, Vertex, VertexBuffer,
    },
    types::Colour,
};
use ramen::{connection::Connection, window::Window};
use rect_packer::DensePacker;
use std::{
    any::Any,
    cell::Cell,
    collections::HashMap,
    f64::consts::PI,
    ffi::{CStr, CString},
    mem::{offset_of, size_of, size_of_val},
    ptr,
    sync::atomic::{AtomicU64, Ordering},
};

/// Auto-generated OpenGL bindings from gl_generator
pub mod gl {
    #![allow(clippy::all)]
    include!(concat!(env!("OUT_DIR"), "/gl_bindings.rs"));
}
use gl::types::{GLchar, GLenum, GLint, GLsizei, GLuint};

mod direct3d;

#[cfg(target_os = "windows")]
pub(crate) mod wgl;
#[cfg(target_os = "windows")]
mod wgl_ffi;
#[cfg(target_os = "windows")]
pub(crate) use wgl as native_gl;
#[cfg(all(unix, not(target_os = "android")))]
pub mod glx;
#[cfg(all(unix, not(target_os = "android")))]
pub(crate) use glx as native_gl;
#[cfg(target_os = "android")]
pub(crate) mod egl;
#[cfg(target_os = "android")]
pub(crate) use egl as native_gl;

/// True when the renderer runs on OpenGL ES 3.0 (Android) rather than desktop OpenGL 3.3.
/// The differences are small: a few functions don't exist there, and some formats must match exactly.
pub(crate) const GLES: bool = cfg!(target_os = "android");

/// Passes shader source to OpenGL. The shaders are written so they also compile as GLSL ES 3.00,
/// they only need a different version line and default precisions there.
pub(crate) unsafe fn set_shader_source(gl: &gl::Gl, shader: GLuint, source: &[u8]) {
    if GLES {
        let text = std::str::from_utf8(source).unwrap_or("").trim_end_matches('\0');
        let body = text.strip_prefix("#version 330 core").unwrap_or(text);
        let es = format!(
            "#version 300 es\nprecision highp float;\nprecision highp int;\nprecision highp sampler2D;{}\0",
            body
        );
        gl.ShaderSource(shader, 1, &(es.as_ptr().cast()), ptr::null());
    } else {
        gl.ShaderSource(shader, 1, &(source.as_ptr().cast()), ptr::null());
    }
}

/// Allocates the depth texture bound to TEXTURE_2D, filled with `data` if given.
/// OpenGL ES 3.0 does not accept float data for these formats, so there it is always left uninitialised.
unsafe fn depth_tex_image(gl: &gl::Gl, format: GLint, width: GLsizei, height: GLsizei, data: Option<&[f32]>) {
    if GLES {
        gl.TexImage2D(gl::TEXTURE_2D, 0, format, width, height, 0, gl::DEPTH_COMPONENT, gl::UNSIGNED_INT, ptr::null());
    } else {
        let data = data.map_or(ptr::null(), |d| d.as_ptr().cast());
        gl.TexImage2D(gl::TEXTURE_2D, 0, format, width, height, 0, gl::DEPTH_COMPONENT, gl::FLOAT, data);
    }
}

/// Converts BGRA pixel data to RGBA (OpenGL ES only takes RGBA uploads).
fn bgra_to_rgba(pixels: &[u8]) -> Vec<u8> {
    pixels.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], p[3]]).collect()
}

macro_rules! shader_file {
    ($path: expr) => {
        concat!(include_str!($path), "\0").as_bytes()
    };
}

// requires at least GL 3.3
pub const OPENGL_VERSION: (i32, i32) = (3, 3);

#[derive(Clone, Copy, PartialEq)]
#[repr(u32)]
enum GLBool {
    False = 0,
    True = 1,
}

impl From<GLBool> for bool {
    fn from(b: GLBool) -> Self {
        match b {
            GLBool::False => false,
            GLBool::True => true,
        }
    }
}

impl From<bool> for GLBool {
    fn from(b: bool) -> Self {
        if b { GLBool::True } else { GLBool::False }
    }
}

#[derive(Clone, Copy, PartialEq)]
#[repr(C)]
struct GLLight {
    pos: [f32; 4],
    colour: [f32; 4],
    enabled: GLBool,
    is_point: GLBool,
    range: f32,
    padding: u32, // must pad to size of vec4
}

#[derive(Clone, PartialEq)]
#[repr(C)]
struct RenderState {
    // vertex shader
    model_matrix: [f32; 16],
    viewproj_matrix: [f32; 16],
    lights: [GLLight; 8],
    ambient_colour: [f32; 4],
    lighting: GLBool,
    gouraud: GLBool,
    texture_blend: GLBool, // emulates glTexEnv(): GL_MODULATE if true, GL_REPLACE if false
    // frag shader
    texture_repeat: GLBool,
    interpolate_pixels: GLBool,
    depth_test: GLBool,
    fog_enabled: GLBool,
    fog_begin: f32,
    fog_end: f32,
    // std140 aligns vec4 members to 16 bytes, so the shader expects fog_colour at offset 576, not 564.
    // Without this the buffer was also 12 bytes smaller than the uniform block, which OpenGL ES can refuse to draw with.
    fog_colour_padding: [u32; 3],
    fog_colour: [f32; 4],
    // end of shader stuff
    end_of_uniform: (),
    view_matrix: [f32; 16],
    proj_matrix: [f32; 16],
    alpha_blending: bool,
    blend_mode: (BlendType, BlendType),
    write_depth: bool,
    culling: bool,
    /// Which of red, green, blue and alpha drawing writes (IWannaOpen, for GameMaker: Studio's
    /// draw_set_colour_write_enable). Clears and showing the frame write all four, as in Direct3D.
    colour_mask: [bool; 4],
}

impl Default for RenderState {
    fn default() -> Self {
        // Create identity matrix to initialize MVP matrices with
        #[rustfmt::skip]
            let identity_matrix: [f32; 16] = [
            1.0, 0.0, 0.0, 0.0,
            0.0, 1.0, 0.0, 0.0,
            0.0, 0.0, 1.0, 0.0,
            0.0, 0.0, 0.0, 1.0,
        ];
        Self {
            alpha_blending: true,
            blend_mode: (BlendType::SrcAlpha, BlendType::InvSrcAlpha),
            interpolate_pixels: GLBool::False,
            texture_repeat: GLBool::False,
            texture_blend: GLBool::True,
            model_matrix: identity_matrix.clone(),
            view_matrix: identity_matrix.clone(),
            proj_matrix: identity_matrix.clone(),
            depth_test: false.into(),
            // IWannaOpen: Direct3D (and OpenGL) start with writing depths. With `false` here, a game's first
            // d3d_set_zwriteenable(false) did nothing.
            write_depth: true,
            culling: false,
            colour_mask: [true; 4],
            fog_enabled: GLBool::False,
            fog_begin: 0.0,
            fog_end: 0.0,
            fog_colour_padding: [0; 3],
            lighting: GLBool::False,
            gouraud: GLBool::True,
            ambient_colour: [0.0; 4],
            lights: [GLLight {
                pos: [0.0; 4],
                colour: [0.0; 4],
                enabled: GLBool::False,
                is_point: GLBool::False,
                range: 0.0,
                padding: 0,
            }; 8],
            viewproj_matrix: identity_matrix.clone(),
            fog_colour: [0.0; 4],
            end_of_uniform: (),
        }
    }
}

impl RenderState {
    /// `viewport` is the current GL viewport (x, y, w, h), and `studio` whether this is a GameMaker: Studio game.
    fn update_matrix(&mut self, viewport: [GLint; 4], studio: bool) {
        // how far to move everything right and down, in pixels
        let (right, down) = if studio { STUDIO_NUDGE } else { (0.5, 0.5) };
        let offset_x = 2.0 * right / f64::from(viewport[2]);
        let offset_y = 2.0 * down / f64::from(viewport[3]);
        // build viewproj matrix
        #[rustfmt::skip]
            let viewproj = mat4mult(
            mat4mult(self.view_matrix, self.proj_matrix),
            // flip vertically because GL textures are flipped vertically vs DX
            // also GL's screen space is offset half a pixel vs DX so shift it
            [
                1.0,             0.0,             0.0, 0.0,
                0.0,             -1.0,            0.0, 0.0,
                0.0,             0.0,             1.0, 0.0,
                offset_x as f32, offset_y as f32, 0.0, 1.0,
            ],
        );
        self.viewproj_matrix = viewproj;
    }
}


/// IWannaOpen: how far everything is moved right and down in GameMaker: Studio games, in pixels.
///
/// Studio takes Direct3D 9's half pixel out by itself, so its coordinates are already like OpenGL's: a sprite covers
/// the pixels whose middles are inside it, however it's turned (gmsref's draw8). What's left is an edge right on
/// pixels' middles, which Direct3D fills on the right and below (its top-left rule), and points and lines right
/// between two pixels, which go to the left or upper one. Moving everything by the finest steps GPUs place vertices in
/// gives both, whichever rule the GPU itself follows. It's further to the left than up because Direct3D's rule looks at
/// left and right first: that's what decides for a slanted edge, such as one at 45 degrees. The fragment shader takes
/// it out again for texture coordinates.
const STUDIO_NUDGE: (f64, f64) = (-2.0 / 256.0, -1.0 / 256.0);

/// IWannaOpen: how much further than STUDIO_NUDGE lines and points are moved. Theirs is as far left as up, so that a
/// line at 45 degrees right between pixels stays there.
const STUDIO_LINE_NUDGE: (f64, f64) = (1.0 / 256.0, 0.0);

/// IWannaOpen: adds vertices to the queue. GameMaker: Studio keeps their alphas in 8 bits, in Direct3D's vertex
/// colours.
fn queue_vertices(queue: &mut Vec<Vertex>, vertices: &[Vertex], studio: bool) {
    let start = queue.len();
    queue.extend_from_slice(vertices);
    if studio {
        for vertex in &mut queue[start..] {
            vertex.blend[3] = (vertex.blend[3] * 255.0).floor() / 255.0;
        }
    }
}

/// Shapes without a texture draw the white pixel. Having no texture coordinates tells the vertex shader so, as they
/// keep their colours when textures aren't blended with them.
fn mark_untextured(vertices: &mut [Vertex]) {
    for vertex in vertices {
        vertex.tex_coord = [f32::NAN; 2];
    }
}

/// IWannaOpen: a model's vertices in graphics memory. Sending them anew for every drawing took a third of the time in a
/// game with large 3D scenes on a phone.
struct ModelCopy {
    array: GLuint,
    buffer: GLuint,
    /// Which frame it was last drawn in
    used: u32,
}

/// The next `VertexBuffer`'s number
static NEXT_NUMBER: AtomicU64 = AtomicU64::new(0);

/// How many frames a model's copy is kept for without being drawn
const COPY_KEPT: u32 = 600;

/// Tells OpenGL where each part of a `Vertex` is, for the vertex array and the buffer that are bound
unsafe fn set_vertex_format(gl: &gl::Gl) {
    // layout (location = 0) in vec3 pos;
    // layout (location = 1) in vec4 blend;
    // layout (location = 2) in vec2 tex_coord;
    // layout (location = 3) in vec3 normal;
    // layout (location = 4) in vec4 atlas_xywh;
    for (location, size, offset) in [
        (0, 3, offset_of!(Vertex, pos)),
        (1, 4, offset_of!(Vertex, blend)),
        (2, 2, offset_of!(Vertex, tex_coord)),
        (3, 3, offset_of!(Vertex, normal)),
        (4, 4, offset_of!(Vertex, atlas_xywh)),
    ] {
        gl.EnableVertexAttribArray(location);
        gl.VertexAttribPointer(location, size, gl::FLOAT, gl::FALSE, size_of::<Vertex>() as i32, offset as *const _);
    }
}

/// IWannaOpen: a GameMaker: Studio shader compiled for this renderer (see gms/shaders.rs)
struct CustomShader {
    program: GLuint,
    /// Each active uniform's type and array size, by location
    uniforms: HashMap<GLint, (GLenum, GLint)>,
    /// The uniforms' locations by name (arrays without "[0]")
    names: HashMap<String, GLint>,
    /// The texture units given to sampler uniforms by texture_set_stage, by location. Unit 0 is the texture being
    /// drawn (gm_BaseTexture).
    units: HashMap<GLint, GLuint>,
}
pub struct RendererImpl {
    imp: native_gl::PlatformImpl,
    gl: gl::Gl,
    //program: GLuint,
    /// What's drawn only once, and how that's laid out
    vertex_array: GLuint,
    vertex_buffer: GLuint,
    /// IWannaOpen: another version of `program` for plain 2D drawing, and the program that's in use now
    plain_program: GLuint,
    current_program: Cell<GLuint>,
    /// IWannaOpen: models' vertices, by the numbers of their `VertexBuffer`s
    model_copies: HashMap<u64, ModelCopy>,
    /// IWannaOpen: how many times the picture was shown
    frames: u32,
    atlas_packers: Vec<DensePacker>,
    texture_ids: Vec<Option<GLuint>>,
    zbuf_ids: Vec<Option<GLuint>>,
    fbo_ids: Vec<Option<GLuint>>,
    texture_rects: Vec<Option<AtlasRect>>,
    stock_texture_count: usize,
    stock_atlas_count: u32,
    current_atlas: u32,
    framebuffer: Framebuffer,
    stored_framebuffer: Option<Framebuffer>,
    zbuf_format: GLint,
    zbuf_trashed: bool,
    white_pixel: AtlasRect,
    vertex_queue: Vec<Vertex>,
    queue_type: PrimitiveShape,
    queue_render_state: RenderState,
    next_render_state: RenderState,
    render_state_updated: bool,
    circle_precision: i32,
    using_3d: bool,
    perspective: bool,
    depth: f32,
    primitive_2d: PrimitiveBuilder,
    primitive_3d: PrimitiveBuilder,

    loc_gm81_normalize: GLint, // uniform bool gm81_normalize
    loc_tex: GLint,            // uniform sampler2D tex
    buf_state: GLuint,         // uniform RenderState state

    /// Sizes of colour textures. Only kept on OpenGL ES 3.0, which can't query them (see `bound_texture_size`).
    tex_sizes: HashMap<GLuint, (GLint, GLint)>,
    /// The current viewport (x, y, w, h), kept here rather than queried with glGetIntegerv(GL_VIEWPORT):
    /// that query is a needless round trip, and the Android emulator's GL ES driver raises a bogus
    /// GL_INVALID_FRAMEBUFFER_OPERATION for it.
    viewport: [GLint; 4],

    /// IWannaOpen: OpenGMK's own shader program, and GameMaker: Studio's shaders (see gms/shaders.rs) with the one
    /// being drawn with, if any
    program: GLuint,
    custom_shaders: Vec<CustomShader>,
    custom_shader: Option<usize>,

    /// IWannaOpen: whether to draw the way GameMaker: Studio does (see STUDIO_NUDGE) instead of GameMaker 8
    studio: bool,
    /// IWannaOpen: whether the matrix the GPU has now is the one for lines and points (see STUDIO_LINE_NUDGE)
    line_matrix: bool,
    /// IWannaOpen: the small copy of a finished frame that `start_snapshot` makes
    snapshot: Option<Snapshot>,

    /// IWannaOpen: what GameMaker 8.2's Direct3D extensions add, if the game has one
    direct3d: Option<Box<direct3d::State>>,
    /// The picture's size on the window, if it isn't the framebuffer's
    region: Option<(u32, u32)>,
    /// IWannaOpen: the surface being drawn to, or None for the framebuffer
    target: Option<AtlasRef>,
    /// IWannaOpen: whether the viewport has changed since the matrix was made, which has its size in it
    matrix_outdated: bool,
}

/// IWannaOpen: a small copy of a finished frame, on its way from the GPU to memory (see `RendererImpl::start_snapshot`)
struct Snapshot {
    texture: GLuint,
    fbo: GLuint,
    buffer: GLuint,
    size: (GLint, GLint),
    /// Whether there's a copy in `buffer` that hasn't been taken yet
    waiting: bool,
}

#[derive(Clone, Copy)]
struct Framebuffer {
    pub texture: GLuint,
    pub zbuf: GLuint,
    pub fbo: GLuint,
}

static VERTEX_SHADER_SOURCE: &[u8] = shader_file!("glsl/vertex.glsl");
static FRAGMENT_SHADER_SOURCE: &[u8] = shader_file!("glsl/fragment.glsl");

pub(crate) unsafe fn shader_info_log(gl: &gl::Gl, name: &str, id: GLuint) -> String {
    let mut info_len: GLint = 0;
    gl.GetShaderiv(id, gl::INFO_LOG_LENGTH, &mut info_len);
    let mut info = vec![0u8; info_len as usize];
    gl.GetShaderInfoLog(id, info_len as GLsizei, ptr::null_mut(), info.as_mut_ptr() as *mut GLchar);
    info.set_len((info_len - 1) as usize); // ignore null for str::from_utf8
    format!(
        "Failed to compile {} shader, compiler output:\n{}",
        name,
        std::str::from_utf8(&info).unwrap_or("<INVALID UTF-8>")
    )
}

/// IWannaOpen: compiles a program that isn't OpenGMK's own
unsafe fn build_program(gl: &gl::Gl, vertex: &str, fragment: &str) -> Result<GLuint, String> {
    let compile = |kind: GLenum, name: &str, source: &str| -> Result<GLuint, String> {
        let shader = gl.CreateShader(kind);
        let source = format!("{}\0", source);
        set_shader_source(gl, shader, source.as_bytes());
        gl.CompileShader(shader);
        let mut success = gl::FALSE as GLint;
        gl.GetShaderiv(shader, gl::COMPILE_STATUS, &mut success);
        if success != gl::TRUE as GLint {
            let log = shader_info_log(gl, name, shader);
            gl.DeleteShader(shader);
            return Err(log)
        }
        Ok(shader)
    };
    let vertex = compile(gl::VERTEX_SHADER, "vertex", vertex)?;
    let fragment = match compile(gl::FRAGMENT_SHADER, "fragment", fragment) {
        Ok(shader) => shader,
        Err(e) => {
            gl.DeleteShader(vertex);
            return Err(e)
        },
    };
    let program = gl.CreateProgram();
    gl.AttachShader(program, vertex);
    gl.AttachShader(program, fragment);
    // The same places as OpenGMK's own attributes (see gms/shaders.rs for the gm8p_ ones)
    for (location, name) in [
        (0, "in_Position"),
        (1, "in_Colour"),
        (2, "gm8p_tex_coord"),
        (3, "in_Normal"),
        (4, "gm8p_atlas_xywh"),
    ] {
        let name = CString::new(name).unwrap();
        gl.BindAttribLocation(program, location, name.as_ptr());
    }
    gl.LinkProgram(program);
    gl.DeleteShader(vertex);
    gl.DeleteShader(fragment);
    let mut success = gl::FALSE as GLint;
    gl.GetProgramiv(program, gl::LINK_STATUS, &mut success);
    if success != gl::TRUE as GLint {
        let mut info_len: GLint = 0;
        gl.GetProgramiv(program, gl::INFO_LOG_LENGTH, &mut info_len);
        let mut info = vec![0u8; info_len.max(1) as usize];
        gl.GetProgramInfoLog(program, info_len.max(1), ptr::null_mut(), info.as_mut_ptr().cast());
        gl.DeleteProgram(program);
        let end = info.iter().position(|&b| b == 0).unwrap_or(info.len());
        return Err(format!("Failed to link shaders:\n{}", String::from_utf8_lossy(&info[..end])))
    }
    Ok(program)
}

fn make_view_matrix(x: f64, y: f64, z: f64, w: f64, h: f64, angle: f64) -> [f32; 16] {
    // Note: sin is negated because it's the same as negating the angle, which is how GM8 does view angles
    let angle = angle.to_radians();
    let sin_angle = -angle.sin() as f32;
    let cos_angle = angle.cos() as f32;

    #[rustfmt::skip]
    let view_matrix: [f32; 16] = {
        // source rectangle's center coordinates aka -(x + w/2) and -(y + h/2)
        let scx = -((x as f32) + (w as f32 / 2.0));
        let scy = -((y as f32) + (h as f32 / 2.0));
        let scz = -z as f32;
        mat4mult(
            // Place camera at (scx, scy, scz)
            [
                1.0, 0.0, 0.0, 0.0,
                0.0, 1.0, 0.0, 0.0,
                0.0, 0.0, 1.0, 0.0,
                scx, scy, scz, 1.0,
            ],
            // Rotate to view_angle
            [
                cos_angle,  sin_angle, 0.0, 0.0,
                -sin_angle, cos_angle, 0.0, 0.0,
                0.0,        0.0,       1.0, 0.0,
                0.0,        0.0,       0.0, 1.0,
            ]
        )
    };

    view_matrix
}

fn split_colour(rgb: i32, alpha: f64) -> [f32; 4] {
    [
        ((rgb & 0xFF) as f32) / 255.0,
        (((rgb >> 8) & 0xFF) as f32) / 255.0,
        (((rgb >> 16) & 0xFF) as f32) / 255.0,
        alpha.max(0.0).min(1.0) as f32,
    ]
}

// TODO: probably put this in render.rs instead
impl VertexBuffer {
    pub fn swap_colour(&mut self, old: (i32, f64), new: (i32, f64)) {
        let old = split_colour(old.0, old.1);
        let new = split_colour(new.0, new.1);
        if old == new {
            return
        }
        self.number = None;
        for vert in self.points.iter_mut().chain(&mut self.lines).chain(&mut self.tris) {
            if vert.blend == old {
                vert.blend = new;
            }
        }
    }

    /// IWannaOpen: makes the vertices use the texture at this place in its atlas
    fn set_atlas(&mut self, xywh: [f32; 4]) {
        for vertices in [&mut self.points, &mut self.lines, &mut self.tris] {
            // They always share one
            if vertices.first().map_or(false, |v| v.atlas_xywh != xywh) {
                vertices.iter_mut().for_each(|v| v.atlas_xywh = xywh);
            }
        }
    }
}

impl From<AtlasRect> for [f32; 4] {
    fn from(ar: AtlasRect) -> Self {
        [ar.x as f32, ar.y as f32, ar.w as f32, ar.h as f32]
    }
}

#[derive(Debug)]
struct LightUniform {
    enabled: GLint,
    is_point: GLint,
    pos: GLint,
    colour: GLint,
    range: GLint,
}

impl From<BlendType> for GLenum {
    fn from(bt: BlendType) -> Self {
        match bt {
            BlendType::Zero => gl::ZERO,
            BlendType::One => gl::ONE,
            BlendType::SrcColour => gl::SRC_COLOR,
            BlendType::InvSrcColour => gl::ONE_MINUS_SRC_COLOR,
            BlendType::SrcAlpha => gl::SRC_ALPHA,
            BlendType::InvSrcAlpha => gl::ONE_MINUS_SRC_ALPHA,
            BlendType::DestAlpha => gl::DST_ALPHA,
            BlendType::InvDestAlpha => gl::ONE_MINUS_DST_ALPHA,
            BlendType::DestColour => gl::DST_COLOR,
            BlendType::InvDestColour => gl::ONE_MINUS_DST_COLOR,
            BlendType::SrcAlphaSaturate => gl::SRC_ALPHA_SATURATE,
        }
    }
}

impl From<GLenum> for BlendType {
    fn from(bt: GLenum) -> Self {
        match bt {
            gl::ZERO => BlendType::Zero,
            gl::ONE => BlendType::One,
            gl::SRC_COLOR => BlendType::SrcColour,
            gl::ONE_MINUS_SRC_COLOR => BlendType::InvSrcColour,
            gl::SRC_ALPHA => BlendType::SrcAlpha,
            gl::ONE_MINUS_SRC_ALPHA => BlendType::InvSrcAlpha,
            gl::DST_ALPHA => BlendType::DestAlpha,
            gl::ONE_MINUS_DST_ALPHA => BlendType::InvDestAlpha,
            gl::DST_COLOR => BlendType::DestColour,
            gl::ONE_MINUS_DST_COLOR => BlendType::InvDestColour,
            gl::SRC_ALPHA_SATURATE => BlendType::SrcAlphaSaturate,
            _ => unreachable!(),
        }
    }
}

impl From<PrimitiveShape> for GLenum {
    fn from(shape: PrimitiveShape) -> Self {
        match shape {
            PrimitiveShape::Point => gl::POINTS,
            PrimitiveShape::Line => gl::LINES,
            PrimitiveShape::Triangle => gl::TRIANGLES,
        }
    }
}

/// A builder to be used for building basic shapes.
struct ShapeBuilder {
    primitive: PrimitiveBuilder,
    outline: bool,
    depth: f32,
    alpha: f64,
}

impl ShapeBuilder {
    fn new(outline: bool, atlas_ref: AtlasRect, alpha: f64, depth: f32) -> Self {
        Self {
            primitive: PrimitiveBuilder::new(
                atlas_ref,
                if outline { PrimitiveType::LineStrip } else { PrimitiveType::TriFan },
                false,
            ),
            outline,
            depth,
            alpha,
        }
    }

    /// Shortcut for basic shapes.
    fn push_point(&mut self, x: f64, y: f64, colour: i32) -> &mut Self {
        self.primitive.push_vertex([x as f32, y as f32, self.depth], [0.0, 0.0], split_colour(colour, self.alpha), [
            0.0, 0.0, 0.0,
        ]);
        self
    }

    /// Should only be called once. This is only used for basic shapes, so it's fine for it to be *possible* to
    /// call it multiple times, as that makes things easier elsewhere.
    fn build(&mut self) -> &PrimitiveBuilder {
        if self.outline {
            let vertices = self.primitive.get_vertices();
            if vertices.len() > 2 {
                let vertex = vertices[0];
                self.primitive.push_vertex_raw(vertex);
            }
        }
        &self.primitive
    }
}

// TODO: Implement Drop trait for RendererImpl to delete OpenGL objects we create? This doesn't make
// much sense in Release builds - because then we're doing the OS's work for it and just increasing
// the process termination time - but can be quite useful for Debug ones.

impl RendererImpl {
    /// Lets the next GL calls write all four channels whatever drawing's colour mask is, for clears and for showing
    /// the frame (IWannaOpen). `restore_colour_mask` puts drawing's back.
    fn unmask_colour(&self) {
        if self.queue_render_state.colour_mask != [true; 4] {
            unsafe { self.gl.ColorMask(gl::TRUE, gl::TRUE, gl::TRUE, gl::TRUE) }
        }
    }

    fn restore_colour_mask(&self) {
        let [r, g, b, a] = self.queue_render_state.colour_mask;
        if [r, g, b, a] != [true; 4] {
            unsafe { self.gl.ColorMask(r as _, g as _, b as _, a as _) }
        }
    }

    /// Fills all of a framebuffer (a surface) with a colour, leaving what's being drawn to as it was (IWannaOpen)
    fn clear_framebuffer(&self, fbo: GLuint, rgba: [f32; 4]) {
        unsafe {
            let mut prev_draw_fbo = 0;
            self.gl.GetIntegerv(gl::DRAW_FRAMEBUFFER_BINDING, &mut prev_draw_fbo);
            let mut prev_clear = [0.0f32; 4];
            self.gl.GetFloatv(gl::COLOR_CLEAR_VALUE, prev_clear.as_mut_ptr());
            let scissor = self.gl.IsEnabled(gl::SCISSOR_TEST) != gl::FALSE;
            self.gl.BindFramebuffer(gl::DRAW_FRAMEBUFFER, fbo);
            // The scissor box is the view's, and limits clears too
            self.gl.Disable(gl::SCISSOR_TEST);
            self.unmask_colour();
            self.gl.ClearColor(rgba[0], rgba[1], rgba[2], rgba[3]);
            self.gl.Clear(gl::COLOR_BUFFER_BIT);
            self.restore_colour_mask();
            self.gl.ClearColor(prev_clear[0], prev_clear[1], prev_clear[2], prev_clear[3]);
            if scissor {
                self.gl.Enable(gl::SCISSOR_TEST);
            }
            self.gl.BindFramebuffer(gl::DRAW_FRAMEBUFFER, prev_draw_fbo as _);
            assert_eq!(self.gl.GetError(), 0);
        }
    }

    pub fn new(options: &RendererOptions, connection: &Connection, window: &Window, clear_colour: Colour) -> Result<Self, String> {
        unsafe {
            let imp = native_gl::PlatformImpl::new(connection, window)?;

            // gl function pointers
            let gl = gl::Gl::load_with(native_gl::PlatformImpl::get_function_loader()?);
            native_gl::PlatformImpl::clean_function_loader();

            // debug print
            let ver_str = CStr::from_ptr(gl.GetString(gl::VERSION).cast()).to_str().unwrap();
            let vendor_str = CStr::from_ptr(gl.GetString(gl::VENDOR).cast()).to_str().unwrap();
            eprintln!("creating graphics context\n  > GL_VERSION: \"{}\"\n  > GL_VENDOR: \"{}\"", ver_str, vendor_str);

            let mut v_maj: GLint = 0;
            let mut v_min: GLint = 0;
            gl.GetIntegerv(gl::MAJOR_VERSION, &mut v_maj);
            gl.GetIntegerv(gl::MINOR_VERSION, &mut v_min);
            let required = if GLES { (3, 0) } else { OPENGL_VERSION };
            assert!(
                (v_maj == required.0 && v_min >= required.1) || v_maj > required.0,
                "OpenGL{} version {}.{} or later is required, but found version {}.{}",
                if GLES { " ES" } else { "" },
                required.0,
                required.1,
                v_maj,
                v_min
            );

            imp.set_swap_interval(if options.vsync { 1 } else { 0 });
            let zbuf_format = if options.zbuf_24 { gl::DEPTH_COMPONENT24 } else { gl::DEPTH_COMPONENT16 } as GLint;

            // Compile vertex shader
            let vertex_shader = gl.CreateShader(gl::VERTEX_SHADER);
            set_shader_source(&gl, vertex_shader, VERTEX_SHADER_SOURCE);
            gl.CompileShader(vertex_shader);

            // Check for vertex shader compile errors
            let mut success = gl::FALSE as GLint;
            gl.GetShaderiv(vertex_shader, gl::COMPILE_STATUS, &mut success);
            if success != gl::TRUE as GLint {
                return Err(shader_info_log(&gl, "vertex", vertex_shader))
            }

            // Compile fragment shader
            let fragment_shader = gl.CreateShader(gl::FRAGMENT_SHADER);
            set_shader_source(&gl, fragment_shader, FRAGMENT_SHADER_SOURCE);
            gl.CompileShader(fragment_shader);

            // Check for fragment shader compile errors
            gl.GetShaderiv(fragment_shader, gl::COMPILE_STATUS, &mut success);
            if success != gl::TRUE as GLint {
                return Err(shader_info_log(&gl, "fragment", fragment_shader))
            }

            // Link shaders
            let program = gl.CreateProgram();
            gl.AttachShader(program, vertex_shader);
            gl.AttachShader(program, fragment_shader);
            gl.LinkProgram(program);

            // Check for linking errors
            // TODO: generalize this like with shader info logs!! please!!!
            gl.GetProgramiv(program, gl::LINK_STATUS, &mut success);
            if success != gl::TRUE as GLint {
                let mut info_len: GLint = 0;
                gl.GetProgramiv(program, gl::INFO_LOG_LENGTH, &mut info_len);
                let mut info = vec![0u8; info_len as usize];
                gl.GetProgramInfoLog(program, info_len as GLsizei, ptr::null_mut(), info.as_mut_ptr() as *mut GLchar);
                info.set_len((info_len - 1) as usize); // ignore null for str::from_utf8
                return Err(format!(
                    "Failed to link shaders, compiler output:\n{}",
                    std::str::from_utf8(&info).unwrap_or("<INVALID UTF-8>")
                ))
            }
            gl.DeleteShader(vertex_shader);
            gl.DeleteShader(fragment_shader);

            let plain_program = direct3d::plain_program(&gl, false, false)?;

            // set up vertex array
            let mut vao = 0;
            gl.GenVertexArrays(1, &mut vao);
            gl.BindVertexArray(vao);

            // Enable and disable GL features
            gl.Enable(gl::SCISSOR_TEST);
            // gl::Enable(gl::TEXTURE_2D);
            gl.Disable(gl::CULL_FACE);
            gl.Enable(gl::BLEND);
            gl.Disable(gl::DEPTH_TEST);

            gl.BlendFunc(gl::SRC_ALPHA, gl::ONE_MINUS_SRC_ALPHA);

            gl.DepthFunc(gl::LEQUAL);

            // Use DX provoking vertex convention
            // (OpenGL ES always uses the last vertex; this only affects flat shading of 3D models)
            if !GLES {
                gl.ProvokingVertex(gl::FIRST_VERTEX_CONVENTION);
            }

            // Create and bind the VBO once
            let mut commands_vbo: GLuint = 0;
            gl.GenBuffers(1, &mut commands_vbo);
            gl.BindBuffer(gl::ARRAY_BUFFER, commands_vbo);

            set_vertex_format(&gl);

            // Use program
            gl.UseProgram(program);

            // Configure gl::ReadPixels() to read from the back buffer
            gl.ReadBuffer(gl::BACK);

            // Configure gl::ReadPixels() to align to 1 byte
            gl.PixelStorei(gl::PACK_ALIGNMENT, 1);

            // Create framebuffer
            let (mut framebuffer_texture, mut framebuffer_zbuf, mut framebuffer_fbo) = (0, 0, 0);
            gl.GenTextures(1, &mut framebuffer_texture);
            gl.BindTexture(gl::TEXTURE_2D, framebuffer_texture);
            gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::LINEAR as _);
            gl.TexImage2D(
                gl::TEXTURE_2D,      // target
                0,                   // level
                gl::RGBA as _,       // internalformat
                options.size.0 as _, // width
                options.size.1 as _, // height
                0,                   // border ("must be 0")
                gl::RGBA,            // format
                gl::UNSIGNED_BYTE,   // type
                ptr::null(),         // data
            );
            gl.GenTextures(1, &mut framebuffer_zbuf);
            gl.BindTexture(gl::TEXTURE_2D, framebuffer_zbuf);
            depth_tex_image(&gl, zbuf_format, options.size.0 as _, options.size.1 as _, None);
            gl.GenFramebuffers(1, &mut framebuffer_fbo);
            gl.BindFramebuffer(gl::FRAMEBUFFER, framebuffer_fbo);
            gl.FramebufferTexture2D(
                gl::READ_FRAMEBUFFER,
                gl::COLOR_ATTACHMENT0,
                gl::TEXTURE_2D,
                framebuffer_texture,
                0,
            );
            gl.FramebufferTexture2D(gl::READ_FRAMEBUFFER, gl::DEPTH_ATTACHMENT, gl::TEXTURE_2D, framebuffer_zbuf, 0);

            // setup uniform buffer for render state
            let loc_state = 1;
            let ind = gl.GetUniformBlockIndex(program, b"RenderState\0".as_ptr().cast());
            assert_ne!(ind, gl::INVALID_INDEX);
            gl.UniformBlockBinding(program, ind, loc_state);
            let mut buf_state: GLuint = 0;
            gl.GenBuffers(1, &mut buf_state);
            gl.BindBufferBase(gl::UNIFORM_BUFFER, loc_state, buf_state);
            assert_eq!(gl.GetError(), 0);

            // Create Renderer
            let mut renderer = Self {
                imp,
                //program,
                vertex_array: vao,
                vertex_buffer: commands_vbo,
                plain_program,
                current_program: Cell::new(program),
                model_copies: HashMap::new(),
                frames: 0,
                atlas_packers: vec![],
                texture_ids: vec![],
                zbuf_ids: vec![],
                fbo_ids: vec![],
                texture_rects: vec![],
                stock_texture_count: 0,
                stock_atlas_count: 0,
                current_atlas: 0,
                framebuffer: Framebuffer { texture: framebuffer_texture, zbuf: framebuffer_zbuf, fbo: framebuffer_fbo },
                stored_framebuffer: None,
                zbuf_format,
                zbuf_trashed: false,
                white_pixel: Default::default(),
                vertex_queue: Vec::with_capacity(1536),
                queue_type: PrimitiveShape::Triangle,
                queue_render_state: RenderState {
                    interpolate_pixels: options.interpolate_pixels.into(),
                    ..Default::default()
                },
                next_render_state: RenderState {
                    interpolate_pixels: options.interpolate_pixels.into(),
                    ..Default::default()
                },
                render_state_updated: false,
                circle_precision: 24,
                using_3d: false,
                perspective: false,
                depth: 0.0,
                primitive_2d: PrimitiveBuilder::new(Default::default(), PrimitiveType::PointList, false),
                primitive_3d: PrimitiveBuilder::new(Default::default(), PrimitiveType::PointList, false),

                loc_gm81_normalize: gl.GetUniformLocation(program, b"gm81_normalize\0".as_ptr().cast()),
                loc_tex: gl.GetUniformLocation(program, b"tex\0".as_ptr().cast()),
                buf_state,

                tex_sizes: HashMap::new(),
                viewport: [0, 0, options.size.0 as _, options.size.1 as _],

                program,
                custom_shaders: Vec::new(),
                custom_shader: None,

                studio: false,
                line_matrix: false,
                snapshot: None,
                direct3d: None,
                region: None,
                target: None,
                matrix_outdated: false,

                gl,
            };
            // Make the GL viewport match the one recorded above
            renderer.gl.Viewport(0, 0, options.size.0 as _, options.size.1 as _);
            renderer.remember_texture_size(framebuffer_texture, options.size.0 as _, options.size.1 as _);
            assert_eq!(renderer.gl.GetError(), 0);

            // default uniform values
            renderer.gl.Uniform1i(renderer.loc_gm81_normalize, options.normalize_normals as _);
            renderer.gl.Uniform1i(renderer.loc_tex, 0 as _);
            renderer.gl.BindBuffer(gl::UNIFORM_BUFFER, renderer.buf_state);
            renderer.gl.BufferData(
                gl::UNIFORM_BUFFER,
                offset_of!(RenderState, end_of_uniform) as _,
                (&renderer.queue_render_state as *const RenderState).cast(),
                gl::STATIC_DRAW,
            );
            assert_eq!(renderer.gl.GetError(), 0);

            // Start first frame
            renderer.setup_frame(clear_colour);

            // verify it actually worked
            match renderer.gl.GetError() {
                0 => Ok(renderer),
                err => Err(format!("Failed to fully initialize OpenGL! (OpenGL code {})", err)),
            }
        }
    }

    /// Remembers the size of a colour texture that was just (re)defined, for `bound_texture_size`.
    fn remember_texture_size(&mut self, texture: GLuint, width: GLint, height: GLint) {
        if GLES {
            self.tex_sizes.insert(texture, (width, height));
        }
    }

    /// Returns the size of `texture`, which must currently be bound to TEXTURE_2D.
    /// OpenGL ES 3.0 has no glGetTexLevelParameteriv, so there the size remembered at creation is used.
    unsafe fn bound_texture_size(&self, texture: GLuint) -> (GLint, GLint) {
        if GLES {
            self.tex_sizes.get(&texture).copied().unwrap_or((0, 0))
        } else {
            let (mut width, mut height) = (0, 0);
            self.gl.GetTexLevelParameteriv(gl::TEXTURE_2D, 0, gl::TEXTURE_WIDTH, &mut width);
            self.gl.GetTexLevelParameteriv(gl::TEXTURE_2D, 0, gl::TEXTURE_HEIGHT, &mut height);
            (width, height)
        }
    }

    /// Copies the finished frame to the window's back buffer, at (`w_x`, `w_y`) and `w_w` by `w_h` pixels in it, on
    /// black. Part of `present`.
    unsafe fn blit_to_window(&mut self, fb_width: GLint, fb_height: GLint, (w_x, w_y, w_w, w_h): (i32, i32, i32, i32)) {
        // On Intel, glBlitFrameBuffer just does nothing if the scissor box is too big, which it
        // very well could be. So just disable the scissor test for now.
        self.gl.Disable(gl::SCISSOR_TEST);

        // Remember old framebuffer so we can rebind it after we're done
        let mut fb_old = 0;
        self.gl.GetIntegerv(gl::DRAW_FRAMEBUFFER_BINDING, &mut fb_old);
        assert_eq!(self.gl.GetError(), 0);

        // Draw framebuffer to screen
        self.gl.BindFramebuffer(gl::DRAW_FRAMEBUFFER, 0);
        assert_eq!(self.gl.GetError(), 0);
        self.clear_view((0.0, 0.0, 0.0).into(), 1.0); // to avoid weird strobe lights (???)
        assert_eq!(self.gl.GetError(), 0);
        self.gl.BindFramebuffer(gl::READ_FRAMEBUFFER, self.framebuffer.fbo);
        assert_eq!(self.gl.GetError(), 0);
        self.gl.BlitFramebuffer(
            0,
            fb_height,
            fb_width,
            0,
            w_x,
            w_y,
            w_x + w_w,
            w_y + w_h,
            gl::COLOR_BUFFER_BIT,
            if self.next_render_state.interpolate_pixels.into() { gl::LINEAR } else { gl::NEAREST },
        );
        assert_eq!(self.gl.GetError(), 0);
        self.gl.BindFramebuffer(gl::DRAW_FRAMEBUFFER, fb_old as u32);
        assert_eq!(self.gl.GetError(), 0);

        self.gl.Enable(gl::SCISSOR_TEST);

        assert_eq!(self.gl.GetError(), 0);
    }

    /// IWannaOpen: makes sure there's a `snapshot` of this size
    unsafe fn prepare_snapshot(&mut self, size: (GLint, GLint)) {
        if self.snapshot.as_ref().map_or(false, |s| s.size == size) {
            return
        }
        if let Some(old) = self.snapshot.take() {
            self.gl.DeleteFramebuffers(1, &old.fbo);
            self.gl.DeleteTextures(1, &old.texture);
            self.gl.DeleteBuffers(1, &old.buffer);
        }
        let mut new = Snapshot { texture: 0, fbo: 0, buffer: 0, size, waiting: false };
        self.gl.GenTextures(1, &mut new.texture);
        self.gl.BindTexture(gl::TEXTURE_2D, new.texture);
        self.gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::LINEAR as _);
        self.gl.TexImage2D(
            gl::TEXTURE_2D,
            0,
            gl::RGBA as _,
            size.0,
            size.1,
            0,
            gl::RGBA,
            gl::UNSIGNED_BYTE,
            ptr::null(),
        );
        self.gl.GenFramebuffers(1, &mut new.fbo);
        self.gl.BindFramebuffer(gl::READ_FRAMEBUFFER, new.fbo);
        self.gl.FramebufferTexture2D(
            gl::READ_FRAMEBUFFER,
            gl::COLOR_ATTACHMENT0,
            gl::TEXTURE_2D,
            new.texture,
            0,
        );
        self.gl.GenBuffers(1, &mut new.buffer);
        self.gl.BindBuffer(gl::PIXEL_PACK_BUFFER, new.buffer);
        self.gl.BufferData(gl::PIXEL_PACK_BUFFER, (size.0 * size.1 * 4) as _, ptr::null(), gl::STREAM_READ);
        self.gl.BindBuffer(gl::PIXEL_PACK_BUFFER, 0);
        self.snapshot = Some(new);
    }

    fn setup_frame(&mut self, clear_colour: Colour) {
        unsafe {
            // get framebuffer size
            self.gl.BindTexture(gl::TEXTURE_2D, self.framebuffer.texture);
            let (width, height) = self.bound_texture_size(self.framebuffer.texture);
            // set view
            self.set_view(0.0, 0.0, width.into(), height.into(), 0.0, 0, 0, width, height);
            // clear screen
            self.clear_view(clear_colour, 1.0);
        }
    }

    fn get_rect_mut(&mut self, id: AtlasRef) -> Option<&mut AtlasRect> {
        id.0.try_into()
            .ok()
            .and_then(move |id: usize| self.texture_rects.get_mut(id))
            .and_then(|o: &mut Option<AtlasRect>| o.as_mut())
    }

    /// Updates the renderer state.
    /// Call this before doing any drawing.
    fn update_render_state(&mut self) {
        if self.render_state_updated
            && (self.matrix_outdated || self.queue_render_state != self.next_render_state)
        {
            self.flush_queue();
            // update the viewproj matrix before doing any cloning
            if self.matrix_outdated
                || self.queue_render_state.view_matrix != self.next_render_state.view_matrix
                || self.queue_render_state.proj_matrix != self.next_render_state.proj_matrix
            {
                self.next_render_state.update_matrix(self.viewport, self.studio);
                self.matrix_outdated = false;
            }

            let mut old_render_state = self.next_render_state.clone();
            std::mem::swap(&mut old_render_state, &mut self.queue_render_state);
            self.render_state_updated = false;
            let alpha_blending = self.next_render_state.alpha_blending;
            let blend_mode = self.next_render_state.blend_mode;
            let depth_test = self.next_render_state.depth_test;
            let write_depth = self.next_render_state.write_depth;
            let culling = self.next_render_state.culling;
            let colour_mask = self.next_render_state.colour_mask;
            unsafe {
                if old_render_state.alpha_blending != alpha_blending {
                    if alpha_blending.into() {
                        self.gl.Enable(gl::BLEND);
                    } else {
                        self.gl.Disable(gl::BLEND);
                    }
                }
                if old_render_state.blend_mode != blend_mode {
                    self.apply_blend_mode(blend_mode);
                }
                if old_render_state.depth_test != depth_test {
                    if depth_test.into() {
                        self.gl.Enable(gl::DEPTH_TEST);
                    } else {
                        self.gl.Disable(gl::DEPTH_TEST);
                    }
                }
                if old_render_state.culling != culling {
                    if culling {
                        self.gl.Enable(gl::CULL_FACE);
                    } else {
                        self.gl.Disable(gl::CULL_FACE);
                    }
                }
                if old_render_state.colour_mask != colour_mask {
                    let [r, g, b, a] = colour_mask;
                    self.gl.ColorMask(r as _, g as _, b as _, a as _);
                }
                if old_render_state.write_depth != write_depth {
                    self.gl.DepthMask(write_depth as _);
                }

                self.gl.BindBuffer(gl::UNIFORM_BUFFER, self.buf_state);
                self.gl.BufferData(
                    gl::UNIFORM_BUFFER,
                    offset_of!(RenderState, end_of_uniform) as _,
                    (&self.queue_render_state as *const RenderState).cast(),
                    gl::STATIC_DRAW,
                );
                assert_eq!(self.gl.GetError(), 0);
            }
            self.line_matrix = false;
        }
    }

    /// Alphas can have a way to blend of their own with GameMaker 8.2's extensions (IWannaOpen)
    fn apply_blend_mode(&self, (src, dst): (BlendType, BlendType)) {
        unsafe {
            match self.separate_alpha_blend() {
                Some((alpha_src, alpha_dst)) => {
                    self.gl.BlendFuncSeparate(src.into(), dst.into(), alpha_src.into(), alpha_dst.into())
                },
                None => self.gl.BlendFunc(src.into(), dst.into()),
            }
        }
    }

    /// IWannaOpen: remembers where the viewport is now
    fn viewport_set(&mut self, viewport: [GLint; 4]) {
        if self.viewport != viewport {
            self.viewport = viewport;
            self.matrix_outdated = true;
            self.render_state_updated = true;
        }
    }

    /// IWannaOpen: gives the GPU the matrix that GameMaker: Studio's lines and points, or its other shapes, need
    fn set_line_matrix(&mut self, lines: bool) {
        let mut matrix = self.queue_render_state.viewproj_matrix;
        if lines {
            let right = 2.0 * STUDIO_LINE_NUDGE.0 / f64::from(self.viewport[2]);
            let down = 2.0 * STUDIO_LINE_NUDGE.1 / f64::from(self.viewport[3]);
            for row in matrix.chunks_exact_mut(4) {
                row[0] += right as f32 * row[3];
                row[1] -= down as f32 * row[3];
            }
        }
        unsafe {
            self.gl.BindBuffer(gl::UNIFORM_BUFFER, self.buf_state);
            self.gl.BufferSubData(
                gl::UNIFORM_BUFFER,
                offset_of!(RenderState, viewproj_matrix) as _,
                size_of::<[f32; 16]>() as _,
                matrix.as_ptr().cast(),
            );
        }
        self.line_matrix = lines;
    }

    fn setup_queue(&mut self, atlas_id: u32, queue_type: PrimitiveShape) {
        self.update_render_state();
        if atlas_id != self.current_atlas || self.queue_type != queue_type {
            self.flush_queue();
            self.current_atlas = atlas_id;
            self.queue_type = queue_type;
        }
    }

    /// IWannaOpen: where a shape's corner goes: a pixel further right and down in GameMaker: Studio
    fn shape_point(&self, x: f64, y: f64) -> (f64, f64) {
        if self.studio { (x + 1.0, y + 1.0) } else { (x, y) }
    }

    fn push_primitive(&mut self, builder: &PrimitiveBuilder) {
        self.setup_queue(builder.get_atlas_id(), builder.get_shape());
        let start = self.vertex_queue.len();
        queue_vertices(&mut self.vertex_queue, builder.get_vertices(), self.studio);
        if !builder.is_textured() && self.marks_untextured() {
            mark_untextured(&mut self.vertex_queue[start..]);
        }
    }

    /// IWannaOpen: whether vertices without a texture lose their coordinates (see `mark_untextured`). That's only done
    /// when it matters, as shaders made for GameMaker 8.2 can use them. GameMaker: Studio's are told by it, too.
    fn marks_untextured(&self) -> bool {
        self.studio || !bool::from(self.next_render_state.texture_blend)
    }

    /// Sets everything for drawing something with a texture from this atlas
    fn prepare_drawing(&mut self, atlas_id: u32, shape: PrimitiveShape) {
        let lines = self.studio && !matches!(shape, PrimitiveShape::Triangle);
        if lines != self.line_matrix {
            self.set_line_matrix(lines);
        }
        self.prepare_direct3d(atlas_id, matches!(shape, PrimitiveShape::Point));
        self.choose_program(self.is_plain());

        unsafe {
            // if something else broke check here just in case
            match self.gl.GetError() {
                0 => (),
                err => panic!("OpenGL threw an error somewhere (error code {})", err),
            }

            self.gl.BindTexture(gl::TEXTURE_2D, self.texture_ids[atlas_id as usize].unwrap());
            let filter_mode = if self.queue_render_state.interpolate_pixels.into() { gl::LINEAR } else { gl::NEAREST };
            self.gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, filter_mode as _);
            self.gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MAG_FILTER, filter_mode as _);
        }
    }

    /// IWannaOpen: whether what's drawn next needs nothing that PLAIN's shaders leave out
    fn is_plain(&self) -> bool {
        let state = &self.queue_render_state;
        [state.texture_repeat, state.fog_enabled, state.depth_test, state.lighting] == [GLBool::False; 4]
            && state.texture_blend == GLBool::True
            && self.direct3d.as_ref().map_or(true, |d| d.is_plain())
    }

    /// IWannaOpen: switches to the program for what's drawn next: the game's own one, if it has set any
    fn choose_program(&self, plain: bool) {
        let program = match self.custom_shader {
            Some(i) => Some(self.custom_shaders[i].program),
            None => self.direct3d.as_ref().and_then(|d| d.program),
        };
        let program = program.unwrap_or(if plain { self.plain_program } else { self.program });
        if self.current_program.replace(program) != program {
            unsafe {
                self.gl.UseProgram(program);
            }
        }
    }

    /// IWannaOpen: draws a model from its copy in graphics memory, which is made if there isn't one. What all of a
    /// model's vertices share comes from outside of it: their texture's place in the atlas, or that they have none.
    fn draw_model_copy(&mut self, number: u64, buf: &VertexBuffer, atlas: AtlasRect, marked: bool) {
        let array = match self.model_copies.get_mut(&number) {
            Some(copy) => {
                copy.used = self.frames;
                copy.array
            },
            None => {
                let copy = unsafe { self.copy_model(buf) };
                let array = copy.array;
                self.model_copies.insert(number, copy);
                array
            },
        };
        let mut start = 0;
        for (shape, vertices) in [
            (PrimitiveShape::Point, &buf.points),
            (PrimitiveShape::Line, &buf.lines),
            (PrimitiveShape::Triangle, &buf.tris),
        ] {
            let count = vertices.len() as GLsizei;
            if count > 0 {
                self.prepare_drawing(atlas.atlas_id, shape);
                let [x, y, w, h]: [f32; 4] = atlas.into();
                unsafe {
                    self.gl.BindVertexArray(array);
                    self.gl.VertexAttrib4f(4, x, y, w, h);
                    if marked {
                        self.gl.DisableVertexAttribArray(2);
                        self.gl.VertexAttrib4f(2, f32::NAN, f32::NAN, 0.0, 1.0);
                    }
                    self.gl.DrawArrays(shape.into(), start, count);
                    if marked {
                        self.gl.EnableVertexAttribArray(2);
                    }
                    self.gl.BindVertexArray(self.vertex_array);
                }
            }
            start += count;
        }
    }

    unsafe fn copy_model(&self, buf: &VertexBuffer) -> ModelCopy {
        let mut copy = ModelCopy { array: 0, buffer: 0, used: self.frames };
        let parts = [&buf.points[..], &buf.lines, &buf.tris];
        self.gl.GenVertexArrays(1, &mut copy.array);
        self.gl.GenBuffers(1, &mut copy.buffer);
        self.gl.BindVertexArray(copy.array);
        self.gl.BindBuffer(gl::ARRAY_BUFFER, copy.buffer);
        let size = parts.iter().map(|part| size_of_val(*part)).sum::<usize>();
        self.gl.BufferData(gl::ARRAY_BUFFER, size as _, ptr::null(), gl::STATIC_DRAW);
        let mut start = 0;
        for part in parts.into_iter().filter(|part| !part.is_empty()) {
            self.gl.BufferSubData(gl::ARRAY_BUFFER, start as _, size_of_val(part) as _, part.as_ptr().cast());
            start += size_of_val(part);
        }
        set_vertex_format(&self.gl);
        self.gl.DisableVertexAttribArray(4);
        self.gl.BindVertexArray(self.vertex_array);
        self.gl.BindBuffer(gl::ARRAY_BUFFER, self.vertex_buffer);
        assert_eq!(self.gl.GetError(), 0);
        copy
    }

    /// IWannaOpen: deletes the copies of models that aren't drawn any more
    fn forget_model_copies(&mut self) {
        let (gl, frames) = (&self.gl, self.frames);
        self.model_copies.retain(|_, copy| {
            let kept = frames.wrapping_sub(copy.used) < COPY_KEPT;
            if !kept {
                unsafe {
                    gl.DeleteVertexArrays(1, &copy.array);
                    gl.DeleteBuffers(1, &copy.buffer);
                }
            }
            kept
        });
    }

    fn draw_buffer(&mut self, atlas_id: u32, shape: PrimitiveShape, buffer: &[Vertex]) {
        if buffer.is_empty() {
            return
        }
        // IWannaOpen: triangles that GameMaker 8.2's extensions only show the edges or corners of
        let corners;
        let (shape, buffer) = match self.unusual_fill() {
            Some(fill) if matches!(shape, PrimitiveShape::Triangle) => {
                if fill == Fill::Points {
                    (PrimitiveShape::Point, buffer)
                } else {
                    corners = buffer
                        .chunks_exact(3)
                        .flat_map(|t| [t[0], t[1], t[1], t[2], t[2], t[0]])
                        .collect::<Vec<Vertex>>();
                    (PrimitiveShape::Line, &corners[..])
                }
            },
            _ => (shape, buffer),
        };
        self.prepare_drawing(atlas_id, shape);

        unsafe {
            self.gl.BufferData(
                gl::ARRAY_BUFFER,
                (size_of::<Vertex>() * buffer.len()) as _,
                buffer.as_ptr().cast(),
                gl::STREAM_DRAW,
            );
            assert_eq!(self.gl.GetError(), 0);

            self.gl.DrawArrays(shape.into(), 0, buffer.len() as i32);

            // https://www.khronos.org/opengl/wiki/Buffer_Object_Streaming#Buffer_re-specification
            // https://www.khronos.org/opengl/wiki/Buffer_Object#Invalidation
            self.gl.BufferData(
                gl::ARRAY_BUFFER,
                (size_of::<Vertex>() * buffer.len()) as _,
                ptr::null(),
                gl::STREAM_DRAW,
            );
        }
    }
}

impl RendererTrait for RendererImpl {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn direct3d(&mut self) -> &mut dyn Direct3d {
        self
    }

    fn direct3d_state(&self) -> &dyn Direct3d {
        self
    }

    fn max_texture_size(&self) -> u32 {
        let mut size: GLint = 0;
        unsafe {
            self.gl.GetIntegerv(gl::MAX_TEXTURE_SIZE, &mut size);
            if size == 16384 && CStr::from_ptr(self.gl.GetString(gl::VENDOR).cast()).to_bytes() == b"Intel" {
                // Intel driver bug throws GL_OUT_OF_MEMORY when allocating 16384x16384 texture
                // TODO: find proper fix or maybe allow allocating 16384x8192?
                size = 8192;
            }
            assert_eq!(self.gl.GetError(), 0);
        }
        // Texture atlases are sized in powers of two, but some drivers report a limit that isn't one (the Mali
        // driver on a Pixel 7 reports 16383), so use the biggest power of two within the limit.
        let size = size.max(0) as u32;
        if size.is_power_of_two() { size } else { size.next_power_of_two() / 2 }
    }

    fn push_atlases(&mut self, mut atl: AtlasBuilder) -> Result<(), String> {
        assert!(self.atlas_packers.is_empty(), "atlases should be initialized only once");

        let white_pixel_ref =
            atl.texture(1, 1, 0, 0, Box::new([0xFF, 0xFF, 0xFF, 0xFF])).ok_or("Couldn't pack white_pixel")?;
        let (packers, mut sprites) = atl.into_inner();
        self.white_pixel = sprites[white_pixel_ref.0 as usize].0;

        // update primitive buffers with white pixel
        self.reset_primitive_2d(PrimitiveType::PointList, None);
        self.reset_primitive_3d(PrimitiveType::PointList, None);

        unsafe {
            let textures: Vec<GLuint> = {
                let mut buf = vec![0 as GLuint; packers.len()];
                self.gl.GenTextures(buf.len() as _, buf.as_mut_ptr());
                for (i, (tex_id, packer)) in buf.iter().copied().zip(&packers).enumerate() {
                    let (width, height) = packer.size();

                    self.gl.BindTexture(gl::TEXTURE_2D, tex_id);
                    self.current_atlas = i as u32;

                    self.gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::NEAREST as _);
                    self.gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MAG_FILTER, gl::NEAREST as _);
                    self.gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_WRAP_S, gl::REPEAT as _);
                    self.gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_WRAP_T, gl::REPEAT as _);
                    self.gl.TexImage2D(
                        gl::TEXTURE_2D,                          // target
                        0,                                       // level
                        gl::RGBA as _,                           // internalformat
                        width as _,                              // width
                        height as _,                             // height
                        0,                                       // border ("must be 0")
                        if GLES { gl::RGBA } else { gl::BGRA },  // format
                        gl::UNSIGNED_BYTE,                       // type
                        ptr::null(),                             // data
                    );
                    self.remember_texture_size(tex_id, width as _, height as _);
                }
                buf
            };

            // verify it actually worked
            match self.gl.GetError() {
                0 => (),
                err => return Err(format!("Failed to allocate texture on GPU! (OpenGL code {})", err)),
            }

            // upload textures
            for (atl_ref, pixels) in &sprites {
                if self.current_atlas != atl_ref.atlas_id {
                    self.gl.BindTexture(gl::TEXTURE_2D, textures[atl_ref.atlas_id as usize]);
                    self.current_atlas = atl_ref.atlas_id;
                }

                let rgba;
                let (format, data) = if GLES {
                    rgba = bgra_to_rgba(pixels);
                    (gl::RGBA, rgba.as_ptr())
                } else {
                    (gl::BGRA, pixels.as_ptr())
                };
                self.gl.TexSubImage2D(
                    gl::TEXTURE_2D,    // target
                    0,                 // level
                    atl_ref.x as _,    // xoffset
                    atl_ref.y as _,    // yoffset
                    atl_ref.w as _,    // width
                    atl_ref.h as _,    // height
                    format,            // format
                    gl::UNSIGNED_BYTE, // type
                    data as _,         // pixels
                );
            }

            // verify it actually worked
            match self.gl.GetError() {
                0 => (),
                err => return Err(format!("Failed to upload textures to GPU! (OpenGL code {})", err)),
            }

            // generate framebuffers
            let mut fbo_ids = Vec::with_capacity(textures.len());
            for tex_id in &textures {
                let mut fbo = 0;
                self.gl.GenFramebuffers(1, &mut fbo);
                self.gl.BindFramebuffer(gl::READ_FRAMEBUFFER, fbo);
                self.gl.FramebufferTexture2D(gl::READ_FRAMEBUFFER, gl::COLOR_ATTACHMENT0, gl::TEXTURE_2D, *tex_id, 0);
                fbo_ids.push(Some(fbo));
            }
            self.gl.BindFramebuffer(gl::READ_FRAMEBUFFER, self.framebuffer.fbo);

            // verify it actually worked
            match self.gl.GetError() {
                0 => (),
                err => return Err(format!("Failed to generate framebuffers! (OpenGL code {})", err)),
            }

            // store opengl texture handles
            self.texture_ids = textures.iter().map(|t| Some(*t)).collect();
            self.zbuf_ids.resize(self.texture_ids.len(), None);
            self.fbo_ids = fbo_ids;
            self.stock_atlas_count = textures.len() as u32 + 2; // TODO remove +2 when -o works
        }

        // store packers, discard pixeldata
        self.atlas_packers = packers;
        self.texture_rects = sprites.drain(..).map(|(ar, _)| Some(ar)).collect();
        self.stock_texture_count = self.texture_rects.len();

        Ok(())
    }

    fn upload_sprite(
        &mut self,
        data: Box<[u8]>,
        width: i32,
        height: i32,
        origin_x: i32,
        origin_y: i32,
    ) -> Result<AtlasRef, String> {
        let atlas_ref = self.create_surface(width, height, false)?;
        if let Some(rect) = self.get_rect_mut(atlas_ref) {
            rect.origin_x = origin_x as f32 / width as f32;
            rect.origin_y = origin_y as f32 / height as f32;
            let rect = self.get_rect(atlas_ref).unwrap();
            unsafe {
                // store previous
                let mut prev_tex2d = 0;
                self.gl.GetIntegerv(gl::TEXTURE_BINDING_2D, &mut prev_tex2d);

                // upload texture
                self.gl.BindTexture(gl::TEXTURE_2D, self.texture_ids[rect.atlas_id as usize].unwrap());
                self.gl.TexSubImage2D(
                    gl::TEXTURE_2D,     // target
                    0,                  // level
                    rect.x as _,        // xoffset
                    rect.y as _,        // yoffset
                    rect.w as _,        // width
                    rect.h as _,        // height
                    gl::RGBA,           // format
                    gl::UNSIGNED_BYTE,  // type
                    data.as_ptr() as _, // pixels
                );

                // verify it actually worked
                match self.gl.GetError() {
                    0 => (),
                    err => return Err(format!("Failed to upload texture to GPU! (OpenGL code {})", err)),
                }

                // cleanup
                self.gl.BindTexture(gl::TEXTURE_2D, prev_tex2d as _);
                assert_eq!(self.gl.GetError(), 0);
            }
        }
        Ok(atlas_ref)
    }

    fn duplicate_sprite(&mut self, atlas_ref: AtlasRef) -> Result<AtlasRef, String> {
        if let Some(rect) = self.get_rect(atlas_ref).cloned() {
            let sprite = self.create_surface(rect.w, rect.h, false)?;
            let new_rect = self.get_rect_mut(sprite).unwrap();
            new_rect.origin_x = rect.origin_x;
            new_rect.origin_y = rect.origin_y;
            let new_rect = self.get_rect(sprite).unwrap();
            unsafe {
                // store previous
                let mut prev_read_fbo = 0;
                self.gl.GetIntegerv(gl::READ_FRAMEBUFFER_BINDING, &mut prev_read_fbo);
                let mut prev_tex2d = 0;
                self.gl.GetIntegerv(gl::TEXTURE_BINDING_2D, &mut prev_tex2d);

                self.gl.BindFramebuffer(gl::READ_FRAMEBUFFER, self.fbo_ids[rect.atlas_id as usize].unwrap());
                self.gl.BindTexture(gl::TEXTURE_2D, self.texture_ids[new_rect.atlas_id as usize].unwrap());

                self.gl.CopyTexImage2D(gl::TEXTURE_2D, 0, gl::RGBA, rect.x, rect.y, rect.w as _, rect.h as _, 0);

                self.gl.BindFramebuffer(gl::READ_FRAMEBUFFER, prev_read_fbo as _);
                self.gl.BindTexture(gl::TEXTURE_2D, prev_tex2d as _);

                // verify it actually worked
                match self.gl.GetError() {
                    0 => (),
                    err => return Err(format!("Failed to duplicate texture! (OpenGL code {})", err)),
                }
            }
            Ok(sprite)
        } else {
            Ok(AtlasRef(-1))
        }
    }

    fn create_shader(&mut self, vertex: &str, fragment: &str) -> Result<usize, String> {
        unsafe {
            let gl = &self.gl;
            let program = build_program(gl, vertex, fragment)?;

            // The matrices come from OpenGMK's render state, which is at binding 1 (see `new`)
            let block = gl.GetUniformBlockIndex(program, b"RenderState\0".as_ptr().cast());
            if block != u32::MAX {
                gl.UniformBlockBinding(program, block, 1);
            }

            let mut count: GLint = 0;
            gl.GetProgramiv(program, gl::ACTIVE_UNIFORMS, &mut count);
            let mut uniforms = HashMap::new();
            let mut names = HashMap::new();
            for i in 0..count.max(0) as GLuint {
                let mut name = [0u8; 256];
                let (mut len, mut size, mut kind): (GLsizei, GLint, GLenum) = (0, 0, 0);
                gl.GetActiveUniform(program, i, 256, &mut len, &mut size, &mut kind, name.as_mut_ptr().cast());
                let mut name = String::from_utf8_lossy(&name[..len.clamp(0, 256) as usize]).into_owned();
                if name.ends_with("[0]") {
                    name.truncate(name.len() - 3);
                }
                let Ok(cname) = CString::new(name.clone()) else { continue };
                let location = gl.GetUniformLocation(program, cname.as_ptr());
                if location >= 0 {
                    uniforms.insert(location, (kind, size));
                    names.insert(name, location);
                }
            }

            // gm_BaseTexture is the texture being drawn, which is on unit 0
            gl.UseProgram(program);
            if let Some(&location) = names.get("gm_BaseTexture") {
                gl.Uniform1i(location, 0);
            }
            gl.UseProgram(self.current_program.get());
            match gl.GetError() {
                0 => (),
                err => {
                    gl.DeleteProgram(program);
                    return Err(format!("OpenGL error {} while setting up the shader", err))
                },
            }
            self.custom_shaders.push(CustomShader { program, uniforms, names, units: HashMap::new() });
            Ok(self.custom_shaders.len() - 1)
        }
    }

    fn set_shader(&mut self, shader: Option<usize>) {
        let shader = shader.filter(|&i| i < self.custom_shaders.len());
        if shader != self.custom_shader {
            // What's waiting was meant for the old shader
            self.flush_queue();
            self.custom_shader = shader;
            // Uniforms are set for the program that's in use
            self.choose_program(false);
        }
    }

    fn shader_uniform(&self, shader: usize, name: &str) -> i32 {
        self.custom_shaders.get(shader).and_then(|s| s.names.get(name)).copied().unwrap_or(-1)
    }

    fn set_shader_uniform(&mut self, location: i32, values: &[f32]) {
        let Some(&(kind, size)) = self.custom_shader.and_then(|i| self.custom_shaders[i].uniforms.get(&location))
        else {
            return
        };
        // Components per element, and whether they're ints (bools can be set either way)
        let (n, int) = match kind {
            gl::FLOAT => (1, false),
            gl::FLOAT_VEC2 => (2, false),
            gl::FLOAT_VEC3 => (3, false),
            gl::FLOAT_VEC4 | gl::FLOAT_MAT2 => (4, false),
            gl::FLOAT_MAT3 => (9, false),
            gl::FLOAT_MAT4 => (16, false),
            gl::INT | gl::BOOL | gl::SAMPLER_2D | gl::SAMPLER_CUBE => (1, true),
            gl::INT_VEC2 | gl::BOOL_VEC2 => (2, true),
            gl::INT_VEC3 | gl::BOOL_VEC3 => (3, true),
            gl::INT_VEC4 | gl::BOOL_VEC4 => (4, true),
            _ => return,
        };
        let count = ((values.len() + n - 1) / n).clamp(1, size.max(1) as usize);
        let mut padded = values.to_vec();
        padded.resize(count * n, 0.0);
        self.flush_queue();
        let count = count as GLsizei;
        unsafe {
            if int {
                let ints: Vec<GLint> = padded.iter().map(|&v| v as GLint).collect();
                match n {
                    1 => self.gl.Uniform1iv(location, count, ints.as_ptr()),
                    2 => self.gl.Uniform2iv(location, count, ints.as_ptr()),
                    3 => self.gl.Uniform3iv(location, count, ints.as_ptr()),
                    _ => self.gl.Uniform4iv(location, count, ints.as_ptr()),
                }
            } else {
                match kind {
                    gl::FLOAT_MAT2 => self.gl.UniformMatrix2fv(location, count, gl::FALSE, padded.as_ptr()),
                    gl::FLOAT_MAT3 => self.gl.UniformMatrix3fv(location, count, gl::FALSE, padded.as_ptr()),
                    gl::FLOAT_MAT4 => self.gl.UniformMatrix4fv(location, count, gl::FALSE, padded.as_ptr()),
                    _ => match n {
                        1 => self.gl.Uniform1fv(location, count, padded.as_ptr()),
                        2 => self.gl.Uniform2fv(location, count, padded.as_ptr()),
                        3 => self.gl.Uniform3fv(location, count, padded.as_ptr()),
                        _ => self.gl.Uniform4fv(location, count, padded.as_ptr()),
                    },
                }
            }
        }
    }

    fn set_shader_texture(&mut self, location: i32, texture: Option<AtlasRef>) {
        let Some(index) = self.custom_shader else { return };
        if !self.custom_shaders[index].uniforms.contains_key(&location) {
            return
        }
        let texture_id = texture
            .and_then(|t| self.get_rect(t))
            .and_then(|rect| self.texture_ids.get(rect.atlas_id as usize).copied().flatten());
        let units = &mut self.custom_shaders[index].units;
        let next = units.len() as GLuint + 1;
        let unit = *units.entry(location).or_insert(next);
        // OpenGL ES 3.0 promises 16 units for fragment shaders
        if unit >= 16 {
            return
        }
        self.flush_queue();
        unsafe {
            self.gl.ActiveTexture(gl::TEXTURE0 + unit);
            self.gl.BindTexture(gl::TEXTURE_2D, texture_id.unwrap_or(0));
            self.gl.ActiveTexture(gl::TEXTURE0);
            self.gl.Uniform1i(location, unit as GLint);
        }
    }

    fn delete_sprite(&mut self, atlas_ref: AtlasRef) {
        // this only deletes sprites created with upload_sprite
        self.flush_queue();
        self.release_target();
        if let Some(rect) = atlas_ref
            .0
            .try_into()
            .ok()
            .and_then(|id: usize| self.texture_rects.get_mut(id))
            .and_then(|o: &mut Option<AtlasRect>| o.take())
        {
            if rect.atlas_id >= self.stock_atlas_count {
                let tex_id = self.texture_ids[rect.atlas_id as usize].unwrap();
                unsafe {
                    // Don't delete a framebuffer, or its textures, while it's bound (see resize_framebuffer)
                    if let Some(Some(fbo)) = self.fbo_ids.get(rect.atlas_id as usize).copied() {
                        let (mut draw, mut read) = (0, 0);
                        self.gl.GetIntegerv(gl::DRAW_FRAMEBUFFER_BINDING, &mut draw);
                        self.gl.GetIntegerv(gl::READ_FRAMEBUFFER_BINDING, &mut read);
                        if draw as GLuint == fbo {
                            self.gl.BindFramebuffer(gl::DRAW_FRAMEBUFFER, self.framebuffer.fbo);
                        }
                        if read as GLuint == fbo {
                            self.gl.BindFramebuffer(gl::READ_FRAMEBUFFER, self.framebuffer.fbo);
                        }
                    }
                    self.gl.DeleteTextures(1, &tex_id);
                    self.texture_ids[rect.atlas_id as usize] = None;
                    if let Some(Some(zbuf)) = self.zbuf_ids.get(rect.atlas_id as usize) {
                        self.gl.DeleteTextures(1, zbuf);
                        self.zbuf_ids[rect.atlas_id as usize] = None;
                    }
                    if let Some(Some(fbo)) = self.fbo_ids.get(rect.atlas_id as usize) {
                        self.gl.DeleteFramebuffers(1, fbo);
                        self.fbo_ids[rect.atlas_id as usize] = None;
                    }
                    assert_eq!(self.gl.GetError(), 0);
                }
            }
        }
    }

    fn set_vsync(&self, vsync: bool) {
        unsafe { self.imp.set_swap_interval(if vsync { 1 } else { 0 }) };
    }

    fn get_vsync(&self) -> bool {
        unsafe { self.imp.get_swap_interval() != 0 }
    }

    fn wait_vsync(&self) {
        unsafe { self.imp.wait_vsync() }
    }

    fn create_sprite_colour(&mut self, width: i32, height: i32, col: Colour) -> Result<AtlasRef, String> {
        let atlas_ref = self.create_surface(width, height, false)?;
        if let Some(rect) = self.get_rect(atlas_ref) {
            // glClear clears the draw framebuffer, so binding the surface as the read one (as this did) cleared
            // whatever was being drawn to instead (IWannaOpen)
            let fbo = self.fbo_ids[rect.atlas_id as usize].unwrap();
            self.clear_framebuffer(fbo, [col.r as f32, col.g as f32, col.b as f32, 1.0]);
        }
        Ok(atlas_ref)
    }

    fn create_surface(&mut self, width: i32, height: i32, has_zbuffer: bool) -> Result<AtlasRef, String> {
        let atlas_id = if let Some(id) = self.texture_ids.iter().position(|x| x.is_none()) {
            id as u32
        } else {
            self.texture_ids.push(None);
            self.zbuf_ids.push(None);
            self.fbo_ids.push(None);
            self.texture_ids.len() as u32 - 1
        };
        unsafe {
            // store previous
            let mut prev_tex2d = 0;
            self.gl.GetIntegerv(gl::TEXTURE_BINDING_2D, &mut prev_tex2d);
            let mut prev_fbo = 0;
            self.gl.GetIntegerv(gl::READ_FRAMEBUFFER_BINDING, &mut prev_fbo);

            // generate new
            let mut tex_id: GLuint = 0;
            self.gl.GenTextures(1, &mut tex_id);
            self.gl.BindTexture(gl::TEXTURE_2D, tex_id);

            self.gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::NEAREST as _);
            self.gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MAG_FILTER, gl::NEAREST as _);
            self.gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_WRAP_S, gl::REPEAT as _);
            self.gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_WRAP_T, gl::REPEAT as _);

            self.gl.TexImage2D(
                gl::TEXTURE_2D,    // target
                0,                 // level
                gl::RGBA as _,     // internalformat
                width as _,        // width
                height as _,       // height
                0,                 // border ("must be 0")
                gl::RGBA,          // format
                gl::UNSIGNED_BYTE, // type
                ptr::null(),       // data
            );
            self.remember_texture_size(tex_id, width, height);

            // verify it actually worked
            match self.gl.GetError() {
                0 => (),
                err => return Err(format!("Failed to allocate texture on GPU! (OpenGL code {})", err)),
            }

            // generate fbo
            let mut fbo = 0;
            self.gl.GenFramebuffers(1, &mut fbo);
            self.gl.BindFramebuffer(gl::READ_FRAMEBUFFER, fbo);
            self.gl.FramebufferTexture2D(gl::READ_FRAMEBUFFER, gl::COLOR_ATTACHMENT0, gl::TEXTURE_2D, tex_id, 0);
            match self.gl.GetError() {
                0 => (),
                err => return Err(format!("Failed to generate framebuffer! (OpenGL code {})", err)),
            }

            // generate zbuffer if applicable
            if has_zbuffer {
                let mut zbuf_id: GLuint = 0;
                self.gl.GenTextures(1, &mut zbuf_id);
                self.gl.BindTexture(gl::TEXTURE_2D, zbuf_id);
                depth_tex_image(&self.gl, self.zbuf_format, width as _, height as _, None);
                self.gl.FramebufferTexture2D(gl::READ_FRAMEBUFFER, gl::DEPTH_ATTACHMENT, gl::TEXTURE_2D, zbuf_id, 0);
                match self.gl.GetError() {
                    0 => (),
                    err => return Err(format!("Failed to generate depth buffer! (OpenGL code {})", err)),
                }
                // store handle
                self.zbuf_ids[atlas_id as usize] = Some(zbuf_id);
            }

            // store opengl texture handles
            self.texture_ids[atlas_id as usize] = Some(tex_id);
            self.fbo_ids[atlas_id as usize] = Some(fbo);

            // cleanup
            self.gl.BindTexture(gl::TEXTURE_2D, prev_tex2d as _);
            self.gl.BindFramebuffer(gl::READ_FRAMEBUFFER, prev_fbo as _);
            assert_eq!(self.gl.GetError(), 0);

            // What a new texture holds is undefined in OpenGL. Drivers on Windows give a clear one, and games that
            // draw a new surface without clearing it first rely on that, but phones' GPUs can hand back memory
            // that held something else: Escape The Manor's hub was covered in black blocks on a Pixel 7 (IWannaOpen)
            self.clear_framebuffer(fbo, [0.0; 4]);
        }
        let id = self.texture_rects.len() as i32;
        self.texture_rects.push(Some(AtlasRect {
            atlas_id,
            x: 0,
            y: 0,
            w: width,
            h: height,
            origin_x: 0.0,
            origin_y: 0.0,
        }));
        Ok(AtlasRef(id))
    }

    fn set_target(&mut self, atlas_ref: AtlasRef) {
        self.flush_queue();
        self.release_target();
        if let Some((rect, Some(Some(fbo_id)))) =
            self.get_rect(atlas_ref).map(|rect| (rect, self.fbo_ids.get(rect.atlas_id as usize)))
        {
            let AtlasRect { x, y, w, h, .. } = *rect;
            unsafe {
                self.gl.BindFramebuffer(gl::DRAW_FRAMEBUFFER, *fbo_id);
                // set viewport here since set_view doesn't
                self.gl.Viewport(x, y, w, h);
                self.gl.Scissor(x, y, w, h);
                assert_eq!(self.gl.GetError(), 0);
            }
            self.target = Some(atlas_ref);
            self.viewport_set([x, y, w, h]);
            self.set_view(x.into(), y.into(), w.into(), h.into(), 0.0, x, y, w, h);
        }
    }

    fn reset_target(&mut self) {
        self.flush_queue();
        self.release_target();
        self.target = None;
        unsafe {
            self.gl.BindFramebuffer(gl::DRAW_FRAMEBUFFER, self.framebuffer.fbo);

            // reset view
            self.gl.BindTexture(gl::TEXTURE_2D, self.framebuffer.texture);
            let (fb_width, fb_height) = self.bound_texture_size(self.framebuffer.texture);
            assert_eq!(self.gl.GetError(), 0);
            self.set_view(0.0, 0.0, fb_width.into(), fb_height.into(), 0.0, 0, 0, fb_width, fb_height);
        }
    }

    fn copy_surface(
        &mut self,
        dest: AtlasRef,
        mut dest_x: i32,
        mut dest_y: i32,
        src: AtlasRef,
        mut src_x: i32,
        mut src_y: i32,
        mut width: i32,
        mut height: i32,
    ) {
        // IWannaOpen: what's waiting to be drawn may still use either of them as it is now
        self.flush_queue();
        let (src_rect, dest_rect) = match (self.get_rect(src), self.get_rect(dest)) {
            (Some(src), Some(dest)) => (src, dest),
            _ => return,
        };
        // correct coordinates
        if src_x < 0 {
            dest_x -= src_x;
            width += src_x;
            src_x = 0;
        }
        if src_y < 0 {
            dest_y -= src_y;
            height += src_y;
            src_y = 0;
        }
        if src_x + width > src_rect.w {
            width = src_rect.w - src_x;
        }
        if src_y + height > src_rect.h {
            height = src_rect.h - src_y;
        }
        if dest_x < 0 {
            src_x -= dest_x;
            width += dest_x;
            dest_x = 0;
        }
        if dest_y < 0 {
            src_y -= dest_y;
            height += dest_y;
            dest_y = 0;
        }
        if dest_x + width > dest_rect.w {
            width = dest_rect.w - dest_x;
        }
        if dest_y + height > dest_rect.h {
            height = dest_rect.h - dest_y;
        }
        if width > 0 && height > 0 {
            // actual copy
            if let (Some(Some(src_id)), Some(Some(dst_id))) =
                (self.fbo_ids.get(src_rect.atlas_id as usize), self.fbo_ids.get(dest_rect.atlas_id as usize))
            {
                unsafe {
                    // On Intel, glBlitFrameBuffer just does nothing if the scissor box is too big, which it
                    // very well could be. So just disable the scissor test for now.
                    self.gl.Disable(gl::SCISSOR_TEST);

                    // Remember old framebuffer so we can rebind it after we're done
                    let mut fb_old = 0;
                    self.gl.GetIntegerv(gl::DRAW_FRAMEBUFFER_BINDING, &mut fb_old);
                    assert_eq!(self.gl.GetError(), 0);

                    self.gl.BindFramebuffer(gl::DRAW_FRAMEBUFFER, *dst_id);
                    self.gl.BindFramebuffer(gl::READ_FRAMEBUFFER, *src_id);
                    self.gl.BlitFramebuffer(
                        src_x,
                        src_y,
                        src_x + width,
                        src_y + height,
                        dest_x,
                        dest_y,
                        dest_x + width,
                        dest_y + height,
                        gl::COLOR_BUFFER_BIT,
                        gl::NEAREST,
                    );
                    self.gl.BindFramebuffer(gl::DRAW_FRAMEBUFFER, fb_old as u32);

                    self.gl.Enable(gl::SCISSOR_TEST);

                    assert_eq!(self.gl.GetError(), 0);
                }
            }
        }
    }

    fn set_zbuf_trashed(&mut self, trashed: bool) {
        if trashed != self.zbuf_trashed {
            self.flush_queue();
            self.zbuf_trashed = trashed;
            unsafe {
                let mut prev_fbo = 0;
                self.gl.GetIntegerv(gl::READ_FRAMEBUFFER_BINDING, &mut prev_fbo);
                self.gl.BindFramebuffer(gl::READ_FRAMEBUFFER, self.framebuffer.fbo);
                assert_eq!(self.gl.GetError(), 0);
                self.gl.FramebufferTexture2D(
                    gl::READ_FRAMEBUFFER,
                    gl::DEPTH_ATTACHMENT,
                    gl::TEXTURE_2D,
                    if trashed { 0 } else { self.framebuffer.zbuf },
                    0,
                );
                assert_eq!(self.gl.GetError(), 0);
                self.gl.BindFramebuffer(gl::READ_FRAMEBUFFER, prev_fbo as _);
            }
        }
    }

    fn get_zbuf_trashed(&self) -> bool {
        self.zbuf_trashed
    }

    fn resize_framebuffer(&mut self, width: u32, height: u32, store: bool) {
        self.flush_queue();
        unsafe {
            // get old size
            let old_tex = self.framebuffer.texture;
            self.gl.BindTexture(gl::TEXTURE_2D, old_tex);
            let (old_width, old_height) = self.bound_texture_size(old_tex);
            // set up new texture
            self.gl.GenTextures(1, &mut self.framebuffer.texture);
            self.gl.BindTexture(gl::TEXTURE_2D, self.framebuffer.texture);
            self.gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::LINEAR as _);
            self.gl.TexImage2D(
                gl::TEXTURE_2D,    // target
                0,                 // level
                gl::RGBA as _,     // internalformat
                width as _,        // width
                height as _,       // height
                0,                 // border ("must be 0")
                gl::RGBA,          // format
                gl::UNSIGNED_BYTE, // type
                ptr::null(),       // data
            );
            self.remember_texture_size(self.framebuffer.texture, width as _, height as _);
            assert_eq!(self.gl.GetError(), 0);
            // set up new zbuffer
            let old_zbuf = self.framebuffer.zbuf;
            self.gl.GenTextures(1, &mut self.framebuffer.zbuf);
            self.gl.BindTexture(gl::TEXTURE_2D, self.framebuffer.zbuf);
            depth_tex_image(&self.gl, self.zbuf_format, width as _, height as _, None);
            assert_eq!(self.gl.GetError(), 0);
            // set up new fbo
            let old_fbo = self.framebuffer.fbo;
            self.gl.GenFramebuffers(1, &mut self.framebuffer.fbo);
            self.gl.BindFramebuffer(gl::FRAMEBUFFER, self.framebuffer.fbo);
            self.gl.FramebufferTexture2D(
                gl::READ_FRAMEBUFFER,
                gl::COLOR_ATTACHMENT0,
                gl::TEXTURE_2D,
                self.framebuffer.texture,
                0,
            );
            self.gl.FramebufferTexture2D(
                gl::READ_FRAMEBUFFER,
                gl::DEPTH_ATTACHMENT,
                gl::TEXTURE_2D,
                self.framebuffer.zbuf,
                0,
            );
            assert_eq!(self.gl.GetError(), 0);
            // draw old fb onto new
            self.gl.BindFramebuffer(gl::READ_FRAMEBUFFER, old_fbo);
            let copy_width = width.min(old_width as _);
            let copy_height = height.min(old_height as _);
            self.gl.BlitFramebuffer(
                0,
                0,
                copy_width as _,
                copy_height as _,
                0,
                0,
                copy_width as _,
                copy_height as _,
                gl::COLOR_BUFFER_BIT | gl::DEPTH_BUFFER_BIT,
                gl::NEAREST,
            );
            assert_eq!(self.gl.GetError(), 0);
            // Stop reading from the old framebuffer before it may be deleted below. Deleting a bound framebuffer is
            // allowed, but the Android emulator's GL ES driver mishandles it and every framebuffer operation after
            // that fails.
            self.gl.BindFramebuffer(gl::READ_FRAMEBUFFER, self.framebuffer.fbo);
            if store {
                // store old texture and fbo, delete previous stored one
                if let Some(framebuffer) = &self.stored_framebuffer {
                    self.gl.DeleteTextures(1, &framebuffer.texture);
                    self.gl.DeleteTextures(1, &framebuffer.zbuf);
                    self.gl.DeleteFramebuffers(1, &framebuffer.fbo);
                }
                self.stored_framebuffer = Some(Framebuffer { texture: old_tex, zbuf: old_zbuf, fbo: old_fbo });
            } else {
                // delete old texture and fbo
                self.gl.DeleteTextures(1, &old_tex);
                self.gl.DeleteTextures(1, &old_zbuf);
                self.gl.DeleteFramebuffers(1, &old_fbo);
            }
            assert_eq!(self.gl.GetError(), 0);
        }
    }

    fn get_texture_id(&mut self, atl_ref: AtlasRef) -> i32 {
        atl_ref.0
    }

    fn get_texture_from_id(&self, id: i32) -> Option<AtlasRef> {
        Some(AtlasRef(id))
    }

    fn get_texture_rects(&self) -> Vec<Option<AtlasRect>> {
        self.texture_rects[self.stock_texture_count..].to_vec()
    }

    fn set_texture_rects(&mut self, rects: &[Option<AtlasRect>]) {
        self.texture_rects.truncate(self.stock_texture_count);
        self.texture_rects.extend_from_slice(rects);
    }

    fn dump_sprite_part(&self, atlas_ref: AtlasRef, part_x: i32, part_y: i32, part_w: i32, part_h: i32) -> Box<[u8]> {
        let rect = match self.get_rect(atlas_ref) {
            Some(rect) => {
                AtlasRect { x: rect.x + part_x, y: rect.y + part_y, w: part_w, h: part_h, ..*rect }
            },
            None => return Box::new([]),
        };
        unsafe {
            // store read fbo
            let mut prev_read_fbo: GLint = 0;
            self.gl.GetIntegerv(gl::READ_FRAMEBUFFER_BINDING, &mut prev_read_fbo);

            // bind texture fbo
            self.gl.BindFramebuffer(
                gl::READ_FRAMEBUFFER,
                self.fbo_ids[rect.atlas_id as usize].expect("Trying to dump nonexistent sprite"),
            );

            // read data
            let len = (rect.w * rect.h * 4) as usize;
            let mut data: Vec<u8> = Vec::with_capacity(len);
            data.set_len(len);
            self.gl.ReadPixels(rect.x, rect.y, rect.w, rect.h, gl::RGBA, gl::UNSIGNED_BYTE, data.as_mut_ptr().cast());

            assert_eq!(self.gl.GetError(), 0);

            // cleanup
            self.gl.BindFramebuffer(gl::READ_FRAMEBUFFER, prev_read_fbo as GLuint);
            assert_eq!(self.gl.GetError(), 0);

            data.into_boxed_slice()
        }
    }

    fn get_pixels(&self, x: i32, y: i32, w: i32, h: i32) -> Box<[u8]> {
        unsafe {
            let len = (w * h * 4) as usize;
            let mut data: Vec<u8> = Vec::with_capacity(len);
            data.set_len(len);
            self.gl.BindFramebuffer(gl::READ_FRAMEBUFFER, self.framebuffer.fbo);
            self.gl.ReadPixels(x, y, w, h, gl::RGBA, gl::UNSIGNED_BYTE, data.as_mut_ptr().cast());
            assert_eq!(self.gl.GetError(), 0);
            data.into_boxed_slice()
        }
    }

    fn start_snapshot(&mut self, max_width: u32) {
        self.flush_queue();
        unsafe {
            self.gl.BindTexture(gl::TEXTURE_2D, self.framebuffer.texture);
            let (width, height) = self.bound_texture_size(self.framebuffer.texture);
            if width <= 0 || height <= 0 {
                return
            }
            let small_width = width.min(max_width.max(1) as GLint);
            let size = (small_width, (height * small_width / width).max(1));
            self.prepare_snapshot(size);
            let Some(snapshot) = &mut self.snapshot else { return };
            let mut fb_old = 0;
            self.gl.GetIntegerv(gl::DRAW_FRAMEBUFFER_BINDING, &mut fb_old);
            // (The scissor test applies to copying too)
            self.gl.Disable(gl::SCISSOR_TEST);
            self.gl.BindFramebuffer(gl::READ_FRAMEBUFFER, self.framebuffer.fbo);
            self.gl.BindFramebuffer(gl::DRAW_FRAMEBUFFER, snapshot.fbo);
            self.gl.BlitFramebuffer(
                0,
                0,
                width,
                height,
                0,
                0,
                size.0,
                size.1,
                gl::COLOR_BUFFER_BIT,
                gl::LINEAR,
            );
            self.gl.BindFramebuffer(gl::DRAW_FRAMEBUFFER, fb_old as GLuint);
            self.gl.Enable(gl::SCISSOR_TEST);
            // Into a buffer on the GPU's side, so that nothing has to wait for it
            self.gl.BindFramebuffer(gl::READ_FRAMEBUFFER, snapshot.fbo);
            self.gl.BindBuffer(gl::PIXEL_PACK_BUFFER, snapshot.buffer);
            self.gl.ReadPixels(0, 0, size.0, size.1, gl::RGBA, gl::UNSIGNED_BYTE, ptr::null_mut());
            self.gl.BindBuffer(gl::PIXEL_PACK_BUFFER, 0);
            self.gl.BindFramebuffer(gl::READ_FRAMEBUFFER, self.framebuffer.fbo);
            snapshot.waiting = true;
            // Nothing the game needs depends on this, so an error only means there's no picture
            if self.gl.GetError() != 0 {
                snapshot.waiting = false;
            }
        }
    }

    fn take_snapshot(&mut self) -> Option<(u32, u32, Box<[u8]>)> {
        let snapshot = self.snapshot.as_mut().filter(|s| s.waiting)?;
        snapshot.waiting = false;
        let (width, height) = snapshot.size;
        let len = (width * height * 4) as usize;
        unsafe {
            self.gl.BindBuffer(gl::PIXEL_PACK_BUFFER, snapshot.buffer);
            let data = self.gl.MapBufferRange(gl::PIXEL_PACK_BUFFER, 0, len as _, gl::MAP_READ_BIT);
            let pixels = (!data.is_null()).then(|| {
                let pixels = std::slice::from_raw_parts(data.cast::<u8>(), len).to_vec().into_boxed_slice();
                self.gl.UnmapBuffer(gl::PIXEL_PACK_BUFFER);
                pixels
            });
            self.gl.BindBuffer(gl::PIXEL_PACK_BUFFER, 0);
            self.gl.GetError();
            Some((width as u32, height as u32, pixels?))
        }
    }

    fn describe(&self) -> String {
        let text = |name: GLenum| unsafe {
            let text = self.gl.GetString(name);
            if text.is_null() { "?".into() } else { CStr::from_ptr(text.cast()).to_string_lossy().into_owned() }
        };
        // Textures made from the game's own images are "stock"; the rest were made while it runs
        let textures = self.texture_ids.iter().flatten().count();
        let stock = (self.stock_atlas_count as usize).saturating_sub(2); // see where it's set
        format!(
            "{} / {} / {}; largest texture {}; {} textures, {} of them made since the start; {} images",
            text(gl::RENDERER),
            text(gl::VENDOR),
            text(gl::VERSION),
            self.max_texture_size(),
            textures,
            textures.saturating_sub(stock),
            self.texture_rects.iter().flatten().count(),
        )
    }

    fn stored_pixels(&self) -> Box<[u8]> {
        let fb = self.stored_framebuffer.unwrap_or(self.framebuffer);
        unsafe {
            let (width, height) = self.stored_size();
            let len = (width * height * 4) as usize;
            let mut data: Vec<u8> = Vec::with_capacity(len);
            data.set_len(len);
            self.gl.BindFramebuffer(gl::READ_FRAMEBUFFER, fb.fbo);
            self.gl.ReadPixels(0, 0, width as _, height as _, gl::RGBA, gl::UNSIGNED_BYTE, data.as_mut_ptr().cast());
            assert_eq!(self.gl.GetError(), 0);
            data.into_boxed_slice()
        }
    }

    fn stored_zbuffer(&self) -> Box<[f32]> {
        let fb = self.stored_framebuffer.unwrap_or(self.framebuffer);
        unsafe {
            if GLES {
                // Depth can't be read back on OpenGL ES 3.0. The zbuffer has the size of its colour texture.
                let (width, height) = self.tex_sizes.get(&fb.texture).copied().unwrap_or((0, 0));
                return vec![1.0; (width * height) as usize].into_boxed_slice()
            }
            self.gl.BindTexture(gl::TEXTURE_2D, fb.zbuf);
            let mut width = 0;
            let mut height = 0;
            self.gl.GetTexLevelParameteriv(gl::TEXTURE_2D, 0, gl::TEXTURE_WIDTH, &mut width);
            self.gl.GetTexLevelParameteriv(gl::TEXTURE_2D, 0, gl::TEXTURE_HEIGHT, &mut height);
            let len = (width * height) as usize;
            let mut data: Vec<f32> = Vec::with_capacity(len);
            data.set_len(len);
            self.gl.GetTexImage(gl::TEXTURE_2D, 0, gl::DEPTH_COMPONENT, gl::FLOAT, data.as_mut_ptr().cast());
            data.into_boxed_slice()
        }
    }

    fn set_stored(&mut self, rgba: Box<[u8]>, zbuf: Box<[f32]>, fb_w: u32, fb_h: u32) {
        unsafe {
            let mut fbo = 0;
            let mut texture = 0;
            let mut zbuffer = 0;
            self.gl.GenFramebuffers(1, &mut fbo);
            self.gl.GenTextures(1, &mut texture);
            self.gl.GenTextures(1, &mut zbuffer);

            assert_eq!(self.gl.GetError(), 0);

            self.gl.BindTexture(gl::TEXTURE_2D, texture);
            assert_eq!(self.gl.GetError(), 0);
            self.gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::LINEAR as _);
            assert_eq!(self.gl.GetError(), 0);
            self.gl.TexImage2D(
                gl::TEXTURE_2D,
                0,
                gl::RGBA as _,
                fb_w as _,
                fb_h as _,
                0,
                gl::RGBA,
                gl::UNSIGNED_BYTE,
                rgba.as_ptr().cast(),
            );
            self.remember_texture_size(texture, fb_w as _, fb_h as _);

            assert_eq!(self.gl.GetError(), 0);

            self.gl.BindTexture(gl::TEXTURE_2D, zbuffer);
            depth_tex_image(&self.gl, self.zbuf_format, fb_w as _, fb_h as _, Some(&zbuf));

            assert_eq!(self.gl.GetError(), 0);

            self.gl.BindFramebuffer(gl::FRAMEBUFFER, fbo);
            self.gl.FramebufferTexture2D(gl::READ_FRAMEBUFFER, gl::COLOR_ATTACHMENT0, gl::TEXTURE_2D, texture, 0);
            assert_eq!(self.gl.GetError(), 0);
            self.gl.FramebufferTexture2D(gl::READ_FRAMEBUFFER, gl::DEPTH_ATTACHMENT, gl::TEXTURE_2D, zbuffer, 0);

            if let Some(framebuffer) = &self.stored_framebuffer {
                self.gl.DeleteTextures(1, &framebuffer.texture);
                self.gl.DeleteTextures(1, &framebuffer.zbuf);
                self.gl.DeleteFramebuffers(1, &framebuffer.fbo);
            }

            self.stored_framebuffer = Some(Framebuffer { fbo, texture, zbuf: zbuffer });

            assert_eq!(self.gl.GetError(), 0);
        }
    }

    fn dump_dynamic_textures(&self) -> Vec<Option<SavedTexture>> {
        unsafe {
            // store previous
            let mut prev_tex2d = 0;
            self.gl.GetIntegerv(gl::TEXTURE_BINDING_2D, &mut prev_tex2d);

            let mut prev_read_fbo = 0;
            self.gl.GetIntegerv(gl::READ_FRAMEBUFFER_BINDING, &mut prev_read_fbo);

            let mut textures = Vec::with_capacity(self.texture_ids.len() - self.stock_atlas_count as usize);
            for ((tex_id, zbuf_id), fbo_id) in self
                .texture_ids
                .iter()
                .copied()
                .zip(self.zbuf_ids.iter().copied())
                .zip(self.fbo_ids.iter().copied())
                .skip(self.stock_atlas_count as usize)
            {
                textures.push(match tex_id {
                    Some(tex_id) => {
                        self.gl.BindTexture(gl::TEXTURE_2D, tex_id);
                        let (width, height) = self.bound_texture_size(tex_id);
                        let len = (width * height) as usize;
                        let mut pixels: Vec<u8> = Vec::with_capacity(len * 4);
                        pixels.set_len(len * 4);
                        if GLES {
                            // No glGetTexImage on OpenGL ES: read the texture through its framebuffer instead
                            match fbo_id {
                                Some(fbo) => {
                                    self.gl.BindFramebuffer(gl::READ_FRAMEBUFFER, fbo);
                                    self.gl.ReadPixels(0, 0, width, height, gl::RGBA, gl::UNSIGNED_BYTE, pixels.as_mut_ptr().cast());
                                },
                                None => pixels.fill(0),
                            }
                        } else {
                            self.gl.GetTexImage(gl::TEXTURE_2D, 0, gl::RGBA, gl::UNSIGNED_BYTE, pixels.as_mut_ptr().cast());
                        }
                        let zbuf = if GLES {
                            // Depth can't be read back on OpenGL ES 3.0
                            zbuf_id.map(|_| vec![1.0f32; len].into_boxed_slice())
                        } else if let Some(zbuf_id) = zbuf_id {
                            self.gl.BindTexture(gl::TEXTURE_2D, zbuf_id);
                            let mut zbuf: Vec<f32> = Vec::with_capacity(len);
                            zbuf.set_len(len);
                            self.gl.GetTexImage(
                                gl::TEXTURE_2D,
                                0,
                                gl::DEPTH_COMPONENT,
                                gl::FLOAT,
                                zbuf.as_mut_ptr().cast(),
                            );
                            Some(zbuf.into_boxed_slice())
                        } else {
                            None
                        };
                        Some(SavedTexture { width, height, pixels: pixels.into_boxed_slice(), zbuf })
                    },
                    None => None,
                });
            }

            self.gl.BindTexture(gl::TEXTURE_2D, prev_tex2d as _);
            self.gl.BindFramebuffer(gl::READ_FRAMEBUFFER, prev_read_fbo as _);
            assert_eq!(self.gl.GetError(), 0);

            textures
        }
    }

    fn upload_dynamic_textures(&mut self, textures: &[Option<SavedTexture>]) {
        unsafe {
            for tex_id in self.texture_ids.iter_mut().skip(self.stock_atlas_count as usize) {
                if let Some(tex_id) = tex_id.as_ref() {
                    self.gl.DeleteTextures(1, tex_id);
                }
                *tex_id = None;
            }
            self.texture_ids.resize(self.stock_atlas_count as usize + textures.len(), None);
            for fbo_id in self.fbo_ids.iter_mut().skip(self.stock_atlas_count as usize) {
                if let Some(fbo_id) = fbo_id.as_ref() {
                    self.gl.DeleteFramebuffers(1, fbo_id);
                }
                *fbo_id = None;
            }
            self.fbo_ids.resize(self.stock_atlas_count as usize + textures.len(), None);
            for tex_id in self.zbuf_ids.iter_mut().skip(self.stock_atlas_count as usize) {
                if let Some(tex_id) = tex_id.as_ref() {
                    self.gl.DeleteTextures(1, tex_id);
                }
                *tex_id = None;
            }
            self.zbuf_ids.resize(self.stock_atlas_count as usize + textures.len(), None);
            for (i, tex) in textures.iter().enumerate() {
                let i = i + self.stock_atlas_count as usize;
                if let Some(tex) = tex.as_ref() {
                    let mut tex_id = 0;
                    self.gl.GenTextures(1, &mut tex_id);
                    self.gl.BindTexture(gl::TEXTURE_2D, tex_id);

                    self.gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::NEAREST as _);
                    self.gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MAG_FILTER, gl::NEAREST as _);
                    self.gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_WRAP_S, gl::REPEAT as _);
                    self.gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_WRAP_T, gl::REPEAT as _);

                    self.gl.TexImage2D(
                        gl::TEXTURE_2D,
                        0,
                        gl::RGBA as _,
                        tex.width,
                        tex.height,
                        0,
                        gl::RGBA,
                        gl::UNSIGNED_BYTE,
                        tex.pixels.as_ptr().cast(),
                    );
                    self.remember_texture_size(tex_id, tex.width, tex.height);
                    self.texture_ids[i] = Some(tex_id);

                    let mut fbo_id = 0;
                    self.gl.GenFramebuffers(1, &mut fbo_id);
                    self.gl.BindFramebuffer(gl::READ_FRAMEBUFFER, fbo_id);
                    self.gl.FramebufferTexture2D(
                        gl::READ_FRAMEBUFFER,
                        gl::COLOR_ATTACHMENT0,
                        gl::TEXTURE_2D,
                        tex_id,
                        0,
                    );
                    self.fbo_ids[i] = Some(fbo_id);

                    if let Some(zbuf) = tex.zbuf.as_ref() {
                        let mut zbuf_id = 0;
                        self.gl.GenTextures(1, &mut zbuf_id);
                        self.gl.BindTexture(gl::TEXTURE_2D, zbuf_id);
                        depth_tex_image(&self.gl, self.zbuf_format, tex.width, tex.height, Some(zbuf));
                        self.zbuf_ids[i] = Some(zbuf_id);
                        self.gl.FramebufferTexture2D(
                            gl::READ_FRAMEBUFFER,
                            gl::DEPTH_ATTACHMENT,
                            gl::TEXTURE_2D,
                            zbuf_id,
                            0,
                        );
                    }
                }
            }
            self.gl.BindFramebuffer(gl::READ_FRAMEBUFFER, self.framebuffer.fbo);
            assert_eq!(self.gl.GetError(), 0);
        }
    }

    fn get_rect(&self, id: AtlasRef) -> Option<&AtlasRect> {
        id.0.try_into()
            .ok()
            .and_then(|id: usize| self.texture_rects.get(id))
            .and_then(|o: &Option<AtlasRect>| o.as_ref())
    }

    fn set_studio(&mut self, studio: bool) {
        self.flush_queue();
        self.studio = studio;
        self.next_render_state.update_matrix(self.viewport, studio);
        self.render_state_updated = true;
        unsafe {
            for program in [self.program, self.plain_program] {
                direct3d::set_uniforms(&self.gl, program, &[("studio", studio.into())]);
            }
            assert_eq!(self.gl.GetError(), 0);
        }
    }

    fn draw_sprite_general(
        &mut self,
        texture: AtlasRef,
        part_x: f64,
        part_y: f64,
        part_w: f64,
        part_h: f64,
        x: f64,
        y: f64,
        xscale: f64,
        yscale: f64,
        angle: f64,
        col1: i32,
        col2: i32,
        col3: i32,
        col4: i32,
        alpha: f64,
        use_origin: bool,
    ) {
        let atlas_ref = match self.get_rect(texture) {
            Some(rect) => *rect,
            None => return,
        };

        self.set_texture_repeat(false);

        // get angle
        let angle = -angle.to_radians();
        let angle_sin = angle.sin();
        let angle_cos = angle.cos();

        // get real width of drawn sprite
        let width: f64 = xscale * f64::from(part_w);
        let height: f64 = yscale * f64::from(part_h);
        // calculate pre-rotation corner offsets from sprite origin
        // incl. subtraction 0.5 from left and top (GM does this in an attempt to combat the DX half-pixel offset)
        // IWannaOpen: GameMaker: Studio doesn't. Taken off before turning, it leaves gaps beside turned sprites.
        let half = if self.studio { 0.0 } else { 0.5 };
        let (left, top): (f64, f64) = if use_origin {
            (-width * f64::from(atlas_ref.origin_x) - half, -height * f64::from(atlas_ref.origin_y) - half)
        } else {
            (-half, -half)
        };
        let right: f64 = left + width;
        let bottom: f64 = top + height;

        // get texture corners
        let tex_left = f64::from(part_x) / f64::from(atlas_ref.w);
        let tex_top = f64::from(part_y) / f64::from(atlas_ref.h);
        let tex_right = tex_left + f64::from(part_w) / f64::from(atlas_ref.w);
        let tex_bottom = tex_top + f64::from(part_h) / f64::from(atlas_ref.h);

        let (tex_left, tex_top, tex_right, tex_bottom) =
            (tex_left as f32, tex_top as f32, tex_right as f32, tex_bottom as f32);

        let normal = [0.0, 0.0, 0.0];
        let depth = self.depth;

        // rotate around draw origin
        let rotate = |xoff, yoff| {
            [(x + xoff * angle_cos - yoff * angle_sin) as f32, (y + yoff * angle_cos + xoff * angle_sin) as f32, depth]
        };

        // push the vertices
        self.push_primitive(
            PrimitiveBuilder::new(atlas_ref, PrimitiveType::TriFan, true)
                .push_vertex(rotate(left, top), [tex_left, tex_top], split_colour(col1, alpha), normal)
                .push_vertex(rotate(right, top), [tex_right, tex_top], split_colour(col2, alpha), normal)
                .push_vertex(rotate(right, bottom), [tex_right, tex_bottom], split_colour(col3, alpha), normal)
                .push_vertex(rotate(left, bottom), [tex_left, tex_bottom], split_colour(col4, alpha), normal),
        );
    }

    fn draw_sprite_pos(
        &mut self,
        texture: AtlasRef,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        x3: f64,
        y3: f64,
        x4: f64,
        y4: f64,
        alpha: f64,
    ) {
        let atlas_ref = match self.get_rect(texture) {
            Some(rect) => *rect,
            None => return,
        };

        self.set_texture_repeat(false);

        // get texture corners
        let tex_left = 0.0;
        let tex_top = 0.0;
        let tex_right = tex_left + 1.0;
        let tex_bottom = tex_top + 1.0;

        let (tex_left, tex_top, tex_right, tex_bottom) =
            (tex_left as f32, tex_top as f32, tex_right as f32, tex_bottom as f32);

        let normal = [0.0, 0.0, 0.0];
        let depth = self.depth;

        // correct for gm offset (IWannaOpen: GameMaker: Studio has none)
        let half = if self.studio { 0.0 } else { 0.5 };
        let correct = |xoff, yoff| {
            [(xoff - half) as f32, (yoff - half) as f32, depth]
        };

        // push the vertices
        self.push_primitive(
            PrimitiveBuilder::new(atlas_ref, PrimitiveType::TriFan, true)
                .push_vertex(correct(x1, y1), [tex_left, tex_top], split_colour(0xffffff, alpha), normal)
                .push_vertex(correct(x2, y2), [tex_right, tex_top], split_colour(0xffffff, alpha), normal)
                .push_vertex(correct(x3, y3), [tex_right, tex_bottom], split_colour(0xffffff, alpha), normal)
                .push_vertex(correct(x4, y4), [tex_left, tex_bottom], split_colour(0xffffff, alpha), normal),
        );
    }

    fn draw_rectangle(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, colour: i32, alpha: f64) {
        let (x1, x2) = if x2 < x1 { (x2, x1) } else { (x1, x2) };
        let (y1, y2) = if y2 < y1 { (y2, y1) } else { (y1, y2) };
        let (x2, y2) = if self.studio {
            (x2 + 1.0, y2 + 1.0)
        } else {
            (if x2 == x2.floor() { x2 + 0.01 } else { x2 }, if y2 == y2.floor() { y2 + 0.01 } else { y2 })
        };
        self.push_primitive(
            ShapeBuilder::new(false, self.white_pixel, alpha, self.depth)
                .push_point(x1, y1, colour)
                .push_point(x2, y1, colour)
                .push_point(x2, y2, colour)
                .push_point(x1, y2, colour)
                .build(),
        );
    }

    fn draw_rectangle_outline(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, colour: i32, alpha: f64) {
        let (x1, x2) = if x2 < x1 { (x2, x1) } else { (x1, x2) };
        let (y1, y2) = if y2 < y1 { (y2, y1) } else { (y1, y2) };
        if self.studio {
            // Four lines, which like any others don't reach the corners they start from, and a point in each corner.
            // A pixel thick however the view is scaled. When half see-through, they show that the lower left and upper
            // right corners are drawn twice, and the lower right one three times (gmsref's draw8 and view8).
            for (x1, y1, x2, y2) in [(x1, y1, x2, y1), (x2, y1, x2, y2), (x1, y2, x2, y2), (x1, y1, x1, y2)] {
                self.draw_line(x1, y1, x2, y2, None, colour, colour, alpha);
            }
            for (x, y) in [(x1, y1), (x2, y1), (x2, y2), (x1, y2)] {
                self.draw_point(x, y, colour, alpha);
            }
            return
        }
        let x2 = if x2 == x2.floor() { x2 + 0.01 } else { x2 };
        let y2 = if y2 == y2.floor() { y2 + 0.01 } else { y2 };
        self.push_primitive(
            ShapeBuilder::new(true, self.white_pixel, alpha, self.depth)
                .push_point(x1, y1, colour)
                .push_point(x2, y1, colour)
                .push_point(x2, y2, colour)
                .push_point(x1, y2, colour)
                .build(),
        );
    }

    fn draw_rectangle_gradient(
        &mut self,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        c1: i32,
        c2: i32,
        c3: i32,
        c4: i32,
        alpha: f64,
        outline: bool,
    ) {
        let (x1, x2) = if x2 < x1 { (x2, x1) } else { (x1, x2) };
        let (y1, y2) = if y2 < y1 { (y2, y1) } else { (y1, y2) };
        let x2 = if x2 == x2.floor() { x2 + 0.01 } else { x2 };
        let y2 = if y2 == y2.floor() { y2 + 0.01 } else { y2 };
        // IWannaOpen: GameMaker: Studio's outline runs just outside of what it fills, without its corners
        let (x2, y2) = if self.studio { (x2 + 1.0, y2 + 1.0) } else { (x2, y2) };
        self.push_primitive(
            ShapeBuilder::new(outline, self.white_pixel, alpha, self.depth)
                .push_point(x1, y1, c1)
                .push_point(x2, y1, c2)
                .push_point(x2, y2, c3)
                .push_point(x1, y2, c4)
                .build(),
        );
    }

    fn draw_point(&mut self, x: f64, y: f64, colour: i32, alpha: f64) {
        let (x, y) = self.shape_point(x, y);
        self.setup_queue(self.white_pixel.atlas_id, PrimitiveShape::Point);
        let vertex = Vertex {
            pos: [x as f32, y as f32, self.depth],
            tex_coord: [f32::NAN; 2],
            blend: split_colour(colour, alpha),
            atlas_xywh: self.white_pixel.into(),
            normal: [0.0, 0.0, 0.0],
        };
        queue_vertices(&mut self.vertex_queue, &[vertex], self.studio);
    }

    fn draw_line(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, width: Option<f64>, c1: i32, c2: i32, alpha: f64) {
        let ((x1, y1), (x2, y2)) = (self.shape_point(x1, y1), self.shape_point(x2, y2));
        if let Some(width) = width {
            let length = (x2 - x1).hypot(y2 - y1);
            // on the off chance that they're in different points but the length is still somehow 0, check length
            if length != 0.0 {
                // calculate corners
                let width_x = (y2 - y1) * (width / 2.0) / length;
                let width_y = (x2 - x1) * (width / 2.0) / length;
                // actually push the rectangle
                self.push_primitive(
                    ShapeBuilder::new(false, self.white_pixel, alpha, self.depth)
                        .push_point(x1 - width_x, y1 + width_y, c1)
                        .push_point(x1 + width_x, y1 - width_y, c1)
                        .push_point(x2 + width_x, y2 - width_y, c2)
                        .push_point(x2 - width_x, y2 + width_y, c2)
                        .build(),
                );
            }
        } else {
            self.push_primitive(
                ShapeBuilder::new(true, self.white_pixel, alpha, self.depth)
                    .push_point(x1, y1, c1)
                    .push_point(x2, y2, c2)
                    .build(),
            );
        }
    }

    fn draw_triangle(
        &mut self,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        x3: f64,
        y3: f64,
        c1: i32,
        c2: i32,
        c3: i32,
        alpha: f64,
        outline: bool,
    ) {
        let ((x1, y1), (x2, y2), (x3, y3)) =
            (self.shape_point(x1, y1), self.shape_point(x2, y2), self.shape_point(x3, y3));
        self.push_primitive(
            ShapeBuilder::new(outline, self.white_pixel, alpha, self.depth)
                .push_point(x1, y1, c1)
                .push_point(x2, y2, c2)
                .push_point(x3, y3, c3)
                .build(),
        );
    }

    fn draw_ellipse(&mut self, x: f64, y: f64, rad_x: f64, rad_y: f64, c1: i32, c2: i32, alpha: f64, outline: bool) {
        let (x, y) = self.shape_point(x, y);
        let mut builder = ShapeBuilder::new(outline, self.white_pixel, alpha, self.depth);
        if !outline {
            builder.push_point(x, y, c1);
        }
        for i in 0..=self.circle_precision {
            let angle = f64::from(i) * 2.0 * PI / f64::from(self.circle_precision);
            builder.push_point(x + rad_x * angle.cos(), y + rad_y * angle.sin(), c2);
        }
        self.push_primitive(builder.build());
    }

    fn draw_roundrect(
        &mut self,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        corner_w: f64,
        corner_h: f64,
        c1: i32,
        c2: i32,
        alpha: f64,
        outline: bool,
    ) {
        let x2 = if x2 == x2.floor() { x2 + 0.01 } else { x2 };
        let y2 = if y2 == y2.floor() { y2 + 0.01 } else { y2 };
        let ((x1, y1), (x2, y2)) = (self.shape_point(x1, y1), self.shape_point(x2, y2));
        let xcenter = (x1 + x2) / 2.0;
        let ycenter = (y1 + y2) / 2.0;
        let width = (x2 - x1).abs();
        let height = (y2 - y1).abs();
        let rad_x = width.min(corner_w) / 2.0;
        let rad_y = height.min(corner_h) / 2.0;
        let rect_half_w = (width / 2.0 - rad_x).max(0.0);
        let rect_half_h = (height / 2.0 - rad_y).max(0.0);
        let mut builder = ShapeBuilder::new(outline, self.white_pixel, alpha, self.depth);
        if !outline {
            builder.push_point(xcenter, ycenter, c1);
        }
        let quarter_circle = self.circle_precision / 4;
        for quad in 0..4 {
            let circle_x = xcenter + if quad == 0 || quad == 3 { rect_half_w } else { -rect_half_w };
            let circle_y = ycenter + if quad < 2 { rect_half_h } else { -rect_half_h };
            for i in quarter_circle * quad..=quarter_circle * (quad + 1) {
                let angle = f64::from(i) * 2.0 * PI / f64::from(self.circle_precision);
                builder.push_point(circle_x + rad_x * angle.cos(), circle_y + rad_y * angle.sin(), c2);
            }
        }
        self.push_primitive(builder.push_point(xcenter + rect_half_w + rad_x, ycenter + rect_half_h, c2).build());
    }

    fn set_circle_precision(&mut self, prec: i32) {
        self.circle_precision = (prec.max(4).min(64) >> 2) << 2;
    }

    fn get_circle_precision(&self) -> i32 {
        self.circle_precision
    }

    fn reset_primitive_2d(&mut self, ptype: PrimitiveType, atlas_ref: Option<AtlasRef>) {
        let ar = atlas_ref.and_then(|ar| self.get_rect(ar).copied());
        self.primitive_2d = PrimitiveBuilder::new(
            ar.unwrap_or(self.white_pixel),
            ptype,
            ar.is_some(),
        );
    }

    fn vertex_2d(&mut self, x: f64, y: f64, xtex: f64, ytex: f64, col: i32, alpha: f64) {
        self.primitive_2d.push_vertex(
            [x as f32, y as f32, self.depth],
            [xtex as f32, ytex as f32],
            split_colour(col, alpha),
            [0.0, 0.0, 0.0],
        );
    }

    fn draw_primitive_2d(&mut self) {
        // I would use push_primitive but that causes borrowing issues.
        self.setup_queue(self.primitive_2d.get_atlas_id(), self.primitive_2d.get_shape());
        let start = self.vertex_queue.len();
        queue_vertices(&mut self.vertex_queue, self.primitive_2d.get_vertices(), self.studio);
        if !self.primitive_2d.is_textured() && self.marks_untextured() {
            mark_untextured(&mut self.vertex_queue[start..]);
        }
    }

    fn get_primitive_2d(&self) -> PrimitiveBuilder {
        self.primitive_2d.clone()
    }

    fn set_primitive_2d(&mut self, prim: PrimitiveBuilder) {
        self.primitive_2d = prim;
    }

    fn reset_primitive_3d(&mut self, ptype: PrimitiveType, atlas_ref: Option<AtlasRef>) {
        let ar = atlas_ref.and_then(|ar| self.get_rect(ar).copied());
        self.primitive_3d = PrimitiveBuilder::new(
            ar.unwrap_or(self.white_pixel),
            ptype,
            ar.is_some(),
        );
    }

    fn vertex_3d(
        &mut self,
        x: f64,
        y: f64,
        z: f64,
        nx: f64,
        ny: f64,
        nz: f64,
        xtex: f64,
        ytex: f64,
        col: i32,
        alpha: f64,
    ) {
        self.primitive_3d.push_vertex(
            [x as f32, y as f32, z as f32],
            [xtex as f32, ytex as f32],
            split_colour(col, alpha),
            [nx as f32, ny as f32, nz as f32],
        );
    }

    fn draw_primitive_3d(&mut self) {
        // See draw_primitive_2d.
        self.setup_queue(self.primitive_3d.get_atlas_id(), self.primitive_3d.get_shape());
        let start = self.vertex_queue.len();
        queue_vertices(&mut self.vertex_queue, self.primitive_3d.get_vertices(), self.studio);
        if !self.primitive_3d.is_textured() && self.marks_untextured() {
            mark_untextured(&mut self.vertex_queue[start..]);
        }
    }

    fn get_primitive_3d(&self) -> PrimitiveBuilder {
        self.primitive_3d.clone()
    }

    fn set_primitive_3d(&mut self, prim: PrimitiveBuilder) {
        self.primitive_3d = prim;
    }

    fn extend_buffers(&self, buf: &mut VertexBuffer) {
        let verts = self.primitive_3d.get_vertices();
        match self.primitive_3d.get_shape() {
            PrimitiveShape::Point => buf.points.extend_from_slice(verts),
            PrimitiveShape::Line => buf.lines.extend_from_slice(&verts[..verts.len() / 2 * 2]),
            PrimitiveShape::Triangle => buf.tris.extend_from_slice(&verts[..verts.len() / 3 * 3]),
        }
    }

    fn draw_buffers(&mut self, atlas_ref: Option<AtlasRef>, buf: &mut VertexBuffer) {
        // TODO: bench this method vs copying the buffer onto the draw queue
        self.flush_queue();
        self.update_render_state();
        let rect = atlas_ref.and_then(|ar| self.get_rect(ar).copied());
        let atlas = rect.unwrap_or(self.white_pixel);
        let marked = rect.is_none() && self.marks_untextured();
        match buf.number {
            Some(number) if self.unusual_fill().is_none() => return self.draw_model_copy(number, buf, atlas, marked),
            Some(_) => (),
            None => buf.number = Some(NEXT_NUMBER.fetch_add(1, Ordering::Relaxed)),
        }
        // IWannaOpen: a model can be drawn with another texture than the time before
        buf.set_atlas(atlas.into());
        let unmarked = marked.then(|| buf.clone());
        if unmarked.is_some() {
            mark_untextured(&mut buf.points);
            mark_untextured(&mut buf.lines);
            mark_untextured(&mut buf.tris);
        }
        self.draw_buffer(atlas.atlas_id, PrimitiveShape::Point, &buf.points);
        self.draw_buffer(atlas.atlas_id, PrimitiveShape::Line, &buf.lines);
        self.draw_buffer(atlas.atlas_id, PrimitiveShape::Triangle, &buf.tris);
        if let Some(unmarked) = unmarked {
            *buf = unmarked;
        }
    }

    fn get_alpha_blending(&self) -> bool {
        self.next_render_state.alpha_blending
    }

    fn set_alpha_blending(&mut self, alphablend: bool) {
        self.next_render_state.alpha_blending = alphablend;
        self.render_state_updated = true;
    }

    fn get_colour_blending(&self) -> bool {
        self.next_render_state.texture_blend.into()
    }

    fn set_colour_blending(&mut self, modulate: bool) {
        self.next_render_state.texture_blend = modulate.into();
        self.render_state_updated = true;
    }

    fn get_blend_mode(&self) -> (BlendType, BlendType) {
        self.next_render_state.blend_mode
    }

    fn set_blend_mode(&mut self, src: BlendType, dst: BlendType) {
        self.next_render_state.blend_mode = (src, dst);
        self.render_state_updated = true;
    }

    fn get_colour_mask(&self) -> [bool; 4] {
        self.next_render_state.colour_mask
    }

    fn set_colour_mask(&mut self, mask: [bool; 4]) {
        self.next_render_state.colour_mask = mask;
        self.render_state_updated = true;
    }

    fn get_pixel_interpolation(&self) -> bool {
        self.next_render_state.interpolate_pixels.into()
    }

    fn set_pixel_interpolation(&mut self, lerping: bool) {
        // in DX (and therefore GM) this is set per texture unit, but in GL it's per texture
        // therefore, we need to apply the setting before every draw call
        self.next_render_state.interpolate_pixels = lerping.into();
        self.render_state_updated = true;
        self.first_sampler_changed(None, Some(lerping));
    }

    fn get_texture_repeat(&self) -> bool {
        self.next_render_state.texture_repeat.into()
    }

    fn set_texture_repeat(&mut self, repeat: bool) {
        self.next_render_state.texture_repeat = repeat.into();
        self.render_state_updated = true;
        self.first_sampler_changed(Some(if repeat { [1, 1] } else { [3, 3] }), None);
    }

    /// Does anything that's queued to be done.
    fn flush_queue(&mut self) {
        // move the queue out of self to satisfy the borrow checker
        let mut queue = std::mem::take(&mut self.vertex_queue);
        self.draw_buffer(self.current_atlas, self.queue_type, &queue);
        // clear it and put it back so we can reuse the memory
        queue.clear();
        self.vertex_queue = queue;
    }

    fn set_view_matrix(&mut self, view: [f32; 16]) {
        self.next_render_state.view_matrix = view;
        self.render_state_updated = true;
    }

    fn set_viewproj_matrix(&mut self, view: [f32; 16], proj: [f32; 16]) {
        self.next_render_state.view_matrix = view;
        self.next_render_state.proj_matrix = proj;
        self.render_state_updated = true;
    }

    fn get_model_matrix(&self) -> [f32; 16] {
        self.next_render_state.model_matrix
    }

    fn set_model_matrix(&mut self, model: [f32; 16]) {
        self.next_render_state.model_matrix = model;
        self.render_state_updated = true;
    }

    fn mult_model_matrix(&mut self, model: [f32; 16]) {
        self.next_render_state.model_matrix = mat4mult(self.next_render_state.model_matrix, model);
        self.render_state_updated = true;
    }

    fn set_projection_ortho(&mut self, x: f64, y: f64, w: f64, h: f64, angle: f64) {
        #[rustfmt::skip]
        let proj_matrix: [f32; 16] = {
            // Squish to screen, flip vertically, and constrain z to range 1 - 32000
            [
                2.0 / w as f32, 0.0,             0.0,            0.0,
                0.0,            -2.0 / h as f32, 0.0,            0.0,
                0.0,            0.0,             1.0 / 31999.0,  0.0,
                0.0,            0.0,             -1.0 / 31999.0, 1.0,
            ]
        };

        self.set_viewproj_matrix(make_view_matrix(x, y, -16000.0, w, h, angle), proj_matrix);
    }

    fn set_projection_perspective(&mut self, x: f64, y: f64, w: f64, h: f64, angle: f64) {
        #[rustfmt::skip]
        let proj_matrix: [f32; 16] = {
            // Squish to screen, flip vertically, and constrain z to range 1 - 32000
            [
                2.0, 0.0,                  0.0,                0.0,
                0.0, 2.0 * (w / h) as f32, 0.0,                0.0,
                0.0, 0.0,                  32000.0 / 31999.0,  1.0,
                0.0, 0.0,                  -32000.0 / 31999.0, 0.0,
            ]
        };

        self.set_viewproj_matrix(make_view_matrix(x, y, -w, w, h, angle), proj_matrix);
    }

    fn set_view(
        &mut self,
        src_x: f64,
        src_y: f64,
        src_w: f64,
        src_h: f64,
        src_angle: f64,
        port_x: i32,
        port_y: i32,
        port_w: i32,
        port_h: i32,
    ) {
        self.flush_queue();
        // DX8's viewport function doesn't do anything if a surface is set as the draw target, so emulate that
        let mut fb_current = 0;
        unsafe {
            self.gl.GetIntegerv(gl::DRAW_FRAMEBUFFER_BINDING, &mut fb_current);
            assert_eq!(self.gl.GetError(), 0);
        }
        if fb_current == self.framebuffer.fbo as _ {
            // Set viewport (gl::Viewport, gl::Scissor)
            if port_x >= 0 && port_y >= 0 && port_w >= 0 && port_h >= 0 {
                unsafe {
                    self.gl.Viewport(port_x, port_y, port_w, port_h);
                    self.gl.Scissor(port_x, port_y, port_w, port_h);
                    assert_eq!(self.gl.GetError(), 0);
                }
                self.viewport_set([port_x, port_y, port_w, port_h]);
            }
        }
        if self.using_3d && self.perspective {
            self.set_projection_perspective(src_x, src_y, src_w, src_h, src_angle);
        } else {
            self.set_projection_ortho(src_x, src_y, src_w, src_h, src_angle);
        }
    }

    fn clear_view(&mut self, colour: Colour, alpha: f64) {
        self.flush_queue();
        self.unmask_colour();
        let write_depth = self.queue_render_state.write_depth;
        unsafe {
            self.gl.ClearColor(colour.r as f32, colour.g as f32, colour.b as f32, alpha as f32);
            // IWannaOpen: unlike OpenGL, Direct3D clears depths even while drawing doesn't write them
            self.gl.DepthMask(gl::TRUE);
            self.gl.Clear(gl::COLOR_BUFFER_BIT | gl::DEPTH_BUFFER_BIT);
            self.gl.DepthMask(write_depth as _);
            assert_eq!(self.gl.GetError(), 0);
        }
        self.restore_colour_mask();
    }

    fn clear_view_no_zbuf(&mut self, colour: Colour, alpha: f64) {
        self.flush_queue();
        self.unmask_colour();
        unsafe {
            self.gl.ClearColor(colour.r as f32, colour.g as f32, colour.b as f32, alpha as f32);
            self.gl.Clear(gl::COLOR_BUFFER_BIT);
            assert_eq!(self.gl.GetError(), 0);
        }
        self.restore_colour_mask();
    }

    fn clear_zbuf(&mut self) {
        if self.using_3d {
            self.clear_depth();
        }
    }

    fn get_3d(&self) -> bool {
        self.using_3d
    }

    fn set_3d(&mut self, use_3d: bool) {
        self.using_3d = use_3d;
        self.set_depth_test(use_3d);
        self.set_perspective(use_3d);
    }

    fn get_depth(&self) -> f32 {
        self.depth
    }

    fn set_depth(&mut self, depth: f32) {
        self.depth = if self.using_3d { depth.max(-16000.0).min(16000.0) } else { 0.0 };
    }

    fn get_depth_test(&self) -> bool {
        self.next_render_state.depth_test.into()
    }

    fn set_depth_test(&mut self, depth_test: bool) {
        let depth_test = depth_test && self.using_3d;
        self.next_render_state.depth_test = depth_test.into();
        self.render_state_updated = true;
    }

    fn get_write_depth(&self) -> bool {
        self.next_render_state.write_depth
    }

    fn set_write_depth(&mut self, write_depth: bool) {
        self.next_render_state.write_depth = write_depth;
        self.render_state_updated = true;
    }

    fn get_culling(&self) -> bool {
        self.next_render_state.culling
    }

    fn set_culling(&mut self, culling: bool) {
        self.own_culling_set();
        self.next_render_state.culling = culling;
        self.render_state_updated = true;
    }

    fn get_perspective(&self) -> bool {
        self.perspective
    }

    fn set_perspective(&mut self, perspective: bool) {
        // don't need to flush_queue for this because this only affects set_view
        self.perspective = perspective;
    }

    fn get_fog(&self) -> Option<Fog> {
        let c = self.next_render_state.fog_colour;
        bool::from(self.next_render_state.fog_enabled).then(|| Fog {
            colour: u32::from(Colour::from((f64::from(c[0]), c[1].into(), c[2].into()))) as i32,
            begin: self.next_render_state.fog_begin,
            end: self.next_render_state.fog_end,
        })
    }

    fn set_fog(&mut self, fog: Option<Fog>) {
        self.own_fog_set();
        self.next_render_state.fog_enabled = fog.is_some().into();
        if let Some(fog) = fog {
            self.next_render_state.fog_colour = split_colour(fog.colour, 1.0);
            self.next_render_state.fog_begin = fog.begin;
            self.next_render_state.fog_end = fog.end;
        }
        self.render_state_updated = true;
    }

    fn get_gouraud(&self) -> bool {
        self.next_render_state.gouraud.into()
    }

    fn set_gouraud(&mut self, gouraud: bool) {
        self.next_render_state.gouraud = gouraud.into();
        self.render_state_updated = true;
    }

    fn get_lighting_enabled(&self) -> bool {
        self.next_render_state.lighting.into()
    }

    fn set_lighting_enabled(&mut self, enabled: bool) {
        self.next_render_state.lighting = enabled.into();
        self.render_state_updated = true;
    }

    fn get_ambient_colour(&self) -> i32 {
        let col = &self.next_render_state.ambient_colour[0..3];
        u32::from(Colour::from((f64::from(col[0]), col[1].into(), col[2].into()))) as _
    }

    fn set_ambient_colour(&mut self, colour: i32) {
        self.next_render_state.ambient_colour = split_colour(colour, 1.0);
        self.render_state_updated = true;
    }

    fn get_lights(&self) -> [(bool, Light); 8] {
        let mut iter = self.next_render_state.lights.iter().map(|l| {
            let position = [l.pos[0], l.pos[1], l.pos[2]];
            let colour =
                u32::from(Colour::from((f64::from(l.colour[0]), l.colour[1].into(), l.colour[2].into()))) as i32;
            (
                l.enabled.into(),
                if l.is_point.into() {
                    Light::Point { position, range: l.range, colour }
                } else {
                    Light::Directional { direction: position, colour }
                },
            )
        });
        [
            iter.next().unwrap(),
            iter.next().unwrap(),
            iter.next().unwrap(),
            iter.next().unwrap(),
            iter.next().unwrap(),
            iter.next().unwrap(),
            iter.next().unwrap(),
            iter.next().unwrap(),
        ]
    }

    fn set_lights(&mut self, lights: [(bool, Light); 8]) {
        lights.iter().enumerate().for_each(|(i, &(enabled, light))| {
            self.set_light_enabled(i, enabled);
            self.set_light(i, light);
        })
    }

    fn set_light_enabled(&mut self, id: usize, enabled: bool) {
        self.next_render_state.lights[id].enabled = enabled.into();
        self.render_state_updated = true;
    }

    fn set_light(&mut self, id: usize, light: Light) {
        self.own_light_set(id);
        match light {
            Light::Directional { direction, colour } => {
                self.next_render_state.lights[id].is_point = false.into();
                self.next_render_state.lights[id].pos[0..3].copy_from_slice(&direction);
                self.next_render_state.lights[id].colour = split_colour(colour, 1.0);
            },
            Light::Point { position, range, colour } => {
                self.next_render_state.lights[id].is_point = true.into();
                self.next_render_state.lights[id].pos[0..3].copy_from_slice(&position);
                self.next_render_state.lights[id].colour = split_colour(colour, 1.0);
                self.next_render_state.lights[id].range = range;
            },
        }
        self.render_state_updated = true;
    }

    fn present(&mut self, window_width: u32, window_height: u32, scaling: Scaling) {
        if window_width == 0 || window_height == 0 {
            // if we continue, intel will dereference a null pointer
            return
        }
        unsafe {
            // Finish drawing frame
            self.flush_queue();
            self.unmask_colour();
            self.frames = self.frames.wrapping_add(1);
            if self.frames % 100 == 0 {
                self.forget_model_copies();
            }

            // Get framebuffer size
            self.gl.BindTexture(gl::TEXTURE_2D, self.framebuffer.texture);
            let (fb_width, fb_height) = self.bound_texture_size(self.framebuffer.texture);
            // IWannaOpen: GameMaker 8.2's extensions can make it another size than what it's shown as
            let (shown_width, shown_height) =
                self.region.map_or((fb_width, fb_height), |(w, h)| (w as GLint, h as GLint));

            // yeah i know but they need to be converted anyway
            let (window_width, window_height) = (window_width as i32, window_height as i32);

            // On phones and tablets the game always fills the screen as far as its aspect ratio allows
            let scaling = if cfg!(target_os = "android") { Scaling::Aspect(1.0) } else { scaling };

            // Scaling
            let fitted = placement((window_width, window_height), (shown_width, shown_height), scaling);

            // IWannaOpen: on Android, zoomed as the player chose (see zoom.rs). The zoom works in the window's own
            // coordinates, down from the top like the touches; the blit counts up from the bottom, so it's flipped.
            // (The fitted picture is centred, so it's the same either way up.)
            let place = || {
                if cfg!(target_os = "android") {
                    let (x, y, w, h) = crate::zoom::apply(fitted);
                    (x, window_height - y - h, w, h)
                } else {
                    fitted
                }
            };
            self.blit_to_window(fb_width, fb_height, place());

            // Present buffer
            // Note: Game Maker always presents the backbuffer, even when the target is a surface.
            #[cfg(not(target_os = "android"))]
            self.imp.swap_buffers();
            // While the app is paused this waits; if the player zooms meanwhile, the frame is shown again in its new
            // place, and drawn once more to be shown when the game goes on
            #[cfg(target_os = "android")]
            while !self.imp.swap_buffers() {
                self.blit_to_window(fb_width, fb_height, place());
                self.imp.show_paused();
                self.blit_to_window(fb_width, fb_height, place());
            }

            // On Nvidia/AMD cards, unless the emulator is running in admin mode, if it is screenshared on Discord,
            // SwapBuffers will return TRUE i.e. no error, but glGetError will return GL_INVALID_OPERATION.
            // This hack evades the error, but a less awful solution would be really nice to have.
            self.gl.GetError();
            self.restore_colour_mask();
        }
    }

    fn draw_stored(&mut self, x: i32, y: i32, w: u32, h: u32) {
        if w == 0 || h == 0 {
            return
        }

        let framebuffer = match self.stored_framebuffer {
            Some(f) => f,
            None => return,
        };

        self.flush_queue();

        unsafe {
            // Get framebuffer size
            self.gl.BindTexture(gl::TEXTURE_2D, framebuffer.texture);
            let (fb_width, fb_height) = self.bound_texture_size(framebuffer.texture);

            let (width, height) = (w as i32, h as i32);

            // Remember old framebuffer so we can rebind it after we're done
            let mut fb_old = 0;
            self.gl.GetIntegerv(gl::DRAW_FRAMEBUFFER_BINDING, &mut fb_old);
            assert_eq!(self.gl.GetError(), 0);

            // Draw framebuffer to screen
            self.gl.BindFramebuffer(gl::DRAW_FRAMEBUFFER, self.framebuffer.fbo);
            self.gl.BindFramebuffer(gl::READ_FRAMEBUFFER, framebuffer.fbo);
            self.gl.BlitFramebuffer(
                0,
                0,
                fb_width,
                fb_height,
                x,
                y,
                x + width,
                y + height,
                gl::COLOR_BUFFER_BIT,
                gl::NEAREST,
            );
            self.gl.BindFramebuffer(gl::DRAW_FRAMEBUFFER, fb_old as u32);

            assert_eq!(self.gl.GetError(), 0);
        }
    }

    fn stored_size(&self) -> (u32, u32) {
        let framebuffer = self.stored_framebuffer.unwrap_or(self.framebuffer);
        unsafe {
            self.gl.BindTexture(gl::TEXTURE_2D, framebuffer.texture);
            let (width, height) = self.bound_texture_size(framebuffer.texture);
            (
                u32::try_from(width).expect("Negative width reported by OpenGL"),
                u32::try_from(height).expect("Negative height reported by OpenGL"),
            )
        }
    }

    fn finish(&mut self, window_width: u32, window_height: u32, clear_colour: Colour) {
        // Present screen
        self.present(window_width, window_height, Scaling::Fixed(1.0));

        // Start next frame
        self.setup_frame(clear_colour)
    }
}
