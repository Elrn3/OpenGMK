//! Development tool: translates compiled Direct3D 9 shaders (see render/d3d9_shader.rs) and has OpenGL compile them,
//! each one by itself and each vertex shader with each pixel shader.
//!
//!     cargo run --release --example shaders -- [--print] FILE...

use gm8emulator::render::{
    atlas::AtlasBuilder,
    d3d9_shader::{pixel_glsl, vertex_glsl, Shader, Stage},
    Renderer, RendererOptions,
};
use std::rc::Rc;

fn main() {
    let mut files: Vec<String> = std::env::args().skip(1).collect();
    let print = files.first().map_or(false, |f| f == "--print");
    if print {
        files.remove(0);
    }

    let connection = ramen::connection::Connection::new().expect("no connection");
    let window = connection
        .builder()
        .class_name("shaders")
        .visible(false)
        .size((64, 64))
        .title("shaders".to_string())
        .build()
        .expect("no window");
    let options = RendererOptions { size: (64, 64), vsync: false, ..Default::default() };
    let mut renderer =
        Renderer::new((), &connection, &options, &window, (0.0, 0.0, 0.0).into()).expect("no renderer");
    renderer.push_atlases(AtlasBuilder::new(1024)).expect("no textures");
    renderer.direct3d().start().expect("GameMaker 8.2's own program doesn't compile");

    let mut shaders = Vec::new();
    let mut wrong = 0;
    for (number, file) in files.iter().enumerate() {
        let bytes = std::fs::read(file).expect("can't read the file");
        let name = file.rsplit(['/', '\\']).next().unwrap_or(file);
        let shader = match Shader::parse(&bytes) {
            Ok(shader) => shader,
            Err(e) => {
                println!("{}: {}", name, e);
                wrong += 1;
                continue
            },
        };
        let glsl = match shader.stage {
            Stage::Vertex => vertex_glsl(&shader, None),
            Stage::Pixel => pixel_glsl(&shader),
        };
        match glsl {
            Ok(glsl) if print => println!("// {}\n{}", name, glsl),
            Ok(_) => (),
            Err(e) => {
                println!("{}: {}", name, e);
                wrong += 1;
                continue
            },
        }
        shaders.push((number, name.to_string(), Rc::new(shader)));
    }

    let of = |stage: Stage| {
        let mut found: Vec<_> = shaders.iter().filter(|s| s.2.stage == stage).map(Some).collect();
        found.push(None);
        found
    };
    let mut programs = 0;
    for vertex in of(Stage::Vertex) {
        for pixel in of(Stage::Pixel) {
            let part = |s: Option<&(usize, String, Rc<Shader>)>| s.map(|s| (s.0, s.2.clone()));
            renderer.direct3d().set_shader(Stage::Vertex, part(vertex));
            renderer.direct3d().set_shader(Stage::Pixel, part(pixel));
            renderer.draw_rectangle(0.0, 0.0, 32.0, 32.0, 0xFFFFFF, 1.0);
            renderer.flush_queue();
            programs += 1;
            if !renderer.direct3d().shaders_work() {
                let name = |s: Option<&(usize, String, Rc<Shader>)>| s.map_or("-", |s| &s.1).to_string();
                println!("not working: {} with {}", name(vertex), name(pixel));
                wrong += 1;
            }
        }
    }
    println!("{} shaders, {} programs, {} wrong", shaders.len(), programs, wrong);
    std::process::exit((wrong > 0) as i32);
}
