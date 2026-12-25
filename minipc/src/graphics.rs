//! What the program draws, as far as the front end has to know about it.
//!
//! This has everything that Direct3D 9 has set at the moment (`State`) and what's done with it (`Graphics`). Numbers
//! that stand for something, like those of render states, are the ones of Direct3D. The names for them are in `render`,
//! `stage` and `sampler`.

/// What a shader does
pub enum Code<'a> {
    /// Direct3D's own code. Whether it's for vertices or for pixels is in there.
    Compiled(&'a [u32]),
    Original(&'a Original),
}

/// A shader as a game's author has written it, for GameMaker
#[derive(Clone, Debug)]
pub struct Original {
    /// Whether it's for pixels, not for vertices
    pub pixel: bool,
    /// In GLSL ES 1.00, with GameMaker's own declarations in front
    pub text: String,
    /// The uniforms that it uses
    pub uniforms: Vec<Uniform>,
    /// Its attributes: their names, and which part of a vertex they take (`usage`, and which one of those)
    pub inputs: Vec<(String, u8, u8)>,
}

#[derive(Clone, Debug)]
pub struct Uniform {
    pub name: String,
    /// How many there are, if it's an array
    pub elements: Option<u32>,
    pub sampler: bool,
    /// The first constant with its value. All kinds of values are in the constants that are floats, and a matrix has
    /// a row in each. For a sampler, that's the number of its texture.
    pub register: u32,
}

/// How a picture's pixels are kept
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// Blue, green, red and alpha, a byte each
    Color,
    /// The same, but the picture is solid whatever its alpha is
    Solid,
    /// Depth and stencil, which can only be drawn with
    Depth,
}

/// Left, top, right and bottom
pub type Rectangle = [i32; 4];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub near: f32,
    pub far: f32,
}

pub type Matrix = [f32; 16];

pub const IDENTITY: Matrix = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Material {
    pub diffuse: [f32; 4],
    pub ambient: [f32; 4],
    pub specular: [f32; 4],
    pub emissive: [f32; 4],
    pub power: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Light {
    pub on: bool,
    /// 1 shines from a point, 2 is one that only shines in a cone, and 3 shines the same way everywhere
    pub kind: u32,
    pub diffuse: [f32; 4],
    pub specular: [f32; 4],
    pub ambient: [f32; 4],
    pub position: [f32; 3],
    pub direction: [f32; 3],
    pub range: f32,
    pub falloff: f32,
    pub attenuation: [f32; 3],
    /// The angles of the inner and the outer cone
    pub angles: [f32; 2],
}

/// A value that every vertex has
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Element {
    /// Which of the streams of vertices it's in, and how many bytes after the vertex's start
    pub stream: u8,
    pub offset: u16,
    /// Its type and what it's used for, as Direct3D numbers them (see `element` and `usage`)
    pub kind: u8,
    pub usage: u8,
    pub index: u8,
}

/// The types of values in vertices
pub mod element {
    pub const FLOAT1: u8 = 0;
    pub const FLOAT2: u8 = 1;
    pub const FLOAT3: u8 = 2;
    pub const FLOAT4: u8 = 3;
    /// Four bytes: blue, green, red and alpha, from 0 to 1
    pub const COLOR: u8 = 4;
    pub const UBYTE4: u8 = 5;
    pub const SHORT2: u8 = 6;
    pub const SHORT4: u8 = 7;
    pub const UBYTE4N: u8 = 8;
    pub const SHORT2N: u8 = 9;
    pub const SHORT4N: u8 = 10;
    pub const USHORT2N: u8 = 11;
    pub const USHORT4N: u8 = 12;
    pub const HALF2: u8 = 15;
    pub const HALF4: u8 = 16;
}

/// What values in vertices are used for
pub mod usage {
    pub const POSITION: u8 = 0;
    pub const BLEND_WEIGHT: u8 = 1;
    pub const BLEND_INDICES: u8 = 2;
    pub const NORMAL: u8 = 3;
    pub const POINT_SIZE: u8 = 4;
    pub const TEXTURE_COORDINATES: u8 = 5;
    pub const TANGENT: u8 = 6;
    pub const BINORMAL: u8 = 7;
    /// A position on the picture, which isn't transformed any more
    pub const PLACE: u8 = 9;
    pub const COLOR: u8 = 10;
}

/// The numbers of the render states that anything is done with
pub mod render {
    pub const DEPTH_TEST: usize = 7;
    pub const FILL_MODE: usize = 8;
    pub const SHADE_MODE: usize = 9;
    pub const DEPTH_WRITE: usize = 14;
    pub const ALPHA_TEST: usize = 15;
    pub const SOURCE_BLEND: usize = 19;
    pub const TARGET_BLEND: usize = 20;
    pub const CULL_MODE: usize = 22;
    pub const DEPTH_FUNCTION: usize = 23;
    pub const ALPHA_REFERENCE: usize = 24;
    pub const ALPHA_FUNCTION: usize = 25;
    pub const BLEND: usize = 27;
    pub const FOG: usize = 28;
    pub const SPECULAR: usize = 29;
    pub const FOG_COLOR: usize = 34;
    pub const FOG_TABLE_MODE: usize = 35;
    pub const FOG_START: usize = 36;
    pub const FOG_END: usize = 37;
    pub const FOG_DENSITY: usize = 38;
    pub const RANGE_FOG: usize = 48;
    pub const STENCIL_TEST: usize = 52;
    pub const STENCIL_FAIL: usize = 53;
    pub const STENCIL_DEPTH_FAIL: usize = 54;
    pub const STENCIL_PASS: usize = 55;
    pub const STENCIL_FUNCTION: usize = 56;
    pub const STENCIL_REFERENCE: usize = 57;
    pub const STENCIL_MASK: usize = 58;
    pub const STENCIL_WRITE_MASK: usize = 59;
    pub const TEXTURE_FACTOR: usize = 60;
    pub const LIGHTING: usize = 137;
    pub const AMBIENT: usize = 139;
    pub const FOG_VERTEX_MODE: usize = 140;
    pub const COLOR_VERTEX: usize = 141;
    pub const LOCAL_VIEWER: usize = 142;
    pub const NORMALIZE: usize = 143;
    pub const DIFFUSE_SOURCE: usize = 145;
    pub const SPECULAR_SOURCE: usize = 146;
    pub const AMBIENT_SOURCE: usize = 147;
    pub const EMISSIVE_SOURCE: usize = 148;
    pub const CLIP_PLANES: usize = 152;
    pub const POINT_SIZE: usize = 154;
    pub const COLOR_WRITE: usize = 168;
    pub const BLEND_OPERATION: usize = 171;
    pub const SCISSOR_TEST: usize = 174;
    pub const SLOPE_DEPTH_BIAS: usize = 175;
    pub const BLEND_FACTOR: usize = 193;
    pub const DEPTH_BIAS: usize = 195;
    pub const SEPARATE_ALPHA_BLEND: usize = 206;
    pub const SOURCE_BLEND_ALPHA: usize = 207;
    pub const TARGET_BLEND_ALPHA: usize = 208;
    pub const BLEND_OPERATION_ALPHA: usize = 209;
}

/// The numbers of what's set for each step in which textures are put together
pub mod stage {
    pub const COLOR_OPERATION: usize = 1;
    pub const COLOR_ARGUMENT_1: usize = 2;
    pub const COLOR_ARGUMENT_2: usize = 3;
    pub const ALPHA_OPERATION: usize = 4;
    pub const ALPHA_ARGUMENT_1: usize = 5;
    pub const ALPHA_ARGUMENT_2: usize = 6;
    pub const COORDINATES: usize = 11;
    pub const TRANSFORM: usize = 24;
    pub const COLOR_ARGUMENT_0: usize = 26;
    pub const ALPHA_ARGUMENT_0: usize = 27;
    pub const RESULT: usize = 28;
    pub const CONSTANT: usize = 32;
}

/// The numbers of what's set for reading a texture
pub mod sampler {
    pub const WRAP_X: usize = 1;
    pub const WRAP_Y: usize = 2;
    pub const BORDER_COLOR: usize = 4;
    pub const MAGNIFY: usize = 5;
    pub const MINIFY: usize = 6;
    pub const LEVELS: usize = 7;
    pub const LEVEL_BIAS: usize = 8;
    pub const FIRST_LEVEL: usize = 9;
    pub const ANISOTROPY: usize = 10;
}

/// The numbers that shaders get from outside
#[derive(Clone)]
pub struct Constants {
    pub vertex_floats: [[f32; 4]; 256],
    pub vertex_integers: [[i32; 4]; 16],
    pub vertex_switches: [bool; 16],
    pub pixel_floats: [[f32; 4]; 224],
    pub pixel_integers: [[i32; 4]; 16],
    pub pixel_switches: [bool; 16],
}

/// How many textures there can be at once: 16 for drawing pixels, and 4 for moving vertices
pub const TEXTURES: usize = 20;
/// How many of them can be used without shaders
pub const STAGES: usize = 8;

/// Everything that's set for drawing
#[derive(Clone)]
pub struct State {
    pub render: [u32; 256],
    pub stages: [[u32; 33]; STAGES],
    pub samplers: [[u32; 14]; TEXTURES],
    /// The pictures that are set as textures
    pub textures: [Option<u32>; TEXTURES],
    pub world: Matrix,
    pub view: Matrix,
    pub projection: Matrix,
    pub texture_matrices: [Matrix; STAGES],
    pub viewport: Viewport,
    pub scissor: Rectangle,
    /// The lights that there are at all, by their numbers
    pub lights: Vec<(u32, Light)>,
    pub material: Material,
    pub clip_planes: [[f32; 4]; 6],
    /// What's in a vertex
    pub layout: Vec<Element>,
    /// The shaders by their numbers, instead of what's set for lights and textures
    pub vertex_shader: Option<u32>,
    pub pixel_shader: Option<u32>,
    pub constants: Constants,
    /// The picture that everything is drawn on, with its level, and the one for depth
    pub target: (u32, u32),
    pub depth: Option<u32>,
}

impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}

impl State {
    /// What Direct3D has set at first
    pub fn new() -> Self {
        const ONE: u32 = 0x3f80_0000; // 1.0
        const ALL: u32 = u32::MAX;
        let mut state = Self {
            render: [0; 256],
            stages: [[0; 33]; STAGES],
            samplers: [[0; 14]; TEXTURES],
            textures: [None; TEXTURES],
            world: IDENTITY,
            view: IDENTITY,
            projection: IDENTITY,
            texture_matrices: [IDENTITY; STAGES],
            viewport: Viewport { x: 0, y: 0, width: 0, height: 0, near: 0.0, far: 1.0 },
            scissor: [0; 4],
            lights: Vec::new(),
            material: Material::default(),
            clip_planes: [[0.0; 4]; 6],
            layout: Vec::new(),
            vertex_shader: None,
            pixel_shader: None,
            constants: Constants {
                vertex_floats: [[0.0; 4]; 256],
                vertex_integers: [[0; 4]; 16],
                vertex_switches: [false; 16],
                pixel_floats: [[0.0; 4]; 224],
                pixel_integers: [[0; 4]; 16],
                pixel_switches: [false; 16],
            },
            target: (0, 0),
            depth: None,
        };
        let render = [
            (8, 3),
            (9, 2),
            (14, 1),
            (16, 1),
            (19, 2),
            (20, 1),
            (22, 3),
            (23, 4),
            (25, 8),
            (37, ONE),
            (38, ONE),
            (53, 1),
            (54, 1),
            (55, 1),
            (56, 8),
            (58, ALL),
            (59, ALL),
            (60, ALL),
            (136, 1),
            (137, 1),
            (141, 1),
            (142, 1),
            (145, 1),
            (146, 2),
            (154, ONE),
            (155, ONE),
            (158, ONE),
            (161, 1),
            (162, ALL),
            (166, 0x4280_0000), // 64.0
            (168, 15),
            (171, 1),
            (172, 3),
            (173, 1),
            (178, ONE),
            (179, ONE),
            (182, ONE),
            (186, 1),
            (187, 1),
            (188, 1),
            (189, 8),
            (190, 15),
            (191, 15),
            (192, 15),
            (193, ALL),
            (207, 2),
            (208, 1),
            (209, 1),
        ];
        for (n, value) in render {
            state.render[n] = value;
        }
        for (n, stage) in state.stages.iter_mut().enumerate() {
            // The first one multiplies the texture and the color, the others aren't in use
            let operations = if n == 0 { (4, 2) } else { (1, 1) };
            (stage[1], stage[4]) = operations;
            for (n, value) in [(2, 2), (3, 1), (5, 2), (6, 1), (11, n as u32), (26, 1), (27, 1), (28, 1)] {
                stage[n] = value;
            }
        }
        for sampler in &mut state.samplers {
            for (n, value) in [(1, 1), (2, 1), (3, 1), (5, 1), (6, 1), (10, 1)] {
                sampler[n] = value;
            }
        }
        state
    }

    /// Whether a render state that can only be on or off is on
    pub fn is_on(&self, state: usize) -> bool {
        self.render[state] != 0
    }

    /// A render state that's a floating point number
    pub fn number(&self, state: usize) -> f32 {
        f32::from_bits(self.render[state])
    }
}

/// What vertices are put together to
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Primitive {
    Points,
    Lines,
    LineStrip,
    Triangles,
    TriangleStrip,
    TriangleFan,
}

impl Primitive {
    pub fn new(number: u32) -> Option<Self> {
        use Primitive::*;
        [Points, Lines, LineStrip, Triangles, TriangleStrip, TriangleFan].get(number.checked_sub(1)? as usize).copied()
    }

    /// How many vertices make so many of them
    pub fn vertices(self, count: u32) -> u32 {
        match self {
            Self::Points => count,
            Self::Lines => 2 * count,
            Self::LineStrip => count + 1,
            Self::Triangles => 3 * count,
            Self::TriangleStrip | Self::TriangleFan => count + 2,
        }
    }
}

/// Vertices one after the other
#[derive(Clone, Copy, Debug)]
pub struct Stream<'a> {
    pub data: &'a [u8],
    /// How many bytes from one to the next. With 0, there's one for all of them.
    pub stride: u32,
}

pub struct Draw<'a> {
    pub kind: Primitive,
    /// How many vertices it takes, or numbers of vertices if there are `indices`
    pub count: u32,
    /// By their numbers, as elements of the layout refer to them
    pub streams: Vec<Stream<'a>>,
    pub indices: Option<Indices<'a>>,
}

#[derive(Clone, Copy, Debug)]
pub enum Indices<'a> {
    Short(&'a [u8]),
    Long(&'a [u8]),
}

pub struct Clear<'a> {
    /// The parts to clear, or all of it. It's never more than what the viewport shows.
    pub parts: &'a [Rectangle],
    /// Alpha, red, green and blue, from the top
    pub color: Option<u32>,
    pub depth: Option<f32>,
    pub stencil: Option<u32>,
}

/// Something that draws. Pictures have numbers that the program chooses, and rows from the top down.
pub trait Graphics {
    /// Makes a picture that's empty. Each of its levels is half as wide and high as the one before. Only `target`s can
    /// be drawn on.
    fn create(&mut self, picture: u32, width: u32, height: u32, levels: u32, format: Format, target: bool);

    fn remove(&mut self, picture: u32);

    /// Puts pixels (blue, green, red, alpha) in a part of a picture
    fn write(&mut self, picture: u32, level: u32, part: Rectangle, pixels: &[u8]);

    /// Gets the pixels of a part of a picture
    fn read(&mut self, picture: u32, level: u32, part: Rectangle) -> Vec<u8>;

    fn create_shader(&mut self, shader: u32, code: Code);

    fn remove_shader(&mut self, shader: u32);

    fn clear(&mut self, state: &State, clear: &Clear);

    fn draw(&mut self, state: &State, draw: &Draw);

    /// Copies a part of a picture (with its level) to a part of another one, which can have another size
    fn stretch(&mut self, from: (u32, u32), from_part: Rectangle, to: (u32, u32), to_part: Rectangle, smooth: bool);

    /// Shows a picture in the window
    fn present(&mut self, picture: u32);
}

/// Draws nothing
pub struct Nothing;

impl Graphics for Nothing {
    fn create(&mut self, _: u32, _: u32, _: u32, _: u32, _: Format, _: bool) {}

    fn remove(&mut self, _: u32) {}

    fn write(&mut self, _: u32, _: u32, _: Rectangle, _: &[u8]) {}

    fn read(&mut self, _: u32, _: u32, part: Rectangle) -> Vec<u8> {
        vec![0; ((part[2] - part[0]) * (part[3] - part[1])) as usize * 4]
    }

    fn create_shader(&mut self, _: u32, _: Code) {}

    fn remove_shader(&mut self, _: u32) {}

    fn clear(&mut self, _: &State, _: &Clear) {}

    fn draw(&mut self, _: &State, _: &Draw) {}

    fn stretch(&mut self, _: (u32, u32), _: Rectangle, _: (u32, u32), _: Rectangle, _: bool) {}

    fn present(&mut self, _: u32) {}
}
