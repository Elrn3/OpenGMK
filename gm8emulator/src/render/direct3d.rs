//! IWannaOpen: what GameMaker 8.2's Direct3D extensions can do that GameMaker 8 can't (see gm82/dx.rs).
//!
//! GameMaker 8 draws with Direct3D, and the extensions change the states of its device or draw with it themselves. The
//! numbers used here (D3DCMPFUNC and so on) are Direct3D's.

use super::{
    atlas::AtlasRef,
    d3d9_shader::{Semantic, Shader, Stage},
    BlendType, Fog, PrimitiveType,
};
use std::rc::Rc;

/// Which triangles aren't drawn, by which way around their corners are on the screen
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cull {
    None,
    Clockwise,
    CounterClockwise,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fill {
    Points,
    Wireframe,
    Solid,
}

/// What decides how much fog there is
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FogKind {
    /// Each pixel's depth, which is GameMaker's own way
    Pixel,
    /// Each vertex's depth
    Vertex,
    /// How far each vertex is from the viewer
    Range,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LightKind {
    Point = 1,
    Spot = 2,
    Sun = 3,
}

/// A light with everything Direct3D knows about it
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FullLight {
    pub kind: LightKind,
    pub position: [f32; 3],
    pub direction: [f32; 3],
    pub range: f32,
    pub diffuse: [f32; 3],
    pub specular: [f32; 3],
    /// By distance to the power of 0, 1 and 2
    pub attenuation: [f32; 3],
    pub falloff: f32,
    /// A spotlight's inner and outer angles
    pub theta: f32,
    pub phi: f32,
}

/// How points are drawn
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Points {
    pub size: f32,
    pub smallest: f32,
    pub biggest: f32,
    /// What sizes depend on the distance by, to the power of 0, 1 and 2
    pub scale: Option<[f32; 3]>,
    /// Whether each point shows the whole texture
    pub sprite: bool,
}

impl Default for Points {
    fn default() -> Self {
        Self { size: 1.0, smallest: 1.0, biggest: 64.0, scale: None, sprite: false }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum SamplerTexture {
    None,
    White,
    Texture(AtlasRef),
}

impl PartialEq for SamplerTexture {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::None, Self::None) | (Self::White, Self::White) => true,
            (Self::Texture(a), Self::Texture(b)) => a.0 == b.0,
            _ => false,
        }
    }
}

/// What a shader's sampler gives
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sampler {
    pub texture: SamplerTexture,
    /// D3DTEXTUREADDRESS for each axis: 1 wrap, 2 mirror, 3 clamp, 4 border, 5 mirror once
    pub address: [u8; 2],
    pub border: [f32; 4],
    pub linear: bool,
}

impl Default for Sampler {
    fn default() -> Self {
        Self { texture: SamplerTexture::None, address: [1, 1], border: [0.0; 4], linear: false }
    }
}

/// How many textures there are for pixel shaders, and then for vertex shaders
pub const PIXEL_SAMPLERS: usize = 8;
pub const VERTEX_SAMPLERS: usize = 4;

/// Values for a shader's registers
#[derive(Clone, Copy, Debug)]
pub enum Registers<'a> {
    Float(&'a [[f32; 4]]),
    Int(&'a [[i32; 4]]),
    Bool(&'a [bool]),
}

/// A value of a vertex in a vertex buffer
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VertexElement {
    pub semantic: Semantic,
    /// D3DDECLTYPE
    pub kind: u8,
    /// Which of the bound buffers it's in, and where in each vertex
    pub slot: usize,
    pub offset: usize,
}

/// A buffer that vertices are taken from
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VertexStream {
    pub buffer: u32,
    pub stride: usize,
    /// How many instances share a vertex, or 0 if it's per vertex
    pub per_instance: u32,
}

/// Drawing from vertex buffers
pub struct BufferDraw<'a> {
    pub elements: &'a [VertexElement],
    pub streams: &'a [Option<VertexStream>],
    /// The index buffer, and whether its numbers have 32 bits
    pub indices: Option<(u32, bool)>,
    pub primitive: PrimitiveType,
    /// How many vertices or indices to draw
    pub count: usize,
    pub instances: usize,
    pub texture: Option<AtlasRef>,
}

pub trait Direct3d {
    /// Gets ready for the extensions. Nothing else here does anything before.
    fn start(&mut self) -> Result<(), String>;
    /// Puts the states back that a new device has
    fn reset_states(&mut self);

    /// How big the picture is on the window (before it's scaled), if that isn't the framebuffer's size. This works
    /// without the extensions as well.
    fn set_region(&mut self, size: Option<(u32, u32)>);
    fn framebuffer_size(&self) -> (u32, u32);
    /// How big what's being drawn to is
    fn target_size(&self) -> (u32, u32);
    /// Left, top, width and height
    fn viewport(&self) -> [i32; 4];
    fn set_viewport(&mut self, viewport: [i32; 4]);
    /// The view and projection matrices
    fn matrices(&self) -> ([f32; 16], [f32; 16]);

    /// The depths the nearest and farthest things get
    fn set_depth_range(&mut self, nearest: f32, farthest: f32);
    /// What's added to depths
    fn set_depth_bias(&mut self, bias: f32);
    fn set_depth_function(&mut self, function: u8);
    fn clear_depth(&mut self);
    /// Uses a surface's depth buffer until the target changes
    fn set_depth_surface(&mut self, surface: AtlasRef) -> bool;
    /// Draws to another surface as well (1 to 3) until the target changes
    fn set_extra_target(&mut self, index: usize, surface: Option<AtlasRef>) -> bool;

    fn set_cull_mode(&mut self, cull: Cull);
    fn set_fill_mode(&mut self, fill: Fill);
    /// The comparison and what alphas are compared with
    fn set_alpha_test(&mut self, test: Option<(u8, u8)>);
    /// Blends alphas in a way of their own
    fn set_alpha_blend(&mut self, blend: Option<(BlendType, BlendType)>);
    fn set_fog_kind(&mut self, kind: FogKind);
    /// The fog there is, or would be if it was turned on
    fn fog(&self) -> Fog;
    fn set_full_light(&mut self, id: usize, light: FullLight);
    fn full_light(&self, id: usize) -> FullLight;
    /// Turns on the shine of lights
    fn set_specular_power(&mut self, power: f32);
    fn set_points(&mut self, points: Points);
    /// D3DTSS_TEXCOORDINDEX
    fn set_texture_mode(&mut self, mode: i32);

    /// Gives a surface new pixels, from the top down
    fn write_pixels(&mut self, surface: AtlasRef, width: i32, height: i32, rgba: &[u8]);

    /// Draws with a shader, or without. Each one has a number of its own.
    fn set_shader(&mut self, stage: Stage, shader: Option<(usize, Rc<Shader>)>);
    /// Whether OpenGL could make a program of the shaders that were drawn with last
    fn shaders_work(&self) -> bool;
    /// Says that the shader with this number is gone
    fn forget_shader(&mut self, number: usize);
    fn set_registers(&mut self, stage: Stage, first: usize, values: Registers);
    /// Samplers of pixel shaders come first, then the ones of vertex shaders
    fn sampler(&self, index: usize) -> Sampler;
    fn set_sampler(&mut self, index: usize, sampler: Sampler);

    /// Makes a buffer on the graphics card, or changes what's in one
    fn write_buffer(&mut self, buffer: Option<u32>, data: &[u8]) -> u32;
    fn delete_buffer(&mut self, buffer: u32);
    fn draw_buffers(&mut self, draw: &BufferDraw);
}
