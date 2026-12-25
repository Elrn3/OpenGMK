//! gm82dx8.dll and gm82dx9.dll, GameMaker 8.2's Direct3D 8 and 9 extensions: states of the graphics card that
//! GameMaker doesn't set, shaders, vertex buffers, and the pixels of surfaces.
//!
//! Adapted from gm82dx9 (github.com/GM82Project/gm82dx9) and from gm82dx8, which is in its history, copyright (c) 2023
//! renex, under their zlib-style licence; the notice is in IWannaOpen's docs/licences.md. This isn't the original: it
//! was translated to Rust, and where the DLLs use Direct3D, this uses the renderer (see render/direct3d.rs).
//!
//! The older extension uses the Direct3D 8 device that GameMaker draws with, the newer one makes GameMaker draw with
//! Direct3D 9. They do the same things, apart from what's said to differ below.

use super::{core::now, int, max, min, path, real, real_value, reals, text, uint, Table};
use crate::{
    game::{Game, SceneChange},
    gml::{self, Function, Value},
    render::{
        d3d9_shader::{self, RegisterSet, Semantic, Shader, Stage},
        direct3d::{
            BufferDraw, Cull, Fill, FogKind, FullLight, LightKind, Points, Registers, SamplerTexture, VertexElement,
            VertexStream, PIXEL_SAMPLERS, VERTEX_SAMPLERS,
        },
        BlendType, Fog, PrimitiveType,
    },
};
use std::rc::Rc;

#[derive(Default)]
pub struct State {
    /// Whether `checkstart` was called before: the extension can't start twice
    started: bool,
    /// The last point that was worked out. Its coordinates are asked for one by one.
    point: [f32; 3],
    /// Vertex and pixel shaders, each with a number that's never used again
    shaders: [Table<(usize, Rc<Shader>)>; 2],
    last_shader: usize,
    /// The shaders set last, which names are looked up in even when they aren't used any more
    named: [Option<Rc<Shader>>; 2],
    vertex_buffers: Table<Buffer>,
    index_buffers: Table<Buffer>,
    formats: Table<Format>,
    /// The vertex format that's being put together, and how often it has each D3DDECLUSAGE so far
    building: Format,
    usages: [u8; 14],
    /// What's bound for drawing: vertex buffers, how often each one goes on to its next vertex (as Direct3D has it),
    /// and an index buffer
    streams: [Option<VertexStream>; 16],
    frequencies: [Option<u32>; 16],
    indices: Option<u32>,
}

/// A vertex or index buffer
#[derive(Clone, Copy)]
struct Buffer {
    id: u32,
    size: usize,
    /// How many bytes a vertex has, or an index buffer's D3DFORMAT
    kind: u32,
}

#[derive(Clone, Default)]
struct Format {
    elements: Vec<VertexElement>,
    /// How many bytes a vertex has in each buffer
    sizes: [usize; 16],
}

/// D3DFMT_INDEX32
const INDEX32: u32 = 102;
/// D3DSTREAMSOURCE_INDEXEDDATA and D3DSTREAMSOURCE_INSTANCEDATA
const INDEXED_DATA: u32 = 1 << 30;
const INSTANCE_DATA: u32 = 2 << 30;

/// For Direct3D's row vectors: the first four numbers are what x is multiplied with
type Matrix = [f32; 16];

#[rustfmt::skip]
const IDENTITY: Matrix = [
    1.0, 0.0, 0.0, 0.0,
    0.0, 1.0, 0.0, 0.0,
    0.0, 0.0, 1.0, 0.0,
    0.0, 0.0, 0.0, 1.0,
];

/// First `a`, then `b`
fn multiply(a: &Matrix, b: &Matrix) -> Matrix {
    std::array::from_fn(|i| (0..4).map(|j| a[i / 4 * 4 + j] * b[j * 4 + i % 4]).sum())
}

fn cofactor(m: &Matrix, row: usize, column: usize) -> f32 {
    let at = |r: usize, c: usize| m[(row + r) % 4 * 4 + (column + c) % 4];
    let minor = at(1, 1) * (at(2, 2) * at(3, 3) - at(2, 3) * at(3, 2))
        - at(1, 2) * (at(2, 1) * at(3, 3) - at(2, 3) * at(3, 1))
        + at(1, 3) * (at(2, 1) * at(3, 2) - at(2, 2) * at(3, 1));
    if (row + column) % 2 == 0 { minor } else { -minor }
}

fn determinant(m: &Matrix) -> f32 {
    (0..4).map(|column| m[column] * cofactor(m, 0, column)).sum()
}

fn transform_point(m: &Matrix, [x, y, z]: [f32; 3]) -> [f32; 3] {
    let at = |column: usize| x * m[column] + y * m[4 + column] + z * m[8 + column] + m[12 + column];
    let w = at(3);
    [at(0) / w, at(1) / w, at(2) / w]
}

/// The function of a DLL with this name, for Direct3D 9 (`NINE`) or 8
pub fn lookup<const NINE: bool>(sym: &str) -> Option<Function> {
    let name = ["__gm82dx8_", "__gm82dx9_", "dx8_", "dx9_", "d3d_"]
        .iter()
        .find_map(|prefix| sym.strip_prefix(prefix))
        .unwrap_or(sym);
    colours(name)
        .or_else(|| transforms(name.strip_prefix("transform_")?))
        .or_else(|| shaders::<0>(name.strip_prefix("shader_vertex_")?))
        .or_else(|| shaders::<1>(name.strip_prefix("shader_pixel_")?))
        .or_else(|| samplers(name))
        .or_else(|| buffers(name))
        .or_else(|| device::<NINE>(name))
}

/// Colours the way Direct3D has them: as whole numbers, with red at the top instead of the bottom
fn colours(name: &str) -> Option<Function> {
    fn swap(colour: u32) -> u32 {
        (colour & 0xFF0000) >> 16 | (colour & 0xFF) << 16 | colour & 0xFF00
    }
    fn with_alpha(colour: f64, alpha: f64) -> u32 {
        uint(alpha * 255.0) << 24 | swap(uint(colour))
    }
    Some(match name {
        "argb_get_color" => reals!(|colour| swap(uint(colour))),
        "argb_get_alpha" => reals!(|colour| f64::from(uint(colour) >> 24) / 255.0),
        "argb_make_color" | "color_to_d3dcolor" => reals!(|colour, alpha| with_alpha(colour, alpha)),
        "buffer_surface_coord" => {
            reals!(|x, y, width| int(x).wrapping_add(int(y).wrapping_mul(int(width))).wrapping_mul(4))
        },
        _ => return None,
    })
}

/// Rotates by the axes in `order`, then scales (s) and moves (t)
fn transform(game: &mut Game, args: &[Value], order: &str) -> gml::Result<Value> {
    let mut values = args.iter().map(|value| real_value(value) as f32);
    let mut next = || values.next().unwrap_or(0.0);
    for step in order.bytes() {
        let mut m = IDENTITY;
        match step {
            b's' => (m[0], m[5], m[10]) = (next(), next(), next()),
            b't' => (m[12], m[13], m[14]) = (next(), next(), next()),
            axis => {
                let (sin, cos) = (-f64::from(next())).to_radians().sin_cos();
                let (sin, cos) = (sin as f32, cos as f32);
                let (a, b) = match axis {
                    b'x' => (1, 2),
                    b'y' => (2, 0),
                    _ => (0, 1),
                };
                (m[a * 5], m[b * 5]) = (cos, cos);
                (m[a * 4 + b], m[b * 4 + a]) = (sin, -sin);
            },
        }
        game.renderer.mult_model_matrix(m);
    }
    Ok(0.0.into())
}

fn transforms(name: &str) -> Option<Function> {
    macro_rules! orders {
        ($($order:literal)*) => {
            match name {
                $($order => |game, args| transform(game, args, $order),)*
                "set_matrix" => |game, args| {
                    game.renderer.set_model_matrix(std::array::from_fn(|i| real(args, i) as f32));
                    Ok(0.0.into())
                },
                "add_stack_top" => |game, _| {
                    if let Some(top) = game.model_matrix_stack.last() {
                        game.renderer.mult_model_matrix(*top);
                    }
                    Ok(0.0.into())
                },
                "get_determinant" => |game, _| Ok(f64::from(determinant(&game.renderer.get_model_matrix())).into()),
                _ => return None,
            }
        };
    }
    let function: fn(&mut Game, &[Value]) -> gml::Result<Value> = orders!(
        "xt" "yt" "zt" "xyt" "xzt" "yxt" "yzt" "zxt" "zyt" "xyzt" "xzyt" "yxzt" "yzxt" "zxyt" "zyxt"
        "xst" "yst" "zst" "xyst" "xzst" "yxst" "yzst" "zxst" "zyst" "xyzst" "xzyst" "yxzst" "yzxst" "zxyst" "zyxst"
    );
    Some(Function::Engine(function))
}

const STAGES: [Stage; 2] = [Stage::Vertex, Stage::Pixel];

/// Adds a shader. The number of a new one is at least 1, and errors are negative.
fn create_shader<const STAGE: usize>(game: &mut Game, code: &[u8]) -> f64 {
    match Shader::parse(code) {
        Ok(shader) => {
            let state = &mut game.gm82.dx;
            state.last_shader += 1;
            state.shaders[STAGE].add((state.last_shader, Rc::new(shader))).into()
        },
        Err(e) => {
            eprintln!("gm82dx9: this shader can't be used: {}", e);
            -1.0
        },
    }
}

/// Draws with a shader from now on. It starts with the values its constants have by themselves.
fn set_shader<const STAGE: usize>(game: &mut Game, id: f64) -> f64 {
    let state = &mut game.gm82.dx;
    let Some((number, shader)) = state.shaders[STAGE].get(id).cloned() else { return 1.0 };
    state.named[STAGE] = Some(shader.clone());
    let direct3d = game.renderer.direct3d();
    direct3d.set_shader(STAGES[STAGE], Some((number, shader.clone())));
    for constant in shader.constants.iter().filter(|constant| !constant.defaults.is_empty()) {
        let fours = || constant.defaults.chunks_exact(4).map(|v| [v[0], v[1], v[2], v[3]]);
        match constant.set {
            RegisterSet::Float4 => {
                let values: Vec<_> = fours().map(|v| v.map(f32::from_bits)).collect();
                direct3d.set_registers(STAGES[STAGE], constant.register, Registers::Float(&values));
            },
            RegisterSet::Int4 => {
                let values: Vec<_> = fours().map(|v| v.map(|x| x as i32)).collect();
                direct3d.set_registers(STAGES[STAGE], constant.register, Registers::Int(&values));
            },
            RegisterSet::Bool => {
                let values: Vec<_> = constant.defaults.iter().map(|&x| x != 0).collect();
                direct3d.set_registers(STAGES[STAGE], constant.register, Registers::Bool(&values));
            },
            RegisterSet::Sampler => (),
        }
    }
    0.0
}

fn reset_shader<const STAGE: usize>(game: &mut Game) {
    game.renderer.direct3d().set_shader(STAGES[STAGE], None);
}

fn set_registers<const STAGE: usize>(game: &mut Game, first: f64, values: Registers) -> gml::Result<Value> {
    if let Ok(first) = usize::try_from(int(first)) {
        game.renderer.direct3d().set_registers(STAGES[STAGE], first, values);
    }
    Ok(0.0.into())
}

/// The bytes that the second and third argument mean: where they are, and how many
fn bytes_at(game: &Game, args: &[Value], length: usize) -> Vec<u8> {
    game.gm82.buffers.at(real(args, 1), length).unwrap_or_default().to_vec()
}

fn words(bytes: &[u8]) -> impl Iterator<Item = u32> + '_ {
    bytes.chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// What vertex (0) and pixel (1) shaders both have
fn shaders<const STAGE: usize>(name: &str) -> Option<Function> {
    let function: fn(&mut Game, &[Value]) -> gml::Result<Value> = match name {
        "create_file" => |game, args| {
            let code = std::fs::read(path(game, args, 0)).ok().filter(|code| d3d9_shader::well_formed(code));
            Ok(match code {
                None => -2.0,
                Some(code) if d3d9_shader::stage_of(&code) != Some(STAGES[STAGE]) => -3.0,
                Some(code) => create_shader::<STAGE>(game, &code),
            }
            .into())
        },
        "create_buffer" => |game, args| {
            let code = game.gm82.buffers.at(real(args, 0), uint(real(args, 1)) as usize).map(<[u8]>::to_vec);
            Ok(match code {
                None => -1.0,
                Some(code) => {
                    if d3d9_shader::stage_of(&code) == Some(STAGES[STAGE]) && d3d9_shader::well_formed(&code) {
                        create_shader::<STAGE>(game, &code)
                    } else {
                        -3.0
                    }
                },
            }
            .into())
        },
        "destroy" => |game, args| {
            Ok(match game.gm82.dx.shaders[STAGE].remove(real(args, 0)) {
                Some((number, shader)) => {
                    // The extension only stops using a vertex shader that's destroyed
                    let used = game.gm82.dx.named[STAGE].as_ref().map_or(false, |named| Rc::ptr_eq(named, &shader));
                    if used && STAGE == 0 {
                        reset_shader::<STAGE>(game);
                    }
                    if !used || STAGE == 0 {
                        game.renderer.direct3d().forget_shader(number);
                    }
                    0.0
                },
                None => 1.0,
            }
            .into())
        },
        "set" => |game, args| Ok(set_shader::<STAGE>(game, real(args, 0)).into()),
        "reset" => |game, _| {
            reset_shader::<STAGE>(game);
            Ok(0.0.into())
        },
        "uniform_4f" => |game, args| {
            let values = std::array::from_fn(|i| real(args, i + 1) as f32);
            set_registers::<STAGE>(game, real(args, 0), Registers::Float(&[values]))
        },
        "uniform_4i" => |game, args| {
            let values = std::array::from_fn(|i| int(real(args, i + 1)));
            set_registers::<STAGE>(game, real(args, 0), Registers::Int(&[values]))
        },
        // One, or four of them
        "uniform_b" | "uniform_4b" => |game, args| {
            let values: Vec<bool> = args.iter().skip(1).map(|value| real_value(value) >= 0.5).collect();
            set_registers::<STAGE>(game, real(args, 0), Registers::Bool(&values))
        },
        "uniform_f_buffer" => |game, args| {
            let bytes = bytes_at(game, args, uint(real(args, 2)) as usize / 16 * 16);
            let values: Vec<f32> = words(&bytes).map(f32::from_bits).collect();
            let values: Vec<_> = values.chunks_exact(4).map(|v| [v[0], v[1], v[2], v[3]]).collect();
            set_registers::<STAGE>(game, real(args, 0), Registers::Float(&values))
        },
        "uniform_i_buffer" => |game, args| {
            let bytes = bytes_at(game, args, uint(real(args, 2)) as usize / 16 * 16);
            let values: Vec<i32> = words(&bytes).map(|x| x as i32).collect();
            let values: Vec<_> = values.chunks_exact(4).map(|v| [v[0], v[1], v[2], v[3]]).collect();
            set_registers::<STAGE>(game, real(args, 0), Registers::Int(&values))
        },
        // The size is taken for the one of four numbers here too, so there's one of them for each 16 bytes
        "uniform_b_buffer" => |game, args| {
            let bytes = bytes_at(game, args, uint(real(args, 2)) as usize / 16 * 4);
            let values: Vec<bool> = words(&bytes).map(|x| x != 0).collect();
            set_registers::<STAGE>(game, real(args, 0), Registers::Bool(&values))
        },
        "uniform_matrix" => |game, args| {
            let which = int(real(args, 1));
            let mut matrix = if which & 1 != 0 { game.renderer.get_model_matrix() } else { IDENTITY };
            let (view, projection) = game.renderer.direct3d_state().matrices();
            if which & 2 != 0 {
                matrix = multiply(&matrix, &view);
            }
            if which & 4 != 0 {
                matrix = multiply(&matrix, &projection);
            }
            // Older versions don't get how many rows the shader wants
            let first = int(real(args, 0));
            let rows = if args.len() > 2 {
                int(real(args, 2))
            } else {
                let named = game.gm82.dx.named[STAGE].as_ref();
                let wanted = named.and_then(|shader| {
                    let mut floats = shader.constants.iter().filter(|constant| constant.set == RegisterSet::Float4);
                    floats.find(|constant| constant.register as i32 == first)
                });
                wanted.map_or(4, |constant| constant.count as i32)
            };
            let values: [[f32; 4]; 4] = std::array::from_fn(|row| std::array::from_fn(|i| matrix[row * 4 + i]));
            set_registers::<STAGE>(game, first.into(), Registers::Float(&values[..rows.clamp(0, 4) as usize]))
        },
        _ => return None,
    };
    Some(Function::Engine(function))
}

/// Finds a constant of the shader that was set last by its name
fn constant(game: &Game, args: &[Value], stage: usize, what: fn(&d3d9_shader::Constant) -> usize) -> gml::Result<Value> {
    let name = String::from_utf8_lossy(text(args, 0));
    let named = game.gm82.dx.named[stage].as_ref();
    Ok(named.and_then(|shader| shader.constant(&name)).map_or(-4.0, |constant| what(constant) as f64).into())
}

/// Which of the renderer's samplers a function means, if there is one with that number
fn sampler_place<const VERTEX: bool>(args: &[Value], what: &str) -> Option<usize> {
    let stage = real(args, 0);
    let (first, count, of) =
        if VERTEX { (PIXEL_SAMPLERS, VERTEX_SAMPLERS, " vertex shader") } else { (0, PIXEL_SAMPLERS, "") };
    if stage < 0.0 || stage > (count - 1) as f64 {
        eprintln!("gm82dx9: Trying to {} out-of-bounds{} sampler (0-{}).", what, of, count - 1);
        return None
    }
    Some(first + int(stage) as usize)
}

fn set_sampler_texture<const VERTEX: bool>(game: &mut Game, args: &[Value]) -> gml::Result<Value> {
    if let Some(place) = sampler_place::<VERTEX>(args, "set") {
        let texture = int(real(args, 1));
        let mut sampler = game.renderer.direct3d().sampler(place);
        if texture < 0 {
            sampler.texture = SamplerTexture::White;
        } else if game.renderer.check_texture_id(texture) {
            if let Some(texture) = game.renderer.get_texture_from_id(texture) {
                sampler.texture = SamplerTexture::Texture(texture);
            }
        }
        game.renderer.direct3d().set_sampler(place, sampler);
    }
    Ok(0.0.into())
}

fn set_sampler_interpolation<const VERTEX: bool>(game: &mut Game, args: &[Value]) -> gml::Result<Value> {
    if let Some(place) = sampler_place::<VERTEX>(args, "set interpolation for") {
        let direct3d = game.renderer.direct3d();
        let mut sampler = direct3d.sampler(place);
        sampler.linear = real(args, 1) >= 0.5;
        direct3d.set_sampler(place, sampler);
    }
    Ok(0.0.into())
}

fn set_repeat(game: &mut Game, place: usize, across: f64, down: f64, border: f64) {
    let direct3d = game.renderer.direct3d();
    let mut sampler = direct3d.sampler(place);
    for (address, given) in sampler.address.iter_mut().zip([across, down]) {
        match int(given) {
            // "false" clamps
            0 => *address = 3,
            kind @ 1..=5 => *address = kind as u8,
            _ => (),
        }
    }
    let [red, green, blue, _] = (border.round() as i64 as u32).to_le_bytes().map(|x| f32::from(x) / 255.0);
    sampler.border = [red, green, blue, 1.0];
    direct3d.set_sampler(place, sampler);
}

fn set_sampler_repeat<const VERTEX: bool>(game: &mut Game, args: &[Value]) -> gml::Result<Value> {
    if let Some(place) = sampler_place::<VERTEX>(args, "set repeat for") {
        set_repeat(game, place, real(args, 1), real(args, 2), real(args, 3));
    }
    Ok(0.0.into())
}

/// Which textures shaders get, and how they read them
fn samplers(name: &str) -> Option<Function> {
    let function: fn(&mut Game, &[Value]) -> gml::Result<Value> = match name {
        "shader_set" => |game, args| {
            set_shader::<1>(game, real(args, 1));
            set_shader::<0>(game, real(args, 0));
            Ok(0.0.into())
        },
        "shader_reset" => |game, _| {
            reset_shader::<1>(game);
            reset_shader::<0>(game);
            Ok(0.0.into())
        },
        "get_vconst" => |game, args| constant(game, args, 0, |constant| constant.register),
        "get_pconst" => |game, args| constant(game, args, 1, |constant| constant.register),
        "get_vconst_size" => |game, args| constant(game, args, 0, |constant| constant.count),
        "get_pconst_size" => |game, args| constant(game, args, 1, |constant| constant.count),

        "texture_stage_set" => set_sampler_texture::<false>,
        "texture_stage_vertex_set" => set_sampler_texture::<true>,
        "texture_set_stage_interpolation" => set_sampler_interpolation::<false>,
        "texture_set_stage_vertex_interpolation" => set_sampler_interpolation::<true>,
        "texture_set_stage_repeat" => set_sampler_repeat::<false>,
        "texture_set_stage_vertex_repeat" => set_sampler_repeat::<true>,
        "texture_set_repeat" | "set_texture_repeat" => |game, args| {
            set_repeat(game, 0, real(args, 0), real(args, 1), real(args, 2));
            Ok(0.0.into())
        },
        "texture_get_interpolation" => |game, _| Ok(game.renderer.direct3d().sampler(0).linear.into()),
        "texture_set_mode" | "set_texture_mode" => |game, args| {
            game.renderer.direct3d().set_texture_mode(int(real(args, 0)));
            Ok(0.0.into())
        },
        _ => return None,
    };
    Some(Function::Engine(function))
}

/// Makes a vertex or index buffer from bytes in memory: where they are, how many, and what `Buffer::kind` says
fn create_buffer(game: &mut Game, args: &[Value]) -> Option<Buffer> {
    let data = game.gm82.buffers.at(real(args, 0), uint(real(args, 1)) as usize)?;
    if data.is_empty() {
        return None
    }
    let id = game.renderer.direct3d().write_buffer(None, data);
    Some(Buffer { id, size: data.len(), kind: uint(real(args, 2)) })
}

/// Draws the first buffer's vertices, or those that the index buffer names. Gives 1 for what can't be drawn.
fn draw_buffer(game: &mut Game, args: &[Value]) -> f64 {
    let state = &mut game.gm82.dx;
    let (Some(buffer), Some(format)) = (state.vertex_buffers.get(real(args, 0)), state.formats.get(real(args, 1)))
    else {
        return 1.0
    };
    state.streams[0] = Some(VertexStream { buffer: buffer.id, stride: buffer.kind as usize, per_instance: 0 });

    let texture = int(real(args, 3));
    let texture = if texture >= 0 && game.renderer.check_texture_id(texture) {
        game.renderer.get_texture_from_id(texture)
    } else {
        None
    };
    let primitive = int(real(args, 2));
    let count = int(real(args, 4)).max(0) as usize;
    let indexed = real(args, 5) >= 0.5;
    let indices = match state.indices.and_then(|id| state.index_buffers.get(id.into())) {
        Some(buffer) if indexed => Some((buffer.id, buffer.kind == INDEX32)),
        None if indexed => return 0.0,
        _ => None,
    };
    let instances = match state.frequencies[0] {
        Some(n) if indexed && n & INDEXED_DATA != 0 => (n & !INDEXED_DATA) as usize,
        _ => 1,
    };
    let mut streams = state.streams;
    for (stream, frequency) in streams.iter_mut().zip(state.frequencies) {
        if let (Some(stream), Some(n)) = (stream, frequency.filter(|n| n & INSTANCE_DATA != 0)) {
            stream.per_instance = n & !INSTANCE_DATA;
        }
    }
    if (1..=6).contains(&primitive) {
        game.renderer.direct3d().draw_buffers(&BufferDraw {
            elements: &format.elements,
            streams: &streams,
            indices,
            primitive: PrimitiveType::from(primitive),
            count,
            instances,
            texture,
        });
    }
    0.0
}

/// Vertices that stay on the graphics card
fn buffers(name: &str) -> Option<Function> {
    /// A question about a buffer or format, with -1 for one that doesn't exist
    macro_rules! ask {
        ($table:ident, |$one:ident| $answer:expr) => {
            |game, args| Ok(game.gm82.dx.$table.get(real(args, 0)).map_or(-1.0, |$one| f64::from($answer)).into())
        };
    }
    let function: fn(&mut Game, &[Value]) -> gml::Result<Value> = match name {
        "vertex_create_buffer_from_buffer" => |game, args| {
            let buffer = create_buffer(game, args);
            Ok(buffer.map_or(-1.0, |buffer| game.gm82.dx.vertex_buffers.add(buffer).into()).into())
        },
        "index_create_buffer_from_buffer" => |game, args| {
            let buffer = create_buffer(game, args);
            Ok(buffer.map_or(-1.0, |buffer| game.gm82.dx.index_buffers.add(buffer).into()).into())
        },
        "vertex_buffer_get_size" => ask!(vertex_buffers, |buffer| buffer.size as u32),
        "index_buffer_get_size" => ask!(index_buffers, |buffer| buffer.size as u32),
        "index_buffer_get_format" => ask!(index_buffers, |buffer| buffer.kind),
        "vertex_delete_buffer" => |game, args| {
            let state = &mut game.gm82.dx;
            let Some(buffer) = state.vertex_buffers.remove(real(args, 0)) else { return Ok(1.0.into()) };
            for stream in state.streams.iter_mut() {
                *stream = stream.filter(|stream| stream.buffer != buffer.id);
            }
            game.renderer.direct3d().delete_buffer(buffer.id);
            Ok(0.0.into())
        },
        "index_delete_buffer" => |game, args| {
            let Some(buffer) = game.gm82.dx.index_buffers.remove(real(args, 0)) else { return Ok(1.0.into()) };
            game.renderer.direct3d().delete_buffer(buffer.id);
            Ok(0.0.into())
        },
        "vertex_bind_buffer" => |game, args| {
            let state = &mut game.gm82.dx;
            let id = real(args, 0);
            let stream = match state.vertex_buffers.get(id) {
                Some(buffer) => Some(VertexStream { buffer: buffer.id, stride: buffer.kind as usize, per_instance: 0 }),
                None if id < 0.0 => None,
                None => return Ok(1.0.into()),
            };
            Ok(match state.streams.get_mut(uint(real(args, 1)) as usize) {
                Some(place) => {
                    *place = stream;
                    0.0
                },
                None => 1.0,
            }
            .into())
        },
        "index_set_buffer" => |game, args| {
            let state = &mut game.gm82.dx;
            let id = real(args, 0);
            Ok(if id < 0.0 {
                state.indices = None;
                0.0
            } else if state.index_buffers.get(id).is_some() {
                state.indices = Some(id as u32);
                0.0
            } else {
                1.0
            }
            .into())
        },
        "vertex_set_instance_count" => |game, args| {
            game.gm82.dx.frequencies[0] = Some(INDEXED_DATA | uint(real(args, 0)));
            Ok(0.0.into())
        },
        "vertex_set_instances_per_vertex" => |game, args| {
            Ok(match game.gm82.dx.frequencies.get_mut(uint(real(args, 0)) as usize) {
                Some(frequency) => {
                    *frequency = Some(INSTANCE_DATA | uint(real(args, 1)));
                    0.0
                },
                None => 1.0,
            }
            .into())
        },
        "vertex_instance_reset" => |game, _| {
            game.gm82.dx.frequencies = [None; 16];
            Ok(0.0.into())
        },
        "vertex_draw_buffer" => |game, args| Ok(draw_buffer(game, args).into()),

        "vertex_format_begin" => |game, _| {
            game.gm82.dx.building = Format::default();
            game.gm82.dx.usages = [0; 14];
            Ok(0.0.into())
        },
        "vertex_format_add_custom" => |game, args| {
            let (kind, usage, slot) = (int(real(args, 0)), int(real(args, 1)), real(args, 2));
            if !(0.0..=15.0).contains(&slot) {
                eprintln!("gm82dx9: Incorrect slot for vertex format custom (0-15).");
                return Ok(0.0.into())
            }
            let slot = int(slot) as usize;
            let state = &mut game.gm82.dx;
            if let Some(times) = usize::try_from(usage).ok().and_then(|usage| state.usages.get_mut(usage)) {
                state.building.elements.push(VertexElement {
                    semantic: Semantic { usage: usage as u8, index: *times },
                    kind: kind as u8,
                    slot,
                    offset: state.building.sizes[slot],
                });
                *times += 1;
            }
            // D3DDECLTYPE: how many bytes each kind of value has
            state.building.sizes[slot] += match kind {
                0 | 4..=6 | 8 | 9 | 11 | 13..=15 => 4,
                1 | 7 | 10 | 12 | 16 => 8,
                2 => 12,
                3 => 16,
                _ => 0,
            };
            Ok(0.0.into())
        },
        "vertex_format_end" => |game, _| {
            let state = &mut game.gm82.dx;
            Ok(state.formats.add(state.building.clone()).into())
        },
        "vertex_format_get_size" => |game, args| {
            let format = game.gm82.dx.formats.get(real(args, 0));
            let size = format.and_then(|format| format.sizes.get(usize::try_from(int(real(args, 1))).ok()?));
            Ok(size.map_or(-1.0, |&size| size as f64).into())
        },
        "vertex_format_delete" => |game, args| {
            Ok(if game.gm82.dx.formats.remove(real(args, 0)).is_some() { 0.0 } else { 1.0 }.into())
        },
        // Declared by some versions, but never used by their GML
        "create_format_buffer" | "set_format_sampler" | "set_format_target" => |_, _| Ok(0.0.into()),
        _ => return None,
    };
    Some(Function::Engine(function))
}

/// D3DBLEND
fn blend(kind: f64) -> BlendType {
    match uint(kind) {
        2 => BlendType::One,
        3 => BlendType::SrcColour,
        4 => BlendType::InvSrcColour,
        5 => BlendType::SrcAlpha,
        6 => BlendType::InvSrcAlpha,
        7 => BlendType::DestAlpha,
        8 => BlendType::InvDestAlpha,
        9 => BlendType::DestColour,
        10 => BlendType::InvDestColour,
        11 => BlendType::SrcAlphaSaturate,
        _ => BlendType::Zero,
    }
}

/// `define_ext(index, type, x,y,z, dx,dy,dz, range, inner angle, outer angle, colour, factor, shine colour, shine)`
fn set_light<const NINE: bool>(game: &mut Game, args: &[Value]) {
    let single = |i: usize| real(args, i) as f32;
    let three = |i: usize| [single(i), single(i + 1), single(i + 2)];
    let kind = match int(real(args, 1)) {
        1 => LightKind::Point,
        2 => LightKind::Spot,
        3 => LightKind::Sun,
        _ => return,
    };
    let range = real(args, 8);
    if range <= 0.0 && kind != LightKind::Sun {
        return
    }
    let colour = |i: usize, factor: f64| {
        let [red, green, blue, _] = (real(args, i).round() as i64 as u32).to_le_bytes();
        [red, green, blue].map(|x| {
            // The older extension divides whole numbers, which leaves nothing of what isn't full
            let part = if NINE { f64::from(x) / 255.0 } else { f64::from(x / 255) };
            (part * factor) as f32
        })
    };
    let index = int(real(args, 0));
    if (0..8).contains(&index) {
        game.renderer.direct3d().set_full_light(index as usize, FullLight {
            kind,
            position: three(2),
            direction: three(5),
            range: range as f32,
            diffuse: colour(11, real(args, 12)),
            specular: colour(13, 1.0),
            attenuation: [0.8, 0.0, (0.1 / range) as f32],
            falloff: 1.0,
            theta: real(args, 9).to_radians() as f32,
            phi: real(args, 10).to_radians() as f32,
        });
        // The shine is a matter of the material, which all lights share
        game.renderer.direct3d().set_specular_power(single(14));
    }
}

/// All lights, one after another, as Direct3D has them in memory
fn lights(game: &Game) -> Vec<u8> {
    let mut data = Vec::with_capacity(8 * 104);
    for i in 0..8 {
        let light = game.renderer.direct3d_state().full_light(i);
        data.extend((light.kind as u32).to_le_bytes());
        let full = |c: [f32; 3]| [c[0], c[1], c[2], 1.0];
        let mut floats = Vec::with_capacity(25);
        floats.extend(full(light.diffuse));
        floats.extend(full(light.specular));
        floats.extend([0.0; 4]);
        floats.extend(light.position);
        floats.extend(light.direction);
        floats.extend([light.range, light.falloff]);
        floats.extend(light.attenuation);
        floats.extend([light.theta, light.phi]);
        data.extend(floats.into_iter().flat_map(f32::to_le_bytes));
    }
    data
}

/// The surface that a function reads or writes. The older extension uses the one that's drawn to.
fn surface_id<const NINE: bool>(game: &Game, args: &[Value]) -> i32 {
    match game.surface_target {
        Some(target) if !NINE => target,
        _ => int(real(args, 1)),
    }
}

/// Gives a surface the pixels at an address. They're rows from the top, with four bytes each: blue, green, red, alpha.
fn write_surface<const NINE: bool>(game: &mut Game, args: &[Value]) -> Option<()> {
    let (width, height) = (int(real(args, 2)), int(real(args, 3)));
    if width <= 0 || height <= 0 {
        return None
    }
    let mut pixels = game.gm82.buffers.at(real(args, 0), width as usize * height as usize * 4)?.to_vec();
    pixels.chunks_exact_mut(4).for_each(|pixel| pixel.swap(0, 2));
    let surface = game.surfaces.get(surface_id::<NINE>(game, args))?.atlas_ref;
    game.renderer.direct3d().write_pixels(surface, width, height, &pixels);
    Some(())
}

/// Writes a surface's pixels to an address
fn read_surface<const NINE: bool>(game: &mut Game, args: &[Value]) -> Option<()> {
    let (width, height) = (int(real(args, 2)), int(real(args, 3)));
    let surface = game.surfaces.get(surface_id::<NINE>(game, args))?;
    let (rows, columns) = (height.min(surface.height as i32), width.min(surface.width as i32));
    if rows <= 0 || columns <= 0 {
        return None
    }
    game.renderer.flush_queue();
    let mut pixels = game.renderer.dump_sprite_part(surface.atlas_ref, 0, 0, columns, rows);
    pixels.chunks_exact_mut(4).for_each(|pixel| pixel.swap(0, 2));
    let memory = game.gm82.buffers.at_mut(real(args, 0), width as usize * height as usize * 4)?;
    let (to, from) = (width as usize * 4, columns as usize * 4);
    for (row, pixels) in memory.chunks_exact_mut(to).zip(pixels.chunks_exact(from)) {
        row[..from].copy_from_slice(pixels);
    }
    Some(())
}

/// The states of the device, and what else can be asked it
fn device<const NINE: bool>(name: &str) -> Option<Function> {
    /// One that always gives 0
    macro_rules! change {
        (|$game:ident, $args:ident| $body:expr) => {
            |$game, $args| {
                $body;
                Ok(0.0.into())
            }
        };
    }
    /// A question
    macro_rules! ask {
        (|$game:ident| $answer:expr) => {
            |$game, _| Ok(f64::from($answer).into())
        };
    }
    let function: fn(&mut Game, &[Value]) -> gml::Result<Value> = match name {
        "dllcheck" => ask!(|_game| 820.0),
        "checkstart" => ask!(|game| u8::from(std::mem::replace(&mut game.gm82.dx.started, true))),
        "dll_init" | "testfunc" | "getvendor" | "sync_dwm" => ask!(|_game| 0.0),
        "not_xp" | "waitvblank" => ask!(|_game| 1.0),
        "time_now" => ask!(|game| now(game) as f64),
        "sleep" => |game, args| {
            game.sleep(args)?;
            Ok(0.0.into())
        },
        "abort" => |game, _| {
            eprintln!("gm82dx9: The GM82 DX8 and DX9 extensions cannot be combined.");
            game.scene_change = Some(SceneChange::End);
            Ok(0.0.into())
        },

        "set_color_mask" => change!(|game, args| {
            game.renderer.set_colour_mask(std::array::from_fn(|i| real(args, i) >= 0.5));
        }),
        "set_fill_mode" => change!(|game, args| {
            game.renderer.direct3d().set_fill_mode(match real(args, 0) {
                mode if mode >= 1.5 => Fill::Solid,
                mode if mode >= 0.5 => Fill::Wireframe,
                _ => Fill::Points,
            });
        }),
        "set_cull_mode" => change!(|game, args| {
            game.renderer.direct3d().set_cull_mode(match real(args, 0) {
                mode if mode >= 1.5 => Cull::CounterClockwise,
                mode if mode >= 0.5 => Cull::Clockwise,
                _ => Cull::None,
            });
        }),
        "set_zcomp_mode" => change!(|game, args| {
            game.renderer.direct3d().set_depth_function(int(real(args, 0)) as u8);
        }),
        "set_zbias" => change!(|game, args| {
            let bias = real(args, 0);
            // Direct3D 8 has steps from 0 to 16, each of which goes a little nearer to the viewer
            let bias = if NINE { bias as f32 } else { max(0.0, min(bias, 16.0)).round() as f32 * -0.000005 };
            game.renderer.direct3d().set_depth_bias(bias);
        }),
        "set_alphatest" => change!(|game, args| {
            let test = (int(real(args, 2)) as u8, int(real(args, 1)) as u8);
            game.renderer.direct3d().set_alpha_test(Some(test).filter(|_| real(args, 0) > 0.5));
        }),
        "setsepalphablend" => change!(|game, args| {
            let blends = (blend(real(args, 1)), blend(real(args, 2)));
            game.renderer.direct3d().set_alpha_blend(Some(blends).filter(|_| real(args, 0) >= 1.0));
        }),
        // Older versions have limits for sizes that depend on the distance
        "setpointscale" => change!(|game, args| {
            let (size, scaling) = (real(args, 0) as f32, uint(real(args, 1)) != 0);
            let sprite = uint(real(args, args.len().saturating_sub(1))) != 0;
            game.renderer.direct3d().set_points(match (scaling, args.len() > 3) {
                (false, _) => Points { size, smallest: size, biggest: size, scale: None, sprite },
                (true, true) => Points {
                    size,
                    smallest: real(args, 2) as f32,
                    biggest: real(args, 3) as f32,
                    scale: Some([1.0, 1.0, 1.0]),
                    sprite,
                },
                (true, false) => Points {
                    size: size / 2.0,
                    smallest: 0.0,
                    biggest: 9999.0,
                    scale: Some([0.0, 0.0, 1.0]),
                    sprite,
                },
            });
        }),
        "set_light" => change!(|game, args| set_light::<NINE>(game, args)),
        "light_enabled" | "light_get_enabled" => |game, args| {
            let lights = game.renderer.get_lights();
            let light = usize::try_from(int(real(args, 0))).ok().and_then(|i| lights.get(i));
            Ok(light.map_or(false, |light| light.0).into())
        },
        "get_lighting" => ask!(|game| u8::from(game.renderer.get_lighting_enabled())),
        "light_get_ambient" => ask!(|game| game.renderer.get_ambient_colour()),
        "buffer_get_lights" => change!(|game, args| {
            let data = lights(game);
            if let Some(memory) = game.gm82.buffers.at_mut(real(args, 0), data.len()) {
                memory.copy_from_slice(&data);
            }
        }),
        "setrangefog" => change!(|game, args| {
            let kind = real(args, 0);
            let fog = if kind > 0.0 {
                Fog { colour: int(real(args, 1).round()), begin: real(args, 2) as f32, end: real(args, 3) as f32 }
            } else {
                game.renderer.direct3d().fog()
            };
            game.renderer.set_fog(Some(fog));
            if uint(kind) == 0 {
                game.renderer.set_fog(None);
            }
            game.renderer.direct3d().set_fog_kind(match kind {
                _ if kind < 2.0 => FogKind::Pixel,
                _ if kind == 2.0 => FogKind::Range,
                _ => FogKind::Vertex,
            });
        }),
        "get_fog_enabled" => ask!(|game| u8::from(game.renderer.get_fog().is_some())),
        "get_fog_color" => ask!(|game| game.renderer.direct3d().fog().colour),
        "get_fog_start" => ask!(|game| game.renderer.direct3d().fog().begin),
        "get_fog_end" => ask!(|game| game.renderer.direct3d().fog().end),

        "setviewport" => change!(|game, args| {
            game.renderer.direct3d().set_viewport(std::array::from_fn(|i| int(real(args, i))));
        }),
        "getviewportx" => ask!(|game| game.renderer.direct3d().viewport()[0]),
        "getviewporty" => ask!(|game| game.renderer.direct3d().viewport()[1]),
        "getviewportw" => ask!(|game| game.renderer.direct3d().viewport()[2]),
        "getviewporth" => ask!(|game| game.renderer.direct3d().viewport()[3]),
        "setzscale" => change!(|game, args| {
            game.renderer.direct3d().set_depth_range(real(args, 0) as f32, real(args, 1) as f32);
        }),
        "cleardepth" => |game, _| {
            game.renderer.direct3d().clear_depth();
            Ok(1.0.into())
        },
        "resize_backbuffer" => change!(|game, args| {
            let size = |i: usize| u32::try_from(int(real(args, i).round())).unwrap_or(0);
            game.resize_back_buffer(size(0), size(1));
        }),
        // These start the device anew. The window stays as it is.
        "setfullscreen" => |game, _| {
            game.renderer.direct3d().reset_states();
            Ok(1.0.into())
        },
        "setalphabuffer" => change!(|game, _args| game.renderer.direct3d().reset_states()),
        // There's always more than enough memory. The newer extension counts bytes, the older one megabytes.
        "getvideomem" => ask!(|_game| if NINE { 1073741824.0 } else { 1024.0 }),
        // What Direct3D 9 has at most
        "getmaxwidth" | "getmaxheight" => ask!(|game| game.renderer.max_texture_size().min(16384)),

        "transformvertex" => |game, args| {
            let world = game.renderer.get_model_matrix();
            Ok(point(game, transform_point(&world, std::array::from_fn(|i| real(args, i) as f32))))
        },
        "projectvertex" => |game, args| {
            let (view, projection) = game.renderer.direct3d_state().matrices();
            let both = multiply(&view, &projection);
            Ok(point(game, transform_point(&both, std::array::from_fn(|i| real(args, i) as f32))))
        },
        // Where the view matrix puts the middle
        "geteyepos" => |game, _| {
            let (view, _) = game.renderer.direct3d_state().matrices();
            let size = determinant(&view);
            Ok(point(game, std::array::from_fn(|i| cofactor(&view, i, 3) / size)))
        },
        "getvertexy" => ask!(|game| game.gm82.dx.point[1]),
        "getvertexz" => ask!(|game| game.gm82.dx.point[2]),
        "projection_get_determinant" => ask!(|game| determinant(&game.renderer.direct3d_state().matrices().1)),
        "set_matrix_from_buffer" => change!(|game, args| {
            if let Some(data) = game.gm82.buffers.at(real(args, 0), 64) {
                let mut values = words(data).map(f32::from_bits);
                game.renderer.set_model_matrix(std::array::from_fn(|_| values.next().unwrap_or(0.0)));
            }
        }),

        "surface_get_count" => ask!(|game| game.surfaces.count() as u32),
        // An address that belongs to this surface only
        "surface_ptr" => |game, args| {
            let surface = game.surfaces.get(int(real(args, 0)));
            Ok(surface.map_or(-4.0, |surface| 536870912.0 + f64::from(surface.atlas_ref.0) * 64.0).into())
        },
        "surface_set_depth" => |game, args| {
            let surface = game.surfaces.get(int(real(args, 0))).map(|surface| surface.atlas_ref);
            Ok(if surface.map_or(false, |s| game.renderer.direct3d().set_depth_surface(s)) { 0.0 } else { -1.0 }.into())
        },
        "surface_set_target_ext" => |game, args| {
            let index = (real(args, 0) as u32).clamp(1, 3) as usize;
            let id = real(args, 1);
            let surface = game.surfaces.get(int(id)).map(|surface| surface.atlas_ref);
            let known = id < 0.0 || surface.is_some();
            Ok((known && game.renderer.direct3d().set_extra_target(index, surface)).into())
        },
        "buffer_to_surface" => |game, args| Ok(write_surface::<NINE>(game, args).map_or(-1.0, |_| 0.0).into()),
        "surface_to_buffer" => |game, args| Ok(read_surface::<NINE>(game, args).map_or(-1.0, |_| 0.0).into()),
        // A part of a surface as hexadecimal digits
        "surface_to_grid" => |game, args| {
            let surface = game.surfaces.get(int(real(args, 0)));
            let [x, y, width, height] = [1, 2, 3, 4].map(|i| int(real(args, i)));
            let inside = surface.filter(|s| {
                let fits = |at: i32, size: i32, all: u32| at >= 0 && size > 0 && size <= all as i32 - at;
                fits(x, width, s.width) && fits(y, height, s.height)
            });
            let Some(surface) = inside else { return Ok("".into()) };
            game.renderer.flush_queue();
            let mut pixels = game.renderer.dump_sprite_part(surface.atlas_ref, x, y, width, height);
            pixels.chunks_exact_mut(4).for_each(|pixel| pixel.swap(0, 2));
            Ok(crate::gms::formats::hex(&pixels).into())
        },
        _ => return None,
    };
    Some(Function::Engine(function))
}

/// Keeps a point, and gives its x
fn point(game: &mut Game, point: [f32; 3]) -> Value {
    game.gm82.dx.point = point;
    f64::from(point[0]).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrices() {
        #[rustfmt::skip]
        let m = [
            2.0, 0.0, 0.0, 0.0,
            0.0, 0.0, 3.0, 0.0,
            0.0, -4.0, 0.0, 0.0,
            5.0, 6.0, 7.0, 1.0,
        ];
        assert_eq!(determinant(&IDENTITY), 1.0);
        assert_eq!(determinant(&m), 24.0);
        assert_eq!(multiply(&m, &IDENTITY), m);
        assert_eq!(transform_point(&m, [1.0, 1.0, 1.0]), [7.0, 2.0, 10.0]);
        // The inverse of the matrix, by its cofactors, gives the point back
        let inverse: Matrix = std::array::from_fn(|i| cofactor(&m, i % 4, i / 4) / 24.0);
        let back = transform_point(&inverse, [7.0, 2.0, 10.0]);
        assert!(back.iter().all(|x| (x - 1.0).abs() < 1e-6), "{:?}", back);
    }

    #[test]
    fn colours_are_swapped() {
        let call = |name: &str, args: &[f64]| match colours(name) {
            Some(Function::Pure(f)) => {
                let args: Vec<Value> = args.iter().map(|&x| x.into()).collect();
                real_value(&f(&args).unwrap())
            },
            _ => panic!("{} isn't there", name),
        };
        assert_eq!(call("argb_make_color", &[f64::from(0x112233), 1.0]), f64::from(0xFF332211u32));
        assert_eq!(call("argb_get_color", &[f64::from(0xFF332211u32)]), f64::from(0x112233));
        assert_eq!(call("argb_get_alpha", &[f64::from(0x80332211u32)]), 128.0 / 255.0);
        assert_eq!(call("buffer_surface_coord", &[3.0, 2.0, 100.0]), 812.0);
    }
}
