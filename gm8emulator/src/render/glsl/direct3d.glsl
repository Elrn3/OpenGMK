// IWannaOpen: what all shaders have in common when a game has GameMaker 8.2's Direct3D extensions: vertex.glsl and
// fragment.glsl (which then have GM82 defined), and the game's own shaders translated by d3d9_shader.rs.

struct Light {
    vec4 pos; // padded vec3
    vec4 colour; // padded vec3
    bool enabled;
    bool is_point;
    float range;
};

// GameMaker's own state: the same as in vertex.glsl and fragment.glsl
layout(std140) uniform RenderState {
    mat4 model;
    mat4 viewproj;
    Light lights[8];
    vec4 ambient_colour; // padded vec3
    bool lighting_enabled;
    bool gouraud_shading;
    bool colour_blending;
    bool repeat;
    bool lerp; // only used if repeat is on
    bool alpha_test;
    bool fog_enabled;
    float fog_begin;
    float fog_end;
    vec4 fog_colour; // padded vec3
};

// More about a light, if it comes from the extension
struct ExtraLight {
    vec4 direction; // and its kind: 0 for GameMaker's own lights, 1 for points, 2 for spotlights and 3 for suns
    vec4 specular;
    vec4 attenuation; // by distance to the power of 0, 1 and 2; then a spotlight's falloff
    vec4 cone; // cosines of half a spotlight's inner and outer angles
};

// What the extensions add (see direct3d.rs)
layout(std140) uniform Direct3d {
    mat4 view;
    vec4 clip_fix; // half a pixel right and down, then what depths are multiplied by and what's added to them
    vec4 point_size; // the size, the smallest and biggest one, and the viewport's height
    vec4 point_scale; // by distance to the power of 0, 1 and 2; and whether sizes depend on the distance
    ExtraLight extra_lights[8];
    float specular_power;
    bool specular_enabled;
    int fog_mode; // 1: by depth, 2: worked out for each vertex, 3: by distance ("w")
    bool range_fog;
    int alpha_function; // D3DCMPFUNC, or 0 for GameMaker's own test
    float alpha_reference;
    int texture_mode; // D3DTSS_TEXCOORDINDEX
    int bgra_inputs; // vertex values that have red and blue swapped, as bits
    bool drawing_sprite_points;
};

// Shaders' registers: float4, int4 and bool ones
layout(std140) uniform VertexRegisters {
    vec4 vf[256];
    ivec4 vi[16];
    ivec4 vb[16];
};
layout(std140) uniform PixelRegisters {
    vec4 pf[224];
    ivec4 pi[16];
    ivec4 pb[16];
};

// Each sampler's texture is a part of a bigger one, except for surfaces: `place` is where it is in it (left, top,
// width, height). `mode` holds the addressing for each axis (D3DTEXTUREADDRESS), whether to blend neighbouring texels,
// and whether OpenGL can do all of that itself.
layout(std140) uniform Samplers {
    vec4 ps_place[8];
    ivec4 ps_mode[8];
    vec4 ps_border[8];
    vec4 vs_place[4];
    ivec4 vs_mode[4];
    vec4 vs_border[4];
};

#ifdef PLAIN
// What most 2D drawing doesn't need. It goes faster on phones without the code for it. (The same as in vertex.glsl)
#define repeat false
#define fog_enabled false
#define alpha_test false
#define lighting_enabled false
#define colour_blending true
#define alpha_function 0
#define texture_mode 0
#define drawing_sprite_points false
#endif

const float gm8p_most = 3.4028234e38;

float gm8p_rcp(float x) { return x == 0.0 ? gm8p_most : 1.0 / x; }
float gm8p_rsq(float x) { return x == 0.0 ? gm8p_most : inversesqrt(abs(x)); }
float gm8p_log(float x) { return x == 0.0 ? -gm8p_most : log2(abs(x)); }
float gm8p_pow(float x, float y) {
    x = abs(x);
    if (x == 0.0) return y == 0.0 ? 1.0 : (y > 0.0 ? 0.0 : gm8p_most);
    return pow(x, y);
}
vec4 gm8p_nrm(vec4 v) {
    float d = dot(v.xyz, v.xyz);
    return d == 0.0 ? vec4(0.0) : v * inversesqrt(d);
}
vec4 gm8p_lit(vec4 v) {
    float power = clamp(v.w, -127.9961, 127.9961);
    return vec4(1.0, max(v.x, 0.0), v.x > 0.0 && v.y > 0.0 ? gm8p_pow(v.y, power) : 0.0, 1.0);
}

int gm8p_address(int t, int size, int mode) {
    // Most of them are, and % is slow on phones
    if (t >= 0 && t < size) return t;
    if (mode == 1) {
        t = t % size;
        return t < 0 ? t + size : t;
    }
    if (mode == 2) {
        t = t % (size * 2);
        t = t < 0 ? t + size * 2 : t;
        return t < size ? t : size * 2 - 1 - t;
    }
    if (mode == 4) return t < 0 || t >= size ? -1 : t;
    if (mode == 5 && t < 0) t = -1 - t;
    return clamp(t, 0, size - 1);
}

vec4 gm8p_texel(sampler2D image, ivec4 place, ivec4 mode, vec4 border, ivec2 t) {
    t = ivec2(gm8p_address(t.x, place.z, mode.x), gm8p_address(t.y, place.w, mode.y));
    return t.x < 0 || t.y < 0 ? border : texelFetch(image, place.xy + t, 0);
}

// Looks a texture up the way Direct3D does
vec4 gm8p_sample(sampler2D image, vec4 rectangle, ivec4 mode, vec4 border, vec2 uv) {
    if (mode.w != 0) return textureLod(image, uv, 0.0);
    ivec4 place = ivec4(rectangle + 0.5);
    // Nothing was set
    if (place.z <= 0 || place.w <= 0) return vec4(0.0, 0.0, 0.0, 1.0);
    vec2 at = uv * vec2(place.zw);
    if (mode.z == 0) {
        // Graphics cards round to 256ths of a texel first
        return gm8p_texel(image, place, mode, border, ivec2(floor(at + 1.0 / 512.0)));
    }
    // OpenGL can blend neighbouring texels itself, as long as they're all in the texture
    vec2 inside = clamp(at, vec2(0.5), vec2(place.zw) - 0.5);
    if (at == inside || (mode.x == 3 && mode.y == 3)) {
        return textureLod(image, (vec2(place.xy) + inside) / vec2(textureSize(image, 0)), 0.0);
    }
    at -= 0.5;
    ivec2 t = ivec2(floor(at));
    vec2 f = fract(at);
    vec4 a = gm8p_texel(image, place, mode, border, t);
    vec4 b = gm8p_texel(image, place, mode, border, t + ivec2(1, 0));
    vec4 c = gm8p_texel(image, place, mode, border, t + ivec2(0, 1));
    vec4 d = gm8p_texel(image, place, mode, border, t + ivec2(1, 1));
    return mix(mix(a, b, f.x), mix(c, d, f.x), f.y);
}
