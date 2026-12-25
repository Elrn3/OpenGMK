//! gm82gltf.dll, GameMaker 8.2's extension for 3D scenes: what's in binary glTF 2.0 files (.glb). Its GML half makes
//! vertex buffers of that and draws them.
//!
//! Written for IWannaOpen after the glTF 2.0 specification. How the functions behave is taken from gm8runner
//! (github.com/cubeww/gm8runner), copyright (c) 2026 gm8runner contributors, under the MIT licence; the notice is in
//! IWannaOpen's docs/licences.md.
//!
//! What the functions give the address of is in buffers (see buffers.rs), as the other DLLs only find those.

use super::{buffers, path, real, text, Table};
use crate::{
    game::Game,
    gml::{self, Function, Value},
    gms::formats::{json_parse, Json},
};

/// For row vectors: the first four numbers are what x is multiplied with
type Matrix = [f32; 16];

#[derive(Default)]
pub struct State {
    files: Table<File>,
    /// Buffers for what the functions below work out: one for each
    results: [Option<u32>; 4],
}

const NODE_MATRIX: usize = 0;
const JOINT_MATRICES: usize = 1;
const SORTED_WEIGHTS: usize = 2;
const SPARSE_VALUES: usize = 3;

struct File {
    json: Json,
    /// The buffer with the file's binary part
    data: u32,
    /// The buffer with every material's colours, base and emissive, with four numbers each
    colours: u32,
    nodes: Vec<Node>,
}

/// Where a node is, which animations change
struct Node {
    parent: Option<usize>,
    translation: [f32; 3],
    rotation: [f32; 4],
    scale: [f32; 3],
    /// Instead of the three above
    matrix: Option<Matrix>,
    weights: Option<Vec<f32>>,
}

/// Where values are in the binary part
struct Accessor<'a> {
    json: &'a Json,
    count: usize,
    /// How many bytes one value has, and how many there are from one to the next
    size: usize,
    stride: usize,
    /// Not all of them have values in the file
    start: Option<usize>,
}

/// What's at a path like "meshes/1/name". A number is the place in a list or an object that this argument gives.
fn find<'a>(json: &'a Json, args: &[Value], path: &str) -> Option<&'a Json> {
    path.split('/').try_fold(json, |json, step| match step.parse() {
        Ok(argument) => index(args, argument).and_then(|i| json.nth(i)),
        Err(_) => json.get(step),
    })
}

fn index(args: &[Value], i: usize) -> Option<usize> {
    let x = real(args, i);
    (x >= 0.0).then_some(x as usize)
}

fn floats<const N: usize>(json: &Json, key: &str) -> Option<[f32; N]> {
    let mut values = json.get(key)?.items().iter().map(|x| x.number().unwrap_or(0.0) as f32);
    Some(std::array::from_fn(|_| values.next().unwrap_or(0.0)))
}

/// Numbers in the binary part
fn read_floats(data: &[u8], start: usize, count: usize) -> Option<Vec<f32>> {
    let bytes = data.get(start..start.checked_add(count.checked_mul(4)?)?)?;
    Some(bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
}

fn multiply(a: &Matrix, b: &Matrix) -> Matrix {
    std::array::from_fn(|i| (0..4).map(|j| a[i / 4 * 4 + j] * b[j * 4 + i % 4]).sum())
}

fn component_size(kind: usize) -> usize {
    match kind {
        5120 | 5121 => 1,
        5122 | 5123 => 2,
        5125 | 5126 => 4,
        _ => 0,
    }
}

impl Node {
    fn new(json: &Json, mesh: Option<&Json>) -> Self {
        let weights = json.get("weights").or_else(|| mesh?.get("weights"));
        Self {
            parent: None,
            translation: floats(json, "translation").unwrap_or([0.0; 3]),
            rotation: floats(json, "rotation").unwrap_or([0.0, 0.0, 0.0, 1.0]),
            scale: floats(json, "scale").unwrap_or([1.0; 3]),
            matrix: floats(json, "matrix"),
            weights: weights.map(|list| list.items().iter().map(|x| x.number().unwrap_or(0.0) as f32).collect()),
        }
    }

    /// From this node's space to its parent's
    fn matrix(&self) -> Matrix {
        if let Some(matrix) = self.matrix {
            return matrix
        }
        let ([x, y, z, w], [sx, sy, sz], [tx, ty, tz]) = (self.rotation, self.scale, self.translation);
        #[rustfmt::skip]
        let matrix = [
            sx * (1.0 - 2.0 * (y * y + z * z)), sx * 2.0 * (x * y + w * z), sx * 2.0 * (x * z - w * y), 0.0,
            sy * 2.0 * (x * y - w * z), sy * (1.0 - 2.0 * (x * x + z * z)), sy * 2.0 * (y * z + w * x), 0.0,
            sz * 2.0 * (x * z + w * y), sz * 2.0 * (y * z - w * x), sz * (1.0 - 2.0 * (x * x + y * y)), 0.0,
            tx, ty, tz, 1.0,
        ];
        matrix
    }
}

/// From a node's space to the scene's, or to the space of the node `top` above it
fn full_matrix(nodes: &[Node], node: usize, top: Option<usize>) -> Option<Matrix> {
    let mut node = nodes.get(node)?;
    let mut matrix = node.matrix();
    // A file that's wrong could have a circle
    for _ in 0..nodes.len() {
        match node.parent {
            Some(parent) if Some(parent) != top => {
                node = nodes.get(parent)?;
                matrix = multiply(&matrix, &node.matrix());
            },
            _ => break,
        }
    }
    Some(matrix)
}

fn accessor(json: &Json, i: usize) -> Option<Accessor<'_>> {
    let accessor = json.get("accessors")?.nth(i)?;
    let parts = match accessor.get("type").and_then(Json::text).unwrap_or_default() {
        b"SCALAR" => 1,
        b"VEC2" => 2,
        b"VEC3" => 3,
        b"VEC4" | b"MAT2" => 4,
        b"MAT3" => 9,
        b"MAT4" => 16,
        _ => 0,
    };
    let size = component_size(accessor.index("componentType").unwrap_or(0)) * parts;
    let view = accessor.index("bufferView").and_then(|view| json.get("bufferViews")?.nth(view));
    Some(Accessor {
        json: accessor,
        count: accessor.index("count").unwrap_or(0),
        size,
        stride: view.and_then(|view| view.index("byteStride")).unwrap_or(size),
        start: view.map(|view| view.index("byteOffset").unwrap_or(0) + accessor.index("byteOffset").unwrap_or(0)),
    })
}

impl Accessor<'_> {
    fn length(&self) -> usize {
        self.count.saturating_mul(self.stride)
    }

    /// Its values, if only some of them are in the file: the rest are 0, or what's in another place
    fn sparse(&self, json: &Json, data: &[u8]) -> Option<Vec<u8>> {
        let sparse = self.json.get("sparse")?;
        let mut values = match self.start {
            Some(start) => data.get(start..start.checked_add(self.length())?)?.to_vec(),
            None => vec![0; self.length()],
        };
        let place = |of: &Json| {
            let view = json.get("bufferViews")?.nth(of.index("bufferView")?)?;
            Some(view.index("byteOffset").unwrap_or(0) + of.index("byteOffset").unwrap_or(0))
        };
        let indices = sparse.get("indices")?;
        let index_size = component_size(indices.index("componentType")?);
        let (indices, new) = (place(indices)?, place(sparse.get("values")?)?);
        for i in 0..sparse.index("count")? {
            let index = data.get(indices + i * index_size..indices + (i + 1) * index_size)?;
            let index = index.iter().rev().fold(0, |index, &byte| index << 8 | usize::from(byte));
            let value = data.get(new + i * self.size..new + (i + 1) * self.size)?;
            values.get_mut(index * self.stride..index * self.stride + self.size)?.copy_from_slice(value);
        }
        Some(values)
    }
}

impl File {
    fn read(buffers: &mut buffers::State, file: &[u8]) -> Result<Self, String> {
        let word = |at: usize| {
            let bytes = file.get(at..at + 4).ok_or("the file ends too early")?;
            Ok::<_, String>(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize)
        };
        if !file.starts_with(b"glTF") || word(4)? != 2 {
            return Err("this isn't a binary glTF 2.0 file".into())
        }
        let (mut json, mut data) = (None, None);
        let (mut at, end) = (12, word(8)?.min(file.len()));
        while at < end {
            let (length, kind) = (word(at)?, word(at + 4)?);
            let chunk = file.get(at + 8..at + 8 + length).ok_or("the file ends too early")?;
            match &(kind as u32).to_le_bytes() {
                b"JSON" => json = Some(chunk),
                b"BIN\0" => data = Some(chunk),
                _ => (),
            }
            at += 8 + length;
        }
        let json = json.ok_or("there's no JSON in it")?;
        let json = json_parse(&json[..json.iter().rposition(|&byte| byte != 0).map_or(0, |last| last + 1)])?;
        if json.get("extensionsRequired").map_or(false, |list| !list.items().is_empty()) {
            return Err("it needs extensions of glTF".into())
        }
        if json.get("buffers").map_or(&[][..], Json::items).iter().skip(usize::from(data.is_some())).next().is_some() {
            return Err("some of its data is in other files".into())
        }

        let list = |key: &str| json.get(key).map_or(&[][..], Json::items);
        let mesh = |node: &Json| list("meshes").get(node.index("mesh")?);
        let mut nodes: Vec<_> = list("nodes").iter().map(|node| Node::new(node, mesh(node))).collect();
        for (i, node) in list("nodes").iter().enumerate() {
            for child in node.get("children").map_or(&[][..], Json::items).iter().filter_map(Json::number) {
                if let Some(child) = nodes.get_mut(child as usize) {
                    child.parent = Some(i);
                }
            }
        }
        let mut colours = Vec::new();
        for material in list("materials") {
            let base = material.get("pbrMetallicRoughness").and_then(|pbr| floats(pbr, "baseColorFactor"));
            let [r, g, b] = floats(material, "emissiveFactor").unwrap_or([0.0; 3]);
            let both = base.unwrap_or([1.0f32; 4]).into_iter().chain([r, g, b, 1.0]);
            colours.extend(both.flat_map(f32::to_le_bytes));
        }
        let data = buffers.create_own(data.unwrap_or_default().to_vec());
        Ok(Self { data, colours: buffers.create_own(colours), nodes, json })
    }

    /// How many things are in a list or an object. That's none if it's left out, and -1 if what it belongs to isn't
    /// there.
    fn count(&self, args: &[Value], path: &str) -> f64 {
        match (find(&self.json, args, path), path.rsplit_once('/')) {
            (Some(list), _) => list.len() as f64,
            (None, Some((owner, _))) if find(&self.json, args, owner).is_none() => -1.0,
            _ => 0.0,
        }
    }

    /// A number, or a bool as 1 or 0: what it is if it's left out, and -1 if what it belongs to isn't there. The
    /// extension keeps them with 32 bits.
    fn number(&self, args: &[Value], owner: &str, path: &str, default: f64) -> f64 {
        find(&self.json, args, owner).map_or(-1.0, |owner| match find(owner, args, path) {
            Some(Json::Bool(yes)) => f64::from(u8::from(*yes)),
            value => value.and_then(Json::number).map_or(default, |x| f64::from(x as f32)),
        })
    }

    fn text(&self, args: &[Value], owner: &str, path: &str, default: &str) -> Vec<u8> {
        find(&self.json, args, owner).map_or(Vec::new(), |owner| {
            find(owner, args, path).and_then(Json::text).unwrap_or(default.as_bytes()).to_vec()
        })
    }

    /// Which thing in a list has a name
    fn named(&self, args: &[Value], list: &str) -> f64 {
        let list = self.json.get(list).map_or(&[][..], Json::items);
        let place = list.iter().position(|item| item.get("name").and_then(Json::text) == Some(text(args, 1)));
        place.map_or(-1.0, |place| place as f64)
    }

    /// The name of something in an object
    fn key(&self, args: &[Value], path: &str, place: usize) -> Vec<u8> {
        match (find(&self.json, args, path), index(args, place)) {
            (Some(Json::Object(pairs)), Some(i)) => pairs.get(i).map_or(Vec::new(), |(key, _)| key.clone()),
            _ => Vec::new(),
        }
    }

    fn node(&self, args: &[Value]) -> Option<&Node> {
        self.nodes.get(index(args, 1)?)
    }

    fn sampler(&self, args: &[Value]) -> Option<&Json> {
        self.json.get("samplers")?.nth(find(&self.json, args, "textures/1")?.index("sampler")?)
    }

    fn image(&self, args: &[Value]) -> Option<&Json> {
        self.json.get("images")?.nth(find(&self.json, args, "textures/1")?.index("source")?)
    }

    /// The picture file of a texture
    fn picture<'a>(&self, buffers: &'a buffers::State, args: &[Value]) -> Option<&'a [u8]> {
        let view = self.json.get("bufferViews")?.nth(self.image(args)?.index("bufferView")?)?;
        let start = view.index("byteOffset").unwrap_or(0);
        buffers.get(self.data.into())?.data.get(start..start.checked_add(view.index("byteLength")?)?)
    }

    /// The numbers of a node's weights, biggest first
    fn sorted_weights(&self, args: &[Value]) -> Option<(Vec<usize>, &[f32])> {
        let weights = self.node(args)?.weights.as_deref()?;
        let mut order: Vec<_> = (0..weights.len()).collect();
        order.sort_by(|&a, &b| weights[b].total_cmp(&weights[a]));
        Some((order, weights))
    }

    /// The matrices for the joints of a skin: from the mesh as it was made to where each joint has moved it
    fn joints(&self, data: &[u8], args: &[Value]) -> Option<Vec<f32>> {
        let skin = find(&self.json, args, "skins/1")?;
        let unposed = skin.index("inverseBindMatrices").and_then(|i| accessor(&self.json, i));
        let mut matrices = Vec::new();
        for (i, joint) in skin.get("joints").map_or(&[][..], Json::items).iter().enumerate() {
            let mut matrix =
                full_matrix(&self.nodes, joint.number()? as usize, skin.index("skeleton")).unwrap_or([0.0; 16]);
            let unposed = unposed.as_ref().filter(|unposed| i < unposed.count).and_then(|unposed| {
                read_floats(data, unposed.start? + i * unposed.stride, 16)?.try_into().ok()
            });
            if let Some(unposed) = unposed {
                matrix = multiply(&unposed, &matrix);
            }
            matrices.extend(matrix);
        }
        Some(matrices)
    }

    /// Moves the nodes to where an animation has them at a time, in seconds. Gives whether the animation is over.
    fn animate(&mut self, data: &[u8], animation: usize, time: f64) -> Option<bool> {
        let animation = self.json.get("animations")?.nth(animation)?;
        let mut over = true;
        for channel in animation.get("channels").map_or(&[][..], Json::items) {
            let nodes = &mut self.nodes;
            let json = &self.json;
            let mut change = || {
                let target = channel.get("target")?;
                let node = nodes.get_mut(target.index("node")?)?;
                let what = target.get("path")?.text()?;
                let sampler = animation.get("samplers")?.nth(channel.index("sampler")?)?;
                let interpolation = sampler.get("interpolation").and_then(Json::text).unwrap_or(b"LINEAR");
                // The extension leaves these out
                if interpolation == b"CUBICSPLINE" {
                    return None
                }
                let times = accessor(json, sampler.index("input")?)?;
                let values = accessor(json, sampler.index("output")?)?;
                let is_float = |of: &Accessor| of.json.index("componentType") == Some(5126);
                if !is_float(&times) || !is_float(&values) || times.count == 0 {
                    return None
                }
                let place: &mut [f32] = match what {
                    b"rotation" => &mut node.rotation,
                    b"translation" => &mut node.translation,
                    b"scale" => &mut node.scale,
                    b"weights" => node.weights.as_mut()?,
                    _ => return None,
                };
                let length = place.len();
                let stride = if what == b"weights" { values.stride * length } else { values.stride };
                let time_of = |i: usize| Some(f64::from(read_floats(data, times.start? + i * times.stride, 1)?[0]));
                let value_of = |i: usize| read_floats(data, values.start? + i * stride, length);
                // The first time that's still to come
                let next = (0..times.count).find(|&i| time_of(i).map_or(false, |next| time < next));
                over &= next.is_none();
                match next {
                    Some(next) if next > 0 && interpolation == b"LINEAR" => {
                        let (from, to) = (value_of(next - 1)?, value_of(next)?);
                        let (start, end) = (time_of(next - 1)?, time_of(next)?);
                        let part = if end > start { ((time - start) / (end - start)) as f32 } else { 0.0 };
                        let (a, b) = if what == b"rotation" { turn(&from, &to, part) } else { (1.0 - part, part) };
                        for (place, (from, to)) in place.iter_mut().zip(from.iter().zip(&to)) {
                            *place = a * from + b * to;
                        }
                    },
                    Some(next) => place.copy_from_slice(&value_of(next.saturating_sub(1))?),
                    None => place.copy_from_slice(&value_of(times.count - 1)?),
                }
                if what != b"weights" {
                    node.matrix = None;
                }
                Some(())
            };
            let _ = change();
        }
        Some(over)
    }

    /// How many seconds an animation takes
    fn duration(&self, data: &[u8], animation: usize) -> Option<f64> {
        let samplers = self.json.get("animations")?.nth(animation)?.get("samplers");
        let last = |sampler: &Json| {
            let times = accessor(&self.json, sampler.index("input")?)?;
            Some(read_floats(data, times.start? + times.count.checked_sub(1)? * times.stride, 1)?[0])
        };
        let last = samplers.map_or(&[][..], Json::items).iter().filter_map(last).fold(0.0, f32::max);
        Some(last.into())
    }
}

/// How much of two rotations there is in one that's between them
fn turn(from: &[f32], to: &[f32], part: f32) -> (f32, f32) {
    let dot: f32 = from.iter().zip(to).map(|(a, b)| a * b).sum();
    let sign = if dot < 0.0 { -1.0 } else { 1.0 };
    let angle = dot.abs().min(1.0).acos();
    if angle > 0.001 {
        ((angle * (1.0 - part)).sin() / angle.sin(), sign * (angle * part).sin() / angle.sin())
    } else {
        (1.0 - part, sign * part)
    }
}

/// Puts what a function has worked out into its buffer, and gives the address
fn result(game: &mut Game, which: usize, bytes: Vec<u8>) -> f64 {
    let buffers = &mut game.gm82.buffers;
    let id = *game.gm82.gltf.results[which].get_or_insert_with(|| buffers.create_own(Vec::new()));
    if let Some(buffer) = buffers.get_mut(id.into()) {
        buffer.replace(bytes);
    }
    buffers.address(id.into()).into()
}

fn to_bytes(values: impl IntoIterator<Item = f32>) -> Vec<u8> {
    values.into_iter().flat_map(f32::to_le_bytes).collect()
}

/// The address of a material's colours
fn colour(game: &mut Game, args: &[Value], place: usize) -> f64 {
    let Some(file) = game.gm82.gltf.files.get(real(args, 0)) else { return -1.0 };
    match index(args, 1) {
        Some(i) if find(&file.json, args, "materials/1").is_some() => {
            f64::from(game.gm82.buffers.address(file.colours.into())) + (i * 32 + place * 16) as f64
        },
        _ => -1.0,
    }
}

/// The values of an accessor: their address in the file, or a copy if they have to be put together
fn values(game: &Game, args: &[Value]) -> Option<Result<(u32, usize), Vec<u8>>> {
    let file = game.gm82.gltf.files.get(real(args, 0))?;
    let accessor = accessor(&file.json, index(args, 1)?)?;
    if accessor.json.get("sparse").is_some() {
        let data = &game.gm82.buffers.get(file.data.into())?.data;
        return accessor.sparse(&file.json, data).map(Err)
    }
    accessor.start.map(|start| Ok((file.data, start)))
}

fn load(game: &mut Game, args: &[Value]) -> f64 {
    let name = path(game, args, 1);
    let absolute = name.starts_with(['/', '\\']) || name.as_bytes().get(1) == Some(&b':');
    let name = if absolute { name } else { format!("{}{}{}", path(game, args, 0), std::path::MAIN_SEPARATOR, name) };
    let file = std::fs::read(&name).map_err(|e| e.to_string());
    match file.and_then(|file| File::read(&mut game.gm82.buffers, &file)) {
        Ok(file) => game.gm82.gltf.files.add(file).into(),
        Err(e) => {
            eprintln!("gm82gltf: can't read {}: {}", name, e);
            -1.0
        },
    }
}

fn close(game: &mut Game, file: File) {
    game.gm82.buffers.destroy(file.data.into());
    game.gm82.buffers.destroy(file.colours.into());
}

pub fn lookup(sym: &str) -> Option<Function> {
    /// A function that looks something up in a file, and what it gives if there's no such file
    macro_rules! look {
        ($none:expr, |$file:ident, $args:ident| $body:expr) => {
            |game, $args| {
                Ok(match game.gm82.gltf.files.get(real($args, 0)) {
                    Some($file) => Value::from($body),
                    None => Value::from($none),
                })
            }
        };
    }
    macro_rules! count {
        ($path:literal) => {
            look!(-1.0, |file, args| file.count(args, $path))
        };
    }
    /// What it belongs to and where it is there, and what it is if it's left out
    macro_rules! number {
        ($owner:literal, $path:literal, $default:expr) => {
            look!(-1.0, |file, args| file.number(args, $owner, $path, $default))
        };
        ($owner:literal, $path:literal) => {
            number!($owner, $path, -1.0)
        };
    }
    macro_rules! text {
        ($owner:literal, $path:literal, $default:literal) => {
            look!("", |file, args| file.text(args, $owner, $path, $default))
        };
        ($owner:literal, $path:literal) => {
            text!($owner, $path, "")
        };
    }
    macro_rules! node {
        (|$node:ident| $body:expr) => {
            look!(-1.0, |file, args| file.node(args).map_or(-1.0, |$node| f64::from($body)))
        };
    }
    macro_rules! wrap {
        ($key:literal) => {
            look!(10497.0, |file, args| {
                let wrap = file.sampler(args).and_then(|sampler| sampler.get($key)?.number());
                wrap.unwrap_or(10497.0)
            })
        };
    }

    let function: fn(&mut Game, &[Value]) -> gml::Result<Value> = match sym {
        "__gltf_load" => |game, args| Ok(load(game, args).into()),
        "__gltf_destroy" => |game, args| {
            if let Some(file) = game.gm82.gltf.files.remove(real(args, 0)) {
                close(game, file);
            }
            Ok(0.0.into())
        },
        "__gltf_reset" => |game, _| {
            let files = std::mem::take(&mut game.gm82.gltf.files);
            files.all.into_values().for_each(|file| close(game, file));
            Ok(0.0.into())
        },

        "gltf_animation_count" => count!("animations"),
        "gltf_get_animation" => look!(-1.0, |file, args| file.named(args, "animations")),
        "gltf_animation_name" => text!("animations/1", "name"),
        "__gltf_animate" => |game, args| {
            let gm82 = &mut game.gm82;
            let over = gm82.gltf.files.get_mut(real(args, 0)).and_then(|file| {
                let data = &gm82.buffers.get(file.data.into())?.data;
                file.animate(data, index(args, 1)?, real(args, 2))
            });
            Ok(over.map_or(-1.0, |over| f64::from(u8::from(over))).into())
        },
        "__gltf_animation_length" => |game, args| {
            let seconds = game.gm82.gltf.files.get(real(args, 0)).and_then(|file| {
                file.duration(&game.gm82.buffers.get(file.data.into())?.data, index(args, 1)?)
            });
            Ok(seconds.unwrap_or(-1.0).into())
        },

        "gltf_skin_skeleton" => number!("skins/1", "skeleton"),
        "gltf_skin_joint_count" => count!("skins/1/joints"),
        "gltf_skin_joints" => |game, args| {
            let matrices = game.gm82.gltf.files.get(real(args, 0)).and_then(|file| {
                file.joints(&game.gm82.buffers.get(file.data.into())?.data, args)
            });
            Ok(matrices.map_or(-1.0, |matrices| result(game, JOINT_MATRICES, to_bytes(matrices))).into())
        },

        "gltf_scene" => look!(-1.0, |file, _args| file.json.get("scene").and_then(Json::number).unwrap_or(-1.0)),
        "gltf_scene_count" => count!("scenes"),
        "gltf_get_scene" => look!(-1.0, |file, args| file.named(args, "scenes")),
        "gltf_scene_name" => text!("scenes/1", "name"),
        "gltf_scene_node_count" => count!("scenes/1/nodes"),
        "gltf_scene_node" => number!("scenes/1", "nodes/2"),

        "gltf_node_count" => count!("nodes"),
        "gltf_get_node" => look!(-1.0, |file, args| file.named(args, "nodes")),
        "gltf_node_name" => text!("nodes/1", "name"),
        "gltf_node_tx" => node!(|node| node.translation[0]),
        "gltf_node_ty" => node!(|node| node.translation[1]),
        "gltf_node_tz" => node!(|node| node.translation[2]),
        "gltf_node_rx" => node!(|node| node.rotation[0]),
        "gltf_node_ry" => node!(|node| node.rotation[1]),
        "gltf_node_rz" => node!(|node| node.rotation[2]),
        "gltf_node_rw" => node!(|node| node.rotation[3]),
        "gltf_node_sx" => node!(|node| node.scale[0]),
        "gltf_node_sy" => node!(|node| node.scale[1]),
        "gltf_node_sz" => node!(|node| node.scale[2]),
        "gltf_node_parent" => node!(|node| node.parent.map_or(-1.0, |parent| parent as f64)),
        "gltf_node_child_count" => count!("nodes/1/children"),
        "gltf_node_child" => number!("nodes/1", "children/2"),
        "gltf_node_camera" => number!("nodes/1", "camera"),
        "gltf_node_mesh" => number!("nodes/1", "mesh"),
        "gltf_node_skin" => number!("nodes/1", "skin"),
        "gltf_node_matrix_pointer" => |game, args| {
            let nodes = game.gm82.gltf.files.get(real(args, 0)).map(|file| &file.nodes);
            let matrix = nodes.and_then(|nodes| full_matrix(nodes, index(args, 1)?, None));
            Ok(matrix.map_or(-1.0, |matrix| result(game, NODE_MATRIX, to_bytes(matrix))).into())
        },
        "gltf_node_weight_count" => look!(-1.0, |file, args| match file.node(args).map(|node| &node.weights) {
            Some(Some(weights)) => weights.len() as f64,
            _ if find(&file.json, args, "nodes/1/mesh").is_some() => 0.0,
            _ => -1.0,
        }),
        "gltf_node_sorted_morph" => look!(-1.0, |file, args| {
            let order = file.sorted_weights(args);
            order.and_then(|(order, _)| Some(*order.get(index(args, 2)?)? as f64)).unwrap_or(-1.0)
        }),
        "gltf_node_sorted_weights_spaced_pointer" => |game, args| {
            let file = game.gm82.gltf.files.get(real(args, 0));
            let spaced = file.and_then(|file| file.sorted_weights(args)).map(|(order, weights)| {
                to_bytes(order.into_iter().flat_map(|i| [weights[i], 0.0, 0.0, 0.0]))
            });
            Ok(spaced.map_or(0.0, |spaced| result(game, SORTED_WEIGHTS, spaced)).into())
        },

        "gltf_camera_type" => text!("cameras/1", "type"),
        "gltf_camera_aspect" => number!("cameras/1/perspective", "aspectRatio", 0.0),
        "gltf_camera_yfov" => number!("cameras/1/perspective", "yfov", 0.0),
        "gltf_camera_zfar" => number!("cameras/1/perspective", "zfar", 0.0),
        "gltf_camera_znear" => number!("cameras/1/perspective", "znear", 0.0),

        "gltf_mesh_count" => count!("meshes"),
        "gltf_mesh_primitive_count" => count!("meshes/1/primitives"),
        "gltf_mesh_primitive_material" => number!("meshes/1/primitives/2", "material"),
        "gltf_mesh_primitive_mode" => number!("meshes/1/primitives/2", "mode", 4.0),
        "gltf_mesh_primitive_indices_accessor" => number!("meshes/1/primitives/2", "indices"),
        "gltf_mesh_primitive_attribute_count" => count!("meshes/1/primitives/2/attributes"),
        "gltf_mesh_primitive_attribute_semantic" => {
            look!("", |file, args| file.key(args, "meshes/1/primitives/2/attributes", 3))
        },
        "gltf_mesh_primitive_attribute_accessor" => number!("meshes/1/primitives/2/attributes", "3"),
        "gltf_mesh_primitive_morph_count" => count!("meshes/1/primitives/2/targets"),
        "gltf_mesh_primitive_morph" => look!(-1.0, |file, args| match index(args, 4) {
            Some(0) => file.number(args, "meshes/1/primitives/2/targets/3", "POSITION", -1.0),
            Some(1) => file.number(args, "meshes/1/primitives/2/targets/3", "NORMAL", -1.0),
            Some(2) => file.number(args, "meshes/1/primitives/2/targets/3", "TANGENT", -1.0),
            _ => -1.0,
        }),
        "gltf_mesh_primitive_morph_attribute_count" => count!("meshes/1/primitives/2/targets/3"),
        "gltf_mesh_primitive_morph_attribute_semantic" => {
            look!("", |file, args| file.key(args, "meshes/1/primitives/2/targets/3", 4))
        },
        "gltf_mesh_primitive_morph_attribute_accessor" => number!("meshes/1/primitives/2/targets/3", "4"),

        "gltf_accessor_type" => text!("accessors/1", "type"),
        "gltf_accessor_component_type" => number!("accessors/1", "componentType"),
        "gltf_accessor_normalized" => number!("accessors/1", "normalized", 0.0),
        "gltf_accessor_stride" => look!(-1.0, |file, args| {
            index(args, 1).and_then(|i| accessor(&file.json, i)).map_or(-1.0, |accessor| accessor.stride as f64)
        }),
        "gltf_accessor_size" => look!(-1.0, |file, args| {
            index(args, 1).and_then(|i| accessor(&file.json, i)).map_or(-1.0, |accessor| accessor.length() as f64)
        }),
        "gltf_accessor_pointer" => |game, args| {
            Ok(match values(game, args) {
                Some(Ok((data, start))) => f64::from(game.gm82.buffers.address(data.into())) + start as f64,
                Some(Err(copy)) => result(game, SPARSE_VALUES, copy),
                None => -1.0,
            }
            .into())
        },
        "gltf_accessor_copy" => |game, args| {
            let length = index(args, 3).unwrap_or(0);
            let values = match values(game, args) {
                Some(Ok((data, start))) => {
                    let data = game.gm82.buffers.get(data.into()).map(|buffer| &buffer.data);
                    data.and_then(|data| data.get(start..start + length)).map(<[u8]>::to_vec)
                },
                Some(Err(copy)) => Some(copy).filter(|copy| copy.len() == length),
                None => None,
            };
            let place = values.and_then(|values| Some((game.gm82.buffers.at_mut(real(args, 2), length)?, values)));
            Ok(match place {
                Some((place, values)) => {
                    place.copy_from_slice(&values);
                    0.0
                },
                None => -1.0,
            }
            .into())
        },

        "gltf_material_base_texture" => number!("materials/1", "pbrMetallicRoughness/baseColorTexture/index"),
        "gltf_material_base_texcoord" => {
            number!("materials/1/pbrMetallicRoughness/baseColorTexture", "texCoord", 0.0)
        },
        "gltf_material_base_color_pointer" => |game, args| Ok(colour(game, args, 0).into()),
        "gltf_material_roughness" => number!("materials/1", "pbrMetallicRoughness/roughnessFactor", 1.0),
        "gltf_material_metalness" => number!("materials/1", "pbrMetallicRoughness/metallicFactor", 1.0),
        "gltf_material_roughness_texture" => {
            number!("materials/1", "pbrMetallicRoughness/metallicRoughnessTexture/index")
        },
        "gltf_material_roughness_texcoord" => {
            number!("materials/1/pbrMetallicRoughness/metallicRoughnessTexture", "texCoord", 0.0)
        },
        "gltf_material_normal_texture" => number!("materials/1", "normalTexture/index"),
        "gltf_material_normal_texcoord" => number!("materials/1/normalTexture", "texCoord", 0.0),
        "gltf_material_normal_scale" => number!("materials/1/normalTexture", "scale", 1.0),
        "gltf_material_occlusion_texture" => number!("materials/1", "occlusionTexture/index"),
        "gltf_material_occlusion_texcoord" => number!("materials/1/occlusionTexture", "texCoord", 0.0),
        "gltf_material_occlusion_strength" => number!("materials/1/occlusionTexture", "strength", 1.0),
        "gltf_material_emissive_texture" => number!("materials/1", "emissiveTexture/index"),
        "gltf_material_emissive_texcoord" => number!("materials/1/emissiveTexture", "texCoord", 0.0),
        "gltf_material_emissive_color_pointer" => |game, args| Ok(colour(game, args, 1).into()),
        "gltf_material_alpha_mode" => text!("materials/1", "alphaMode", "OPAQUE"),
        "gltf_material_alpha_cutoff" => number!("materials/1", "alphaCutoff", 0.5),
        "gltf_material_double_sided" => number!("materials/1", "doubleSided", 0.0),

        "gltf_texture_count" => count!("textures"),
        "gltf_texture_wrap_h" => wrap!("wrapS"),
        "gltf_texture_wrap_v" => wrap!("wrapT"),
        "gltf_texture_interpolation" => look!(10497.0, |file, args| match file.sampler(args) {
            Some(sampler) => f64::from(u8::from(sampler.index("magFilter") != Some(9728))),
            None => 10497.0,
        }),
        "gltf_texture_type" => look!("", |file, args| {
            file.image(args).and_then(|image| image.get("mimeType")?.text()).unwrap_or_default().to_vec()
        }),
        "gltf_texture_size" => |game, args| {
            let file = game.gm82.gltf.files.get(real(args, 0));
            let picture = file.and_then(|file| file.picture(&game.gm82.buffers, args));
            Ok(picture.map_or(-1.0, |picture| picture.len() as f64).into())
        },
        "gltf_texture_save" => |game, args| {
            let file = game.gm82.gltf.files.get(real(args, 0));
            let picture = file.and_then(|file| file.picture(&game.gm82.buffers, args));
            let saved = picture.map_or(false, |picture| std::fs::write(path(game, args, 2), picture).is_ok());
            Ok(if saved { 0.0 } else { -1.0 }.into())
        },
        "gltf_texture_copy" => |game, args| {
            let file = game.gm82.gltf.files.get(real(args, 0));
            let picture = file.and_then(|file| file.picture(&game.gm82.buffers, args)).map(<[u8]>::to_vec);
            let picture = picture.filter(|picture| Some(picture.len()) == index(args, 3));
            Ok(match picture {
                Some(picture) => match game.gm82.buffers.at_mut(real(args, 2), picture.len()) {
                    Some(place) => {
                        place.copy_from_slice(&picture);
                        0.0
                    },
                    None => -1.0,
                },
                None => -1.0,
            }
            .into())
        },
        _ => return None,
    };
    Some(Function::Engine(function))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glb(json: &str, data: &[u8]) -> Vec<u8> {
        let mut json = json.as_bytes().to_vec();
        json.resize(json.len().next_multiple_of(4), b' ');
        let mut file = b"glTF\x02\0\0\0".to_vec();
        file.extend(((28 + json.len() + data.len()) as u32).to_le_bytes());
        for (kind, chunk) in [(b"JSON", &json[..]), (b"BIN\0", data)] {
            file.extend((chunk.len() as u32).to_le_bytes());
            file.extend(kind);
            file.extend(chunk);
        }
        file
    }

    fn arguments(values: &[f64]) -> Vec<Value> {
        values.iter().map(|&x| x.into()).collect()
    }

    #[test]
    fn what_is_in_a_file() {
        let json = r#"{"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[1]}],
            "nodes":[{"mesh":0,"translation":[1,2,3]},{"children":[0],"scale":[2,2,2]}],
            "materials":[{"normalTexture":{"index":7}}],
            "meshes":[{"weights":[0.25,0.5],"primitives":[{"attributes":{"POSITION":0,"NORMAL":3}}]}],
            "accessors":[{"bufferView":0,"byteOffset":4,"componentType":5126,"count":2,"type":"VEC3"}],
            "bufferViews":[{"buffer":0,"byteOffset":8,"byteLength":36}],"buffers":[{"byteLength":44}]}"#;
        let mut buffers = buffers::State::default();
        let file = File::read(&mut buffers, &glb(json, &[0; 44])).unwrap();
        let args = arguments(&[1.0, 0.0, 0.0, 1.0]);
        assert_eq!(file.count(&args, "nodes"), 2.0);
        assert_eq!(file.count(&args, "nodes/1/children"), 0.0);
        assert_eq!(file.count(&arguments(&[1.0, 2.0]), "nodes/1/children"), -1.0);
        assert_eq!(file.number(&args, "meshes/1/primitives/2", "mode", 4.0), 4.0);
        assert_eq!(file.number(&args, "meshes/1/primitives/2/attributes", "3", -1.0), 3.0);
        assert_eq!(file.key(&args, "meshes/1/primitives/2/attributes", 3), b"NORMAL");
        assert_eq!(file.number(&args, "materials/1", "normalTexture/index", -1.0), 7.0);
        assert_eq!(file.number(&args, "materials/1/emissiveTexture", "texCoord", 0.0), -1.0);
        let accessor = accessor(&file.json, 0).unwrap();
        assert_eq!((accessor.start, accessor.stride, accessor.length()), (Some(12), 12, 24));
        let (order, weights) = file.sorted_weights(&args).unwrap();
        assert_eq!((order, weights), (vec![1, 0], &[0.25, 0.5][..]));
        // The parent's scale comes after the node's own place
        let matrix = full_matrix(&file.nodes, 0, None).unwrap();
        assert_eq!((matrix[0], &matrix[12..]), (2.0, &[2.0, 4.0, 6.0, 1.0][..]));
        // The program's own buffers don't use up numbers that games get
        assert_eq!(buffers.create(), 1);
    }

    #[test]
    fn animations() {
        let json = r#"{"nodes":[{}],"animations":[{"samplers":[{"input":0,"output":1}],
            "channels":[{"sampler":0,"target":{"node":0,"path":"scale"}}]}],
            "accessors":[{"bufferView":0,"componentType":5126,"count":2,"type":"SCALAR"},
                {"bufferView":1,"componentType":5126,"count":2,"type":"VEC3"}],
            "bufferViews":[{"byteOffset":0,"byteLength":8},{"byteOffset":8,"byteLength":24}],"buffers":[{}]}"#;
        let data = to_bytes([1.0, 3.0, 1.0, 1.0, 1.0, 5.0, 1.0, 3.0]);
        let mut file = File::read(&mut buffers::State::default(), &glb(json, &data)).unwrap();
        assert_eq!(file.duration(&data, 0), Some(3.0));
        assert_eq!(file.animate(&data, 0, 1.5), Some(false));
        assert_eq!(file.nodes[0].scale, [2.0, 1.0, 1.5]);
        assert_eq!(file.animate(&data, 0, 3.0), Some(true));
        assert_eq!(file.nodes[0].scale, [5.0, 1.0, 3.0]);
        assert_eq!(file.animate(&data, 1, 0.0), None);
    }

    #[test]
    fn rotations() {
        // A quarter turn around z brings x to y
        let half = std::f32::consts::FRAC_1_SQRT_2;
        let mut node = Node::new(&Json::Null, None);
        node.rotation = [0.0, 0.0, half, half];
        let matrix = node.matrix();
        assert!(matrix[0].abs() < 1e-6 && (matrix[1] - 1.0).abs() < 1e-6 && (matrix[4] + 1.0).abs() < 1e-6);
        let (a, b) = turn(&[0.0, 0.0, 0.0, 1.0], &[0.0, 0.0, half, half], 0.5);
        assert!((b * half - (std::f32::consts::PI / 8.0).sin()).abs() < 1e-6 && (a - b).abs() < 1e-6);
    }
}
