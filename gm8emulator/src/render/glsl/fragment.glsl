#version 330 core
#ifndef GM82 // IWannaOpen: games made with GameMaker 8.2 have this in direct3d.glsl

struct Light {
    vec4 pos; // padded vec3
    vec4 colour; // padded vec3
    bool enabled;
    bool is_point;
    float range;
};

layout(std140) uniform RenderState {
    // vertex shader
    mat4 model;
    mat4 viewproj;
    Light lights[8];
    vec4 ambient_colour; // padded vec3
    bool lighting_enabled;
    bool gouraud_shading;
    bool colour_blending;
    // frag shader
    bool repeat;
    bool lerp; // only used if repeat is on
    bool alpha_test;
    bool fog_enabled;
    float fog_begin;
    float fog_end;
    vec4 fog_colour; // padded vec3
};
#ifdef PLAIN
// IWannaOpen: what most 2D drawing doesn't need. It goes faster on phones without the code for it.
#define repeat false
#define fog_enabled false
#define alpha_test false
#endif
#endif

uniform sampler2D tex; // can't put this in the state because it's opaque
uniform bool studio; // IWannaOpen: GameMaker: Studio's way of drawing. Never changes, so it isn't in the state either

in vec2 frag_tex_coord;
in vec4 frag_atlas_xywh;
in vec4 frag_blend;
#ifndef PLAIN
flat in vec4 frag_blend_flat;
#endif
in float fog_z;
#ifdef GM82
in vec3 frag_specular;
#endif

out vec4 out_colour;

void main() {
    vec2 tex_coord = frag_tex_coord;
#ifdef GM82
    // A point drawn as a sprite is as big as its texture
    if (drawing_sprite_points) {
        tex_coord = vec2(gl_PointCoord.x, 1.0 - gl_PointCoord.y);
    }
#endif
    vec2 tex_size = vec2(textureSize(tex, 0));
    vec2 sprite_coord;
    vec4 tex_col;
    // get colour from texture
    // keep in mind: the center of a pixel is where its colour is in full; we get the top-left as input
    sprite_coord = tex_coord * frag_atlas_xywh.zw;
    if (studio) {
        // IWannaOpen: everything was moved by 256ths of a pixel (STUDIO_NUDGE in opengl.rs). Take that out.
        vec2 step_x = dFdx(sprite_coord);
        vec2 step_y = dFdy(sprite_coord);
        sprite_coord -= (step_x * 2.0 + step_y) / 256.0;
        if (!lerp) {
            // The middle of a pixel can be right between two texels, where the graphics card's last bit decides.
            // With a whole number of pixels per texel or texels per pixel there's nothing to round (for the usual
            // sizes, 16 or 32), and it's the right or lower one. Otherwise it's mostly the left or upper one with
            // Direct3D (gmsref's draw8).
            vec2 texels = max(abs(step_x) + abs(step_y), vec2(0.000001));
            vec2 rate = max(texels, 1.0 / texels);
            vec2 whole = step(abs(rate - floor(rate + 0.5)), vec2(0.001));
            sprite_coord += (whole * 2.0 - 1.0) / 512.0;
        }
    }
    if (repeat) {
        // get coordinate on sprite but wrapped around (note that fract(x) is equivalent to mod(x, 1.0) and is always positive)
        sprite_coord = studio ? mod(sprite_coord, frag_atlas_xywh.zw) : fract(tex_coord) * frag_atlas_xywh.zw;
        if (lerp && sprite_coord == clamp(sprite_coord, vec2(0.5), frag_atlas_xywh.zw - 0.5)) {
            // IWannaOpen: the graphics card can do the same, as long as all four pixels are in the sprite
            tex_col = texture(tex, (frag_atlas_xywh.xy + sprite_coord) / tex_size);
        } else if (lerp) {
            // get the exact colour of each of the four pixels this coordinate is near, and mix them
            vec2 floor_coord = floor(sprite_coord - 0.5);

            vec2 topleft = (frag_atlas_xywh.xy + mod(floor_coord + 0.5, frag_atlas_xywh.zw)) / tex_size;
            vec2 botright = (frag_atlas_xywh.xy + mod(floor_coord + 1.5, frag_atlas_xywh.zw)) / tex_size;

            vec4 sampleTL = texture(tex, topleft);
            vec4 sampleTR = texture(tex, vec2(botright.x,topleft.y));
            vec4 sampleBL = texture(tex, vec2(topleft.x,botright.y));
            vec4 sampleBR = texture(tex, botright);

            vec2 factor = fract(sprite_coord + 0.5);
            vec4 mix_top = mix(sampleTL, sampleTR, factor.x);
            vec4 mix_bot = mix(sampleBL, sampleBR, factor.x);
            tex_col = mix(mix_top, mix_bot, factor.y);
        } else {
            // we've already done the wrapping, so clamp to center of edge pixels
            sprite_coord = clamp(sprite_coord, vec2(0.5), frag_atlas_xywh.zw - 0.5);
            tex_col = texture(tex, (frag_atlas_xywh.xy + sprite_coord) / tex_size);
        }
    } else {
        // clamp to center of edge pixels
        sprite_coord = clamp(sprite_coord, vec2(0.5), frag_atlas_xywh.zw - 0.5);
        tex_col = texture(tex, (frag_atlas_xywh.xy + sprite_coord) / tex_size);
    }
    vec4 colour = tex_col * frag_blend;
#ifndef PLAIN
    colour *= frag_blend_flat;
#ifdef GM82
    colour.rgb = gm8p_fogged(min(colour.rgb + frag_specular, vec3(1.0)), fog_z);
    if (!gm8p_passes(colour.a)) {
        discard;
    }
#else
    // apply fog
    if (fog_enabled) {
        float f = clamp((fog_end - fog_z) / (fog_end - fog_begin), 0.0, 1.0);
        colour.rgb = mix(fog_colour.rgb, colour.rgb, f);
    }
    // alpha test
    if (alpha_test && colour.a <= 0.0) {
        // discarding is bad for performance but blend modes make this a necessity
        discard;
    }
#endif
#endif
    out_colour = colour;
}
