//! IWannaOpen: writes the shader programs that the small PC's pictures are drawn with (see graphics.rs).
//!
//! Without shaders, a game says with Direct3D's settings how vertices and textures become pixels. There's a program for
//! every combination of them that comes up (`Fixed`). A game's own shaders are in GLSL ES 1.00, which has to be spelt
//! differently here and there, and gets something in front and behind (`write_shaders`).
//!
//! Numbers that stand for something are Direct3D's. Positions are Direct3D's as well until the last line of a vertex
//! shader: up is up, depths go from 0 to 1, and the middles of pixels are at whole numbers. The pictures are upside
//! down for OpenGL, so that their first row is the top one.

use crate::gms::shaders::{code_words, lines, respell};
use minipc::graphics::{render, stage, usage, Matrix, Original, State, IDENTITY, STAGES};
use std::fmt::Write;

/// What a program has to do
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    pub way: Way,
    /// The comparison that a pixel's alpha has to pass, or 0
    alpha_test: u8,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Way {
    /// What Direct3D's settings say
    Fixed(Fixed),
    /// A game's own shaders for vertices and for pixels, by their numbers
    Shaders(u32, u32),
}

impl Key {
    /// What it takes to draw with these settings. None if there's only half a program for it.
    pub fn new(state: &State) -> Option<Self> {
        const ALWAYS: u32 = 8;
        let way = match (state.vertex_shader, state.pixel_shader) {
            (None, None) => Way::Fixed(Fixed::new(state)),
            (Some(vertex), Some(pixel)) => Way::Shaders(vertex, pixel),
            _ => return None,
        };
        let function = state.render[render::ALPHA_FUNCTION];
        let alpha_test = if state.is_on(render::ALPHA_TEST) && function != ALWAYS { function as u8 } else { 0 };
        Some(Self { way, alpha_test })
    }

    /// The program for a game's own shaders with the usual settings
    pub fn usual(vertex: u32, pixel: u32) -> Self {
        Self { way: Way::Shaders(vertex, pixel), alpha_test: 0 }
    }
}

/// Everything about Direct3D's settings that makes a difference for the program
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Fixed {
    /// Vertices already say where on the picture they are
    placed: bool,
    normal: bool,
    color: bool,
    shine: bool,
    size: bool,
    lighting: Option<Lighting>,
    stages: Vec<Stage>,
    /// Whether the second color is added at the end
    adds_shine: bool,
    /// Whether a triangle has the same colors everywhere
    flat: bool,
    fog: Fog,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Lighting {
    /// The kinds of the lights that are on
    lights: Vec<u8>,
    normalize: bool,
    shine: bool,
    /// Whether it matters for shine where the viewer is
    local: bool,
    /// Where the material's diffuse, specular, ambient and emissive colors come from
    sources: [u8; 4],
}

/// A step in which a texture is put on
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Stage {
    /// The operation and its arguments 1, 2 and 0
    color: [u8; 4],
    alpha: [u8; 4],
    /// The result isn't the color, but kept on the side
    aside: bool,
    /// Whether there's a texture that's used
    textured: bool,
    /// Which of the vertices' coordinates it takes, or how they're made
    coordinates: u32,
    transform: u32,
}

/// How much of a pixel's color is left, and how much is fog
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Fog {
    Off,
    /// The alpha of the vertices' second color says it
    Given,
    /// By how far vertices are in front of the camera, or away from it
    ByVertex { formula: u8, away: bool },
    /// By the depth of pixels, or by how far they're in front of the camera
    ByPixel { formula: u8, depth: bool },
}

const TEXTURE: u8 = 2;

/// Which of its arguments 1, 2 and 0 an operation uses
fn arguments(operation: u8) -> [bool; 3] {
    match operation {
        2 | 17 => [true, false, false],
        3 => [false, true, false],
        25 | 26 => [true, true, true],
        _ => [true, true, false],
    }
}

impl Fixed {
    fn new(state: &State) -> Self {
        let has = |what: u8, index: u8| state.layout.iter().any(|e| e.usage == what && e.index == index);
        let placed = has(usage::PLACE, 0);
        let setting = |n: usize| state.render[n];
        let lighting = (!placed && state.is_on(render::LIGHTING)).then(|| {
            let vertices = state.is_on(render::COLOR_VERTEX);
            let source = |n: usize| match setting(n) {
                1 if vertices && has(usage::COLOR, 0) => 1,
                2 if vertices && has(usage::COLOR, 1) => 2,
                // The material's own
                _ => 0,
            };
            Lighting {
                lights: state.lights.iter().filter(|l| l.1.on).take(8).map(|l| l.1.kind as u8).collect(),
                normalize: state.is_on(render::NORMALIZE),
                shine: state.is_on(render::SPECULAR),
                local: state.is_on(render::LOCAL_VIEWER),
                sources: [
                    source(render::DIFFUSE_SOURCE),
                    source(render::SPECULAR_SOURCE),
                    source(render::AMBIENT_SOURCE),
                    source(render::EMISSIVE_SOURCE),
                ],
            }
        });
        let mut stages = Vec::new();
        for (n, set) in state.stages.iter().enumerate().take(STAGES) {
            if set[stage::COLOR_OPERATION] <= 1 {
                break
            }
            // The arguments that aren't used make no difference
            let part = |operation: usize, places: [usize; 3]| {
                let operation = set[operation] as u8;
                let used = arguments(operation);
                let argument = |n: usize| if used[n] && operation > 1 { set[places[n]] as u8 } else { 0 };
                [operation, argument(0), argument(1), argument(2)]
            };
            let color = part(
                stage::COLOR_OPERATION,
                [stage::COLOR_ARGUMENT_1, stage::COLOR_ARGUMENT_2, stage::COLOR_ARGUMENT_0],
            );
            let alpha = part(
                stage::ALPHA_OPERATION,
                [stage::ALPHA_ARGUMENT_1, stage::ALPHA_ARGUMENT_2, stage::ALPHA_ARGUMENT_0],
            );
            let looks = |part: [u8; 4]| {
                matches!(part[0], 13 | 15) || part[1..].iter().any(|argument| argument & 15 == TEXTURE)
            };
            let textured = state.textures[n].is_some() && (looks(color) || looks(alpha));
            let (coordinates, transform) = match (textured, placed) {
                (false, _) => (0, 0),
                (true, true) => (set[stage::COORDINATES] & 7, 0),
                (true, false) => (set[stage::COORDINATES] & 0xf0007, set[stage::TRANSFORM] & 0x107),
            };
            let aside = set[stage::RESULT] & 15 == 5;
            stages.push(Stage { color, alpha, aside, textured, coordinates, transform });
        }
        let fog = match (setting(render::FOG_TABLE_MODE) as u8, setting(render::FOG_VERTEX_MODE) as u8) {
            _ if !state.is_on(render::FOG) => Fog::Off,
            (0, 0) => Fog::Given,
            (0, _) if placed => Fog::Given,
            (0, formula) => Fog::ByVertex { formula, away: state.is_on(render::RANGE_FOG) },
            // A projection that doesn't make far things smaller has no distances
            (formula, _) => {
                let p = &state.projection;
                let depth = placed || [p[3], p[7], p[11], p[15]] == [0.0, 0.0, 0.0, 1.0];
                Fog::ByPixel { formula, depth }
            },
        };
        Self {
            placed,
            normal: has(usage::NORMAL, 0),
            color: has(usage::COLOR, 0),
            shine: has(usage::COLOR, 1),
            size: has(usage::POINT_SIZE, 0),
            lighting,
            stages,
            adds_shine: state.is_on(render::SPECULAR),
            flat: state.render[render::SHADE_MODE] == 1,
            fog,
        }
    }

    /// Whether triangles have the same colors everywhere
    pub fn is_flat(&self) -> bool {
        self.flat
    }
}

/// A program as text
pub struct Text {
    pub vertex: String,
    pub pixel: String,
    /// The values that it takes from vertices: their names, and what they are (`usage`, and which one of those)
    pub inputs: Vec<(String, u8, u8)>,
}

/// The numbers that a program can get from outside: their names, and whether they're matrices. All others are `vec4`s.
pub const VALUES: &[(&str, bool)] = &[
    ("shift", false),
    ("area", false),
    ("transform", true),
    ("to_camera", true),
    ("normal_to_camera", true),
    ("texture_matrices", true),
    ("factor", false),
    ("constants", false),
    ("fog", false),
    ("fog_color", false),
    ("alpha_reference", false),
    ("material", false),
    ("ambient", false),
    ("lights", false),
    ("size", false),
    ("size_by_distance", false),
];

/// How many `vec4`s there are for each light
const LIGHT: usize = 7;

/// a, then b
fn multiply(a: &Matrix, b: &Matrix) -> Matrix {
    std::array::from_fn(|n| (0..4).map(|k| a[n / 4 * 4 + k] * b[4 * k + n % 4]).sum())
}

/// What turns normals the way `matrix` turns everything else
fn normal_matrix(m: &Matrix) -> Matrix {
    let at = |row: usize, column: usize| m[4 * (row % 3) + column % 3];
    let minor = |row: usize, column: usize| {
        at(row + 1, column + 1) * at(row + 2, column + 2) - at(row + 1, column + 2) * at(row + 2, column + 1)
    };
    let size: f32 = (0..3).map(|column| at(0, column) * minor(0, column)).sum();
    if size == 0.0 {
        return *m
    }
    let mut result = IDENTITY;
    for n in 0..9 {
        result[n / 3 * 4 + n % 3] = minor(n / 3, n % 3) / size;
    }
    result
}

/// Red, green, blue and alpha of a color
pub fn split_color(color: u32) -> [f32; 4] {
    [16, 8, 0, 24].map(|place| (color >> place & 255) as f32 / 255.0)
}

/// One of the `VALUES` for these settings. `moved` is how far everything is moved to the right and down, in pixels, so
/// that edges right on the middles of pixels are where Direct3D has them.
pub fn value(name: &str, state: &State, moved: (f32, f32)) -> Vec<f32> {
    let view = &state.viewport;
    let (width, height) = (view.width.max(1) as f32, view.height.max(1) as f32);
    let camera = || multiply(&state.world, &state.view);
    match name {
        // The middles of pixels are half a pixel further to the right and down in OpenGL
        "shift" => vec![(1.0 + 2.0 * moved.0) / width, (1.0 + 2.0 * moved.1) / height, 0.0, 0.0],
        "area" => vec![view.x as f32, view.y as f32, 2.0 / width, 2.0 / height],
        "transform" => multiply(&camera(), &state.projection).to_vec(),
        "to_camera" => camera().to_vec(),
        "normal_to_camera" => normal_matrix(&camera()).to_vec(),
        "texture_matrices" => state.texture_matrices.concat(),
        "factor" => split_color(state.render[render::TEXTURE_FACTOR]).to_vec(),
        "constants" => state.stages.iter().flat_map(|stage| split_color(stage[stage::CONSTANT])).collect(),
        "fog" => [render::FOG_START, render::FOG_END, render::FOG_DENSITY].map(|n| state.number(n)).to_vec(),
        "fog_color" => split_color(state.render[render::FOG_COLOR]).to_vec(),
        "alpha_reference" => vec![(state.render[render::ALPHA_REFERENCE] & 255) as f32],
        "material" => {
            let m = &state.material;
            [m.diffuse, m.specular, m.ambient, m.emissive, [m.power, 0.0, 0.0, 0.0]].concat()
        },
        "ambient" => split_color(state.render[render::AMBIENT]).to_vec(),
        "lights" => {
            let mut values = Vec::new();
            for (_, light) in state.lights.iter().filter(|light| light.1.on).take(8) {
                let turn = |[x, y, z]: [f32; 3], w: f32| -> [f32; 3] {
                    let v = &state.view;
                    std::array::from_fn(|n| x * v[n] + y * v[4 + n] + z * v[8 + n] + w * v[12 + n])
                };
                let [x, y, z] = turn(light.position, 1.0);
                let direction = turn(light.direction, 0.0);
                let length = direction.iter().map(|part| part * part).sum::<f32>().sqrt().max(f32::MIN_POSITIVE);
                let [dx, dy, dz] = direction.map(|part| part / length);
                let [a, b, c] = light.attenuation;
                let [inner, outer] = light.angles.map(|angle| (angle / 2.0).cos());
                values.extend_from_slice(&light.diffuse);
                values.extend_from_slice(&light.specular);
                values.extend_from_slice(&light.ambient);
                values.extend_from_slice(&[x, y, z, light.range]);
                values.extend_from_slice(&[dx, dy, dz, light.falloff]);
                values.extend_from_slice(&[a, b, c, 0.0]);
                values.extend_from_slice(&[inner, outer, 0.0, 0.0]);
            }
            values.resize(8 * LIGHT * 4, 0.0);
            values
        },
        "size" => {
            const SMALLEST: usize = 155;
            const LARGEST: usize = 166;
            [render::POINT_SIZE, SMALLEST, LARGEST].map(|n| state.number(n)).into_iter().chain([height]).collect()
        },
        "size_by_distance" => {
            const SCALE: usize = 157;
            let [a, b, c] = [158, 159, 160].map(|n| state.number(n));
            vec![a, b, c, f32::from(u8::from(state.is_on(SCALE)))]
        },
        _ => Vec::new(),
    }
}

const VERSION: &str = "#version 330 core\n";

/// The end of a vertex shader: from Direct3D's `position` to OpenGL's
const TO_OPENGL: &str = concat!(
    "    gl_Position = vec4(position.x + shift.x * position.w, shift.y * position.w - position.y,\n",
    "        2.0 * position.z - position.w, position.w);\n",
);

/// The rest of a color that a formula for fog leaves at a distance, which is in `away`
fn fog_formula(formula: u8) -> &'static str {
    match formula {
        1 => "exp(-away * fog.z)",
        2 => "exp(-away * fog.z * away * fog.z)",
        _ => "(fog.y == fog.x ? (away < fog.y ? 1.0 : 0.0) : (fog.y - away) / (fog.y - fog.x))",
    }
}

/// Whether a pixel goes on, by its alpha
fn alpha_test(function: u8) -> String {
    let comparison = match function {
        1 => return "    discard;\n".into(),
        2 => "<",
        3 => "==",
        4 => "<=",
        5 => ">",
        6 => "!=",
        7 => ">=",
        _ => return String::new(),
    };
    // They're compared as they'd be stored
    format!(
        "    if (!(floor(clamp(result.a, 0.0, 1.0) * 255.0 + 0.5) {} alpha_reference.x)) discard;\n",
        comparison
    )
}

/// What a stage takes as one of its arguments
fn argument(n: usize, argument: u8, alpha: bool) -> String {
    let from = match argument & 15 {
        0 => "first".into(),
        TEXTURE => format!("texel{}", n),
        3 => "factor".into(),
        4 => "second".into(),
        5 => "aside".into(),
        6 => format!("constants[{}]", n),
        _ => "result".to_string(),
    };
    let value = match (alpha, argument & 0x20 != 0) {
        (true, _) => format!("{}.a", from),
        (false, true) => format!("{}.aaa", from),
        (false, false) => format!("{}.rgb", from),
    };
    if argument & 0x10 != 0 { format!("(1.0 - {})", value) } else { value }
}

/// What a stage does with its arguments
fn operation(n: usize, part: [u8; 4], alpha: bool) -> String {
    let [operation, a, b, c] = part;
    let [a_alpha, b_alpha] = [a, b].map(|x| argument(n, x, true));
    let [a, b, c] = [a, b, c].map(|x| argument(n, x, alpha));
    match operation {
        2 | 17 => a,
        3 => b,
        4 => format!("{} * {}", a, b),
        5 => format!("{} * {} * 2.0", a, b),
        6 => format!("{} * {} * 4.0", a, b),
        7 => format!("{} + {}", a, b),
        8 => format!("{} + {} - 0.5", a, b),
        9 => format!("({} + {} - 0.5) * 2.0", a, b),
        10 => format!("{} - {}", a, b),
        11 => format!("{0} + {1} - {0} * {1}", a, b),
        12 => format!("mix({}, {}, first.a)", b, a),
        13 => format!("mix({}, {}, texel{}.a)", b, a, n),
        14 => format!("mix({}, {}, factor.a)", b, a),
        15 => format!("{} + {} * (1.0 - texel{}.a)", a, b, n),
        16 => format!("mix({}, {}, result.a)", b, a),
        18 => format!("{} + {} * {}", a, a_alpha, b),
        19 => format!("{} * {} + {}", a, b, a_alpha),
        20 => format!("(1.0 - {}) * {} + {}", a_alpha, b, a),
        21 => format!("(1.0 - {}) * {} + {}", a, b, a_alpha),
        24 if alpha => format!("4.0 * ({} - 0.5) * ({} - 0.5)", a_alpha, b_alpha),
        24 => format!("vec3(4.0 * dot({} - 0.5, {} - 0.5))", a, b),
        25 => format!("{} + {} * {}", c, a, b),
        26 => format!("mix({}, {}, {})", b, a, c),
        _ if alpha => "result.a".into(),
        _ => "result.rgb".into(),
    }
}

/// Writes the program for Direct3D's settings. With `moved`, everything was moved left by two 256ths of a pixel and up
/// by one, which has to be taken out of texture coordinates again.
pub fn write_fixed(key: &Key, fixed: &Fixed, moved: bool) -> Text {
    let mut inputs = vec![("in_position".to_string(), usage::POSITION, 0)];
    let mut vertex = String::from(VERSION);
    let v = &mut vertex;
    v.push_str("in vec4 in_position;\nuniform vec4 shift;\n");
    let flat = if fixed.flat { "flat " } else { "" };
    let _ = writeln!(v, "{0}out vec4 pass_first;\n{0}out vec4 pass_second;", flat);
    let mut input = |v: &mut String, there: bool, kind: &str, name: &str, what: u8, index: u8| {
        if there {
            let _ = writeln!(v, "in {} {};", kind, name);
            inputs.push((name.into(), what, index));
        }
    };
    input(v, fixed.normal, "vec3", "in_normal", usage::NORMAL, 0);
    input(v, fixed.color, "vec4", "in_first", usage::COLOR, 0);
    input(v, fixed.shine, "vec4", "in_second", usage::COLOR, 1);
    input(v, fixed.size, "float", "in_size", usage::POINT_SIZE, 0);
    let mut coordinates: Vec<u32> =
        fixed.stages.iter().filter(|s| s.textured && s.coordinates < 8).map(|s| s.coordinates).collect();
    coordinates.sort_unstable();
    coordinates.dedup();
    for n in coordinates {
        input(v, true, "vec4", &format!("in_coordinates{}", n), usage::TEXTURE_COORDINATES, n as u8);
    }
    v.push_str(concat!(
        "uniform vec4 area;\nuniform mat4 transform;\nuniform mat4 to_camera;\nuniform mat4 normal_to_camera;\n",
        "uniform mat4 texture_matrices[8];\nuniform vec4 fog;\nuniform vec4 size;\nuniform vec4 size_by_distance;\n",
    ));
    for (n, _) in fixed.stages.iter().enumerate().filter(|(_, stage)| stage.textured) {
        let _ = writeln!(v, "out vec4 pass_coordinates{};", n);
    }
    let by_pixel = matches!(fixed.fog, Fog::ByPixel { .. });
    if by_pixel {
        v.push_str("out vec2 pass_depth;\n");
    } else if fixed.fog != Fog::Off {
        v.push_str("out float pass_fog;\n");
    }
    if let Some(lighting) = &fixed.lighting {
        write_lighting(v, lighting);
    }
    v.push_str("void main() {\n");
    if fixed.placed {
        v.push_str(concat!(
            "    float w = in_position.w == 0.0 ? 1.0 : 1.0 / in_position.w;\n",
            "    vec2 place = (in_position.xy - area.xy) * area.zw - 1.0;\n",
            "    vec4 position = vec4(place.x, -place.y, in_position.z, 1.0) * w;\n",
        ));
    } else {
        v.push_str("    vec4 position = transform * vec4(in_position.xyz, 1.0);\n");
    }
    let made = fixed.stages.iter().any(|stage| stage.coordinates > 7);
    let distances = matches!(fixed.fog, Fog::ByVertex { .. });
    let camera = !fixed.placed && (fixed.lighting.is_some() || made || distances || fixed.size);
    if camera {
        v.push_str("    vec3 seen = (to_camera * vec4(in_position.xyz, 1.0)).xyz;\n");
    } else {
        v.push_str("    vec3 seen = vec3(0.0);\n");
    }
    if fixed.lighting.is_some() || made {
        let normal = if fixed.normal { "in_normal" } else { "vec3(0.0)" };
        let _ = writeln!(v, "    vec3 normal = (normal_to_camera * vec4({}, 0.0)).xyz;", normal);
        if fixed.lighting.as_ref().map_or(false, |lighting| lighting.normalize) {
            v.push_str("    normal = dot(normal, normal) > 0.0 ? normalize(normal) : normal;\n");
        }
    }
    let _ = writeln!(v, "    vec4 first = {};", if fixed.color { "in_first" } else { "vec4(1.0)" });
    let _ = writeln!(v, "    vec4 second = {};", if fixed.shine { "in_second" } else { "vec4(0.0)" });
    if fixed.lighting.is_some() {
        v.push_str("    light(seen, normal, first, second);\n");
    }
    v.push_str("    pass_first = first;\n    pass_second = second;\n");
    for (n, stage) in fixed.stages.iter().enumerate().filter(|(_, stage)| stage.textured) {
        // With two numbers, the third one is what a matrix can move them with
        let from = match stage.coordinates >> 16 {
            1 => "vec4(normal, 1.0)".into(),
            2 => "vec4(seen, 1.0)".into(),
            3 => "vec4(reflect(normalize(seen), normal), 1.0)".into(),
            4 => concat!(
                "vec4(reflect(normalize(seen), normal).xy / max(2.0 * length(reflect(normalize(seen), normal)",
                " - vec3(0.0, 0.0, 1.0)), 0.000001) + 0.5, 0.0, 1.0)"
            )
            .into(),
            _ if stage.transform != 0 => format!("vec4(in_coordinates{}.xy, 1.0, 0.0)", stage.coordinates & 7),
            _ => format!("in_coordinates{}", stage.coordinates & 7),
        };
        let text = if stage.transform == 0 { from } else { format!("texture_matrices[{}] * {}", n, from) };
        let _ = writeln!(v, "    pass_coordinates{} = {};", n, text);
    }
    match fixed.fog {
        Fog::Off => (),
        Fog::Given => v.push_str("    pass_fog = second.a;\n"),
        Fog::ByVertex { formula, away } => {
            let _ = writeln!(v, "    float away = {};", if away { "length(seen)" } else { "abs(seen.z)" });
            let _ = writeln!(v, "    pass_fog = clamp({}, 0.0, 1.0);", fog_formula(formula));
        },
        Fog::ByPixel { .. } => v.push_str("    pass_depth = position.zw;\n"),
    }
    let _ = writeln!(v, "    float points = {};", if fixed.size { "in_size" } else { "size.x" });
    if !fixed.placed {
        v.push_str(concat!(
            "    if (size_by_distance.w != 0.0) {\n",
            "        float far = length((to_camera * vec4(in_position.xyz, 1.0)).xyz);\n",
            "        float scale = size_by_distance.x + size_by_distance.y * far + size_by_distance.z * far * far;\n",
            "        points *= size.w * inversesqrt(max(scale, 0.000001));\n",
            "    }\n",
        ));
    }
    v.push_str("    gl_PointSize = clamp(points, max(size.y, 1.0), max(size.z, 1.0));\n");
    v.push_str(TO_OPENGL);
    v.push_str("}\n");

    let mut pixel = String::from(VERSION);
    let p = &mut pixel;
    let _ = writeln!(p, "{0}in vec4 pass_first;\n{0}in vec4 pass_second;", flat);
    p.push_str(concat!(
        "out vec4 out_color;\nuniform vec4 factor;\nuniform vec4 constants[8];\nuniform vec4 fog;\n",
        "uniform vec4 fog_color;\nuniform vec4 alpha_reference;\n",
    ));
    for (n, _) in fixed.stages.iter().enumerate().filter(|(_, stage)| stage.textured) {
        let _ = writeln!(p, "in vec4 pass_coordinates{};\nuniform sampler2D texture{};", n, n);
    }
    if by_pixel {
        p.push_str("in vec2 pass_depth;\n");
    } else if fixed.fog != Fog::Off {
        p.push_str("in float pass_fog;\n");
    }
    p.push_str("void main() {\n    vec4 first = pass_first;\n    vec4 second = pass_second;\n");
    p.push_str("    vec4 result = first;\n    vec4 aside = vec4(0.0);\n");
    for (n, stage) in fixed.stages.iter().enumerate() {
        if stage.textured {
            let _ = writeln!(p, "    vec4 at{} = pass_coordinates{};", n, n);
            if moved {
                let _ = writeln!(p, "    at{0} -= (dFdx(at{0}) * 2.0 + dFdy(at{0})) / 256.0;", n);
            }
            const PROJECTED: u32 = 0x100;
            if stage.transform & PROJECTED != 0 {
                let last = ["w", "x", "y", "z", "w"][(stage.transform & 7).min(4) as usize];
                let _ = writeln!(p, "    at{0}.xy /= at{0}.{1};", n, last);
            }
            let _ = writeln!(p, "    vec4 texel{0} = texture(texture{0}, at{0}.xy);", n);
        } else {
            // A texture that isn't there is white
            let _ = writeln!(p, "    vec4 texel{} = vec4(1.0);", n);
        }
        let color = operation(n, stage.color, false);
        let alpha = if stage.alpha[0] <= 1 { "result.a".into() } else { operation(n, stage.alpha, true) };
        let target = if stage.aside { "aside" } else { "result" };
        let _ = writeln!(p, "    {} = clamp(vec4({}, {}), 0.0, 1.0);", target, color, alpha);
    }
    if fixed.adds_shine {
        p.push_str("    result.rgb = min(result.rgb + second.rgb, vec3(1.0));\n");
    }
    p.push_str(&alpha_test(key.alpha_test));
    match fixed.fog {
        Fog::Off => (),
        Fog::Given | Fog::ByVertex { .. } => {
            p.push_str("    result.rgb = mix(fog_color.rgb, result.rgb, clamp(pass_fog, 0.0, 1.0));\n");
        },
        Fog::ByPixel { formula, depth } => {
            let away = if depth { "pass_depth.x / pass_depth.y" } else { "pass_depth.y" };
            let _ = writeln!(p, "    float away = {};", away);
            let formula = fog_formula(formula);
            let _ = writeln!(p, "    result.rgb = mix(fog_color.rgb, result.rgb, clamp({}, 0.0, 1.0));", formula);
        },
    }
    p.push_str("    out_color = result;\n}\n");
    Text { vertex, pixel, inputs }
}

/// Direct3D's lights, as a function that changes a vertex's colors
fn write_lighting(text: &mut String, lighting: &Lighting) {
    text.push_str("uniform vec4 material[5];\nuniform vec4 ambient;\n");
    let _ = writeln!(text, "uniform vec4 lights[{}];", 8 * LIGHT);
    text.push_str("void light(vec3 seen, vec3 normal, inout vec4 first, inout vec4 second) {\n");
    for (n, name) in ["own_diffuse", "own_shine", "own_ambient", "own_emissive"].into_iter().enumerate() {
        let from = match lighting.sources[n] {
            1 => "first".into(),
            2 => "second".into(),
            _ => format!("material[{}]", n),
        };
        let _ = writeln!(text, "    vec4 {} = {};", name, from);
    }
    text.push_str("    vec3 all_ambient = ambient.rgb;\n    vec3 diffuse = vec3(0.0);\n    vec3 shine = vec3(0.0);\n");
    let viewer = if lighting.local { "-normalize(seen)" } else { "vec3(0.0, 0.0, -1.0)" };
    let _ = writeln!(text, "    vec3 viewer = {};", viewer);
    for (n, kind) in lighting.lights.iter().enumerate() {
        let at = |place: usize| format!("lights[{}]", n * LIGHT + place);
        text.push_str("    {\n        float amount = 1.0;\n");
        if *kind == 3 {
            let _ = writeln!(text, "        vec3 towards = -{}.xyz;", at(4));
        } else {
            let _ = writeln!(text, "        vec3 towards = {}.xyz - seen;", at(3));
            text.push_str("        float far = length(towards);\n        towards /= max(far, 0.000001);\n");
            let _ = writeln!(
                text,
                "        amount = far > {}.w ? 0.0 : 1.0 / max({1}.x + {1}.y * far + {1}.z * far * far, 0.000001);",
                at(3),
                at(5)
            );
        }
        if *kind == 2 {
            let _ = writeln!(text, "        float inside = dot(-towards, {}.xyz);", at(4));
            let _ = writeln!(
                text,
                "        amount *= inside > {0}.x ? 1.0 : inside <= {0}.y ? 0.0
            : pow((inside - {0}.y) / ({0}.x - {0}.y), {1}.w);",
                at(6),
                at(4)
            );
        }
        let _ = writeln!(text, "        all_ambient += {}.rgb * amount;", at(2));
        text.push_str("        float facing = dot(normal, towards);\n        if (facing > 0.0) {\n");
        let _ = writeln!(text, "            diffuse += {}.rgb * facing * amount;", at(0));
        if lighting.shine {
            text.push_str("            float halfway = dot(normal, normalize(towards + viewer));\n");
            let _ = writeln!(
                text,
                "            if (halfway > 0.0) shine += {}.rgb * pow(halfway, material[4].x) * amount;",
                at(1)
            );
        }
        text.push_str("        }\n    }\n");
    }
    text.push_str(concat!(
        "    vec3 color = own_emissive.rgb + own_ambient.rgb * all_ambient + own_diffuse.rgb * diffuse;\n",
        "    first = clamp(vec4(color, own_diffuse.a), 0.0, 1.0);\n",
        "    second = vec4(clamp(own_shine.rgb * shine, 0.0, 1.0), second.a);\n}\n",
    ));
}

/// Functions that give something else in Direct3D's shaders than in OpenGL when they get a number they aren't meant
/// for. Games were made for the former. (`T` becomes each of the types that they take.)
const FUNCTIONS: &[(&str, &str, &str)] = &[
    ("sqrt", "float x", "sqrt(abs(x))"),
    ("inversesqrt", "float x", "x == 0.0 ? 3.4e38 : inversesqrt(abs(x))"),
    ("log", "float x", "x == 0.0 ? -3.4e38 : log(abs(x))"),
    ("log2", "float x", "x == 0.0 ? -3.4e38 : log2(abs(x))"),
    ("asin", "float x", "asin(clamp(x, -1.0, 1.0))"),
    ("acos", "float x", "acos(clamp(x, -1.0, 1.0))"),
    ("pow", "float x, float y", "x == 0.0 ? (y == 0.0 ? 1.0 : y > 0.0 ? 0.0 : 3.4e38) : pow(abs(x), y)"),
];

/// Writes the functions for a shader that uses them
fn write_functions(text: &mut String, used: &[&str]) {
    for (name, arguments, body) in FUNCTIONS.iter().filter(|function| used.contains(&function.0)) {
        let _ = writeln!(text, "float gm8p_{}({}) {{ return {}; }}", name, arguments, body);
        for size in 2..=4 {
            let arguments = arguments.replace("float", &format!("vec{}", size));
            let parts = ["x", "y", "z", "w"][..size].iter().map(|part| {
                let second = if arguments.contains(',') { format!(", y.{}", part) } else { String::new() };
                format!("gm8p_{}(x.{}{})", name, part, second)
            });
            let parts = parts.collect::<Vec<_>>().join(", ");
            let _ = writeln!(text, "vec{} gm8p_{}({}) {{ return vec{}({}); }}", size, name, arguments, size, parts);
        }
    }
    if used.contains(&"normalize") {
        text.push_str("float gm8p_normalize(float x) { return sign(x); }\n");
        for size in 2..=4 {
            let _ = writeln!(
                text,
                "vec{0} gm8p_normalize(vec{0} x) {{ float s = dot(x, x); return s == 0.0 ? x : x * inversesqrt(s); }}",
                size
            );
        }
    }
}

/// What the uniforms of a shader are called, so that the two shaders don't share them
pub fn uniform_name(name: &str, pixel: bool) -> String {
    format!("gm8p_{}_{}", if pixel { "pixel" } else { "vertex" }, name)
}

/// One of a game's own shaders with everything spelt as it has to be. With `exact`, it uses the functions above.
fn respell_shader(shader: &Original, exact: bool, change: impl Fn(&str) -> Option<String>) -> String {
    let mut text = String::with_capacity(shader.text.len() + 2048);
    for line in lines(&shader.text) {
        text.push_str(line);
        text.push('\n');
    }
    let words = code_words_of(&text);
    let mut out = String::new();
    if exact {
        let used: Vec<_> = words.iter().map(|word| word.as_str()).collect();
        write_functions(&mut out, &used);
    }
    out.push_str("#line 1\n");
    out.push_str(&respell(&text, |word, member| {
        if member {
            return None
        }
        if shader.uniforms.iter().any(|uniform| uniform.name == word) {
            return Some(uniform_name(word, shader.pixel))
        }
        if exact && (word == "normalize" || FUNCTIONS.iter().any(|function| function.0 == word)) {
            return Some(format!("gm8p_{}", word))
        }
        if word == "main" { Some("gm8p_main".into()) } else { change(word) }
    }));
    out
}

fn code_words_of(text: &str) -> std::collections::HashSet<String> {
    text.lines().flat_map(code_words).map(String::from).collect()
}

/// The type that a shader declares an attribute with
fn attribute_type<'a>(shader: &'a Original, name: &str) -> &'a str {
    for line in shader.text.lines() {
        let words = code_words(line);
        let Some(start) = words.iter().position(|&word| word == "attribute") else { continue };
        let words = &words[start + 1..];
        let words = if matches!(words.first(), Some(&("lowp" | "mediump" | "highp"))) { &words[1..] } else { words };
        if words.len() > 1 && words[1..].contains(&name) {
            return words[0]
        }
    }
    "vec4"
}

/// Writes the program for a game's own shaders. `exact` is off if it doesn't work otherwise.
pub fn write_shaders(key: &Key, vertex: &Original, pixel: &Original, exact: bool) -> Text {
    let mut inputs = Vec::new();
    let mut text = String::from(VERSION);
    text.push_str("uniform vec4 shift;\nuniform vec4 size;\n");
    let mut start = String::new();
    for (n, (name, what, index)) in vertex.inputs.iter().enumerate() {
        let _ = writeln!(text, "in vec4 gm8p_input{};", n);
        // (The attribute itself is a plain variable, whatever its name is now)
        let kind = attribute_type(vertex, name);
        let _ = writeln!(start, "    {} = {}(gm8p_input{});", respell(name, |_, _| None), kind, n);
        inputs.push((format!("gm8p_input{}", n), *what, *index));
    }
    text.push_str(&respell_shader(vertex, exact, |word| match word {
        "attribute" => Some(String::new()),
        "varying" => Some("out".into()),
        _ => None,
    }));
    text.push_str("\nvoid main() {\n");
    text.push_str(&start);
    text.push_str("    gl_PointSize = clamp(size.x, max(size.y, 1.0), max(size.z, 1.0));\n");
    text.push_str("    gm8p_main();\n    vec4 position = gl_Position;\n");
    text.push_str(TO_OPENGL);
    text.push_str("}\n");
    let vertex = text;

    let mut text = String::from(VERSION);
    text.push_str("out vec4 gm8p_out;\nuniform vec4 alpha_reference;\n");
    text.push_str("vec4 gm8p_color[4] = vec4[4](vec4(0.0), vec4(0.0), vec4(0.0), vec4(0.0));\n");
    text.push_str(&respell_shader(pixel, exact, |word| match word {
        "varying" => Some("in".into()),
        "gl_FragColor" => Some("gm8p_color[0]".into()),
        "gl_FragData" => Some("gm8p_color".into()),
        _ => None,
    }));
    text.push_str("\nvoid main() {\n    gm8p_main();\n    vec4 result = gm8p_color[0];\n");
    text.push_str(&alpha_test(key.alpha_test));
    text.push_str("    gm8p_out = result;\n}\n");
    Text { vertex, pixel: text, inputs }
}

#[cfg(test)]
mod tests {
    use super::*;
    use minipc::graphics::{element, Element, Uniform};

    fn sprite_state() -> State {
        let mut state = State::new();
        let at = |offset, kind, usage| Element { stream: 0, offset, kind, usage, index: 0 };
        state.layout = vec![
            at(0, element::FLOAT3, usage::POSITION),
            at(12, element::COLOR, usage::COLOR),
            at(16, element::FLOAT2, usage::TEXTURE_COORDINATES),
        ];
        state.render[render::LIGHTING] = 0;
        state.stages[0][stage::COLOR_ARGUMENT_2] = 0;
        state.stages[0][stage::ALPHA_OPERATION] = 4;
        state.stages[0][stage::ALPHA_ARGUMENT_2] = 0;
        state.textures[0] = Some(5);
        state
    }

    fn fixed_text(state: &State) -> Text {
        let key = Key::new(state).unwrap();
        let Way::Fixed(fixed) = &key.way else { panic!() };
        write_fixed(&key, fixed, false)
    }

    #[test]
    fn sprites_multiply_the_texture_and_the_color() {
        let text = fixed_text(&sprite_state());
        assert!(text.pixel.contains("result = clamp(vec4(texel0.rgb * first.rgb, texel0.a * first.a), 0.0, 1.0);"));
        assert!(!text.pixel.contains("discard"));
        assert_eq!(text.inputs.len(), 3);
    }

    #[test]
    fn unused_settings_make_no_difference() {
        let mut state = sprite_state();
        let key = Key::new(&state);
        state.stages[0][stage::COLOR_ARGUMENT_0] = 3;
        state.stages[3][stage::COLOR_ARGUMENT_1] = 3;
        state.render[render::ALPHA_REFERENCE] = 7;
        assert_eq!(Key::new(&state), key);
        state.render[render::ALPHA_TEST] = 1;
        assert_eq!(Key::new(&state), key);
        state.render[render::ALPHA_FUNCTION] = 5;
        assert_ne!(Key::new(&state), key);
        assert!(fixed_text(&state).pixel.contains("> alpha_reference.x)) discard;"));
    }

    #[test]
    fn normals_are_turned_back_and_forth() {
        let turn = [0.0, 1.0, 0.0, 0.0, -1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 5.0, 6.0, 7.0, 1.0];
        let result = normal_matrix(&turn);
        assert_eq!(result[..3], turn[..3]);
        assert_eq!(result[4..7], turn[4..7]);
        assert_eq!(result[12..], [0.0, 0.0, 0.0, 1.0]);
    }

    #[test]
    fn shaders_are_respelt() {
        let uniform = |name: &str, sampler| Uniform { name: name.into(), elements: None, sampler, register: 0 };
        let vertex = Original {
            pixel: false,
            text: "attribute vec3 in_Position; // unused in this shader.\nattribute vec4 in_Colour;\nuniform float x;\n\
                   varying vec2 v_at;\nvoid main() {\nin_Colour = vec4(1.0);\n\
                   gl_Position = vec4(in_Position.x, x, sqrt(1.0), 1.0); v_at = in_Position.xy;\n}\n"
                .into(),
            uniforms: vec![uniform("x", false)],
            inputs: vec![("in_Position".into(), usage::POSITION, 0), ("in_Colour".into(), usage::COLOR, 0)],
        };
        let pixel = Original {
            pixel: true,
            text: "precision mediump float;\nvarying vec2 v_at;\nuniform sampler2D sample;\nvoid main() {\n\
                   gl_FragColor = texture2D(sample, v_at);\n}\n"
                .into(),
            uniforms: vec![uniform("sample", true)],
            inputs: Vec::new(),
        };
        let text = write_shaders(&Key::usual(1, 2), &vertex, &pixel, true);
        assert!(text.vertex.contains("in vec4 gm8p_input0;"));
        assert!(text.vertex.contains("in_Position = vec3(gm8p_input0);"));
        assert!(text.vertex.contains("in_Colour = vec4(gm8p_input1);"));
        assert!(!text.vertex.contains("attribute"));
        assert!(text.vertex.contains("vec4(in_Position.x, gm8p_vertex_x, gm8p_sqrt(1.0), 1.0)"), "{}", text.vertex);
        assert!(text.vertex.contains("float gm8p_sqrt(float x) { return sqrt(abs(x)); }"));
        assert!(text.pixel.contains("gm8p_color[0] = texture(gm8p_pixel_sample, v_at);"), "{}", text.pixel);
        assert!(!text.pixel.contains("gm8p_sqrt"));
    }
}
