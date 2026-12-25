//! GameMaker: Studio's shaders, translated for OpenGMK's renderer.
//!
//! A game's shaders come as GLSL ES 1.00, with GameMaker: Studio's own declarations (gm_Matrices, gm_BaseTexture and
//! so on) at the top. OpenGMK's renderer uses GLSL 3.30, or GLSL ES 3.00 on Android (render/opengl.rs changes the
//! version line), so this respells what the two versions spell differently and feeds the shader what it expects
//! from OpenGMK's vertices:
//! - in_Position, in_Colour and in_Normal are OpenGMK's own vertex attributes, bound to the same places
//! - in_TextureCoord is worked out from OpenGMK's coordinate on the sprite and where the sprite is on its atlas
//! - gm_Matrices is filled from OpenGMK's matrices
//! - lowp and mediump become highp, so phones compute as Windows does
//!
//! Textures are the right way up for shaders written for Windows: OpenGMK keeps an image's top row first, as
//! Direct3D does, so texture coordinates and gl_FragCoord both start at the top.

/// Words that are names in GLSL ES 1.00 but are reserved in GLSL 3.30, so a shader may have used them as names
const RESERVED: &[&str] = &[
    "texture",
    "flat",
    "smooth",
    "layout",
    "centroid",
    "noperspective",
    "sample",
    "patch",
    "subroutine",
    "uint",
    "uvec2",
    "uvec3",
    "uvec4",
    "isampler2D",
    "usampler2D",
];

/// A shader's sources, ready for the renderer
pub struct Translated {
    pub vertex: String,
    pub fragment: String,
}

/// Translates a shader's GLSL ES 1.00 vertex and fragment sources to GLSL 3.30
pub fn translate(vertex: &str, fragment: &str) -> Translated {
    // The vertex shader: in_TextureCoord and gm_Matrices become plain variables that main() fills in
    let mut has_coord = false;
    let mut has_matrices = false;
    let mut body = String::with_capacity(vertex.len() + 2048);
    for line in lines(vertex) {
        let words = code_words(line);
        if words.first() == Some(&"attribute") && words.contains(&"in_TextureCoord") {
            has_coord = true;
            body.push_str(line.trim_start().trim_start_matches("attribute"));
        } else if words.first() == Some(&"uniform") && words.contains(&"gm_Matrices") {
            has_matrices = true;
            body.push_str(line.trim_start().trim_start_matches("uniform"));
        } else {
            body.push_str(line);
        }
        body.push('\n');
    }
    let body = respell(&body, |word, _| match word {
        "attribute" => Some("in".into()),
        "varying" => Some("out".into()),
        "main" => Some("gm8p_main".into()),
        _ => None,
    });
    let mut vertex = String::from(concat!(
        "#version 330 core\n",
        "// IWannaOpen: what OpenGMK's renderer gives the shader (see gms/shaders.rs)\n",
        "layout(std140) uniform RenderState { mat4 model; mat4 viewproj; } gm8p_state;\n",
        "in vec2 gm8p_tex_coord;\n",
        "in vec4 gm8p_atlas_xywh;\n",
        "uniform sampler2D gm_BaseTexture;\n",
        "#line 1\n",
    ));
    vertex.push_str(&body);
    vertex.push_str("\nvoid main() {\n");
    if has_matrices {
        // View and projection are only kept together in OpenGMK
        vertex.push_str(concat!(
            "    gm_Matrices[0] = mat4(1.0);\n",
            "    gm_Matrices[1] = gm8p_state.viewproj;\n",
            "    gm_Matrices[2] = gm8p_state.model;\n",
            "    gm_Matrices[3] = gm8p_state.model;\n",
            "    gm_Matrices[4] = gm8p_state.viewproj * gm8p_state.model;\n",
        ));
    }
    if has_coord {
        // OpenGMK's coordinate is on the sprite (0 to 1), and missing when nothing is textured, which draws OpenGMK's
        // white pixel
        vertex.push_str(concat!(
            "    vec2 gm8p_coord = any(isnan(gm8p_tex_coord)) ? vec2(0.5) / gm8p_atlas_xywh.zw : gm8p_tex_coord;\n",
            "    in_TextureCoord = (gm8p_atlas_xywh.xy + gm8p_coord * gm8p_atlas_xywh.zw)",
            " / vec2(textureSize(gm_BaseTexture, 0));\n",
        ));
    }
    vertex.push_str("    gm8p_main();\n    gl_PointSize = 1.0;\n}\n");

    // The fragment shader
    let mut body = String::with_capacity(fragment.len());
    for line in lines(fragment) {
        body.push_str(line);
        body.push('\n');
    }
    let body = respell(&body, |word, _| match word {
        "varying" => Some("in".into()),
        "gl_FragColor" => Some("gm8p_FragColor".into()),
        _ => None,
    });
    let mut fragment = String::from("#version 330 core\nout vec4 gm8p_FragColor;\n#line 1\n");
    fragment.push_str(&body);

    Translated { vertex, fragment }
}

/// The source's lines, without the ones GLSL 3.30 doesn't take: a version line, and extensions that are built in
pub fn lines(source: &str) -> impl Iterator<Item = &str> {
    source.lines().map(|line| line.trim_end_matches('\r')).filter(|line| {
        let line = line.trim_start();
        !(line.starts_with("#version") || (line.starts_with("#extension") && line.contains("GL_OES_standard_derivatives")))
    })
}

/// A line's words, leaving out a comment at the end
pub fn code_words(line: &str) -> Vec<&str> {
    let code = line.split("//").next().unwrap_or("");
    code.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).filter(|w| !w.is_empty()).collect()
}

/// Changes words (names and keywords) in GLSL source: those `change` gives a new spelling for, the texture functions
/// that are spelt differently in GLSL 3.30, and names that GLSL 3.30 reserves. `change` is also told whether a word is
/// a part of something: the x in `position.x`.
pub fn respell(source: &str, change: impl Fn(&str, bool) -> Option<String>) -> String {
    let mut out = String::with_capacity(source.len() + 256);
    let bytes = source.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &source[start..i];
            // A word straight after a digit is part of a number (1.0e5, 0x1F)
            let in_number = start > 0 && bytes[start - 1].is_ascii_digit();
            // (A comment can end with a dot in the line before)
            let member = source[..start].trim_end_matches([' ', '\t']).ends_with('.');
            let new = if in_number {
                None
            } else {
                change(word, member).or_else(|| match word {
                    // Everything runs at full precision, as on Windows (Direct3D has no lower precisions). GameMaker:
                    // Studio's header asks for mediump, which phone GPUs honour with 16-bit floats: too coarse to step
                    // one texel across a large atlas, so a blur that steps texel by texel samples the same place
                    // over and over. Desktop OpenGL ignores precisions, so this changes nothing there.
                    "lowp" | "mediump" => Some("highp".into()),
                    "texture2D" | "textureCube" => Some("texture".into()),
                    "texture2DLod" | "textureCubeLod" => Some("textureLod".into()),
                    "texture2DProj" => Some("textureProj".into()),
                    "texture2DProjLod" => Some("textureProjLod".into()),
                    _ if RESERVED.contains(&word) => Some(format!("gm8p_{}", word)),
                    _ => None,
                })
            };
            out.push_str(new.as_deref().unwrap_or(word));
        } else {
            let start = i;
            i += 1;
            // Keep multi-byte characters (in comments) whole
            while i < bytes.len() && !source.is_char_boundary(i) {
                i += 1;
            }
            out.push_str(&source[start..i]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_a_passthrough_shader() {
        let vertex = "#define MATRIX_WORLD_VIEW_PROJECTION 4\nuniform mat4 gm_Matrices[5];\n\
            attribute vec3 in_Position;\nattribute vec4 in_Colour;\nattribute vec2 in_TextureCoord; // (u,v)\n\
            varying vec2 v_vTexcoord;\nvarying vec4 v_vColour;\nvoid main()\n{\n\
            gl_Position = gm_Matrices[MATRIX_WORLD_VIEW_PROJECTION] * vec4(in_Position, 1.0);\n\
            v_vColour = in_Colour;\nv_vTexcoord = in_TextureCoord;\n}\n";
        let fragment = "precision mediump float;\nuniform sampler2D gm_BaseTexture;\nuniform sampler2D texture;\n\
            varying vec2 v_vTexcoord;\nvarying vec4 v_vColour;\nvoid main()\n{\n\
            gl_FragColor = v_vColour * texture2D(gm_BaseTexture, v_vTexcoord) * texture2D(texture, v_vTexcoord);\n}\n";
        let t = translate(vertex, fragment);
        assert!(t.vertex.starts_with("#version 330 core\n"));
        assert!(t.vertex.contains("\n mat4 gm_Matrices[5];"));
        assert!(t.vertex.contains("\nin vec3 in_Position;"));
        assert!(t.vertex.contains("\n vec2 in_TextureCoord; // (u,v)"));
        assert!(t.vertex.contains("\nout vec2 v_vTexcoord;"));
        assert!(t.vertex.contains("void gm8p_main()"));
        assert!(t.vertex.contains("gm_Matrices[4] = gm8p_state.viewproj * gm8p_state.model;"));
        assert!(t.vertex.contains("in_TextureCoord = (gm8p_atlas_xywh.xy"));
        assert!(t.fragment.contains("\nin vec2 v_vTexcoord;"));
        assert!(t.fragment.contains("\nprecision highp float;"));
        assert!(t.fragment.contains("uniform sampler2D gm8p_texture;"));
        assert!(t.fragment.contains(
            "gm8p_FragColor = v_vColour * texture(gm_BaseTexture, v_vTexcoord) * texture(gm8p_texture, v_vTexcoord);"
        ));
        assert!(!t.fragment.contains("texture2D"));
    }

    #[test]
    fn leaves_numbers_and_other_words_alone() {
        let out = respell("float x = 1.0e5 + 0x1F; vec2 texture2DCoord; // é texture", |_, _| None);
        assert_eq!(out, "float x = 1.0e5 + 0x1F; vec2 texture2DCoord; // é gm8p_texture");
    }
}
