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
#define lighting_enabled false
#define colour_blending true
#endif
#endif

uniform bool gm81_normalize; // this will never change so we don't need to include it in the state

layout (location = 0) in vec3 pos;
layout (location = 1) in vec4 blend;
layout (location = 2) in vec2 tex_coord;
layout (location = 3) in vec3 normal;
layout (location = 4) in vec4 atlas_xywh;

out vec2 frag_tex_coord;
out vec4 frag_atlas_xywh;
out vec4 frag_blend;
#ifndef PLAIN
flat out vec4 frag_blend_flat;
#endif
out float fog_z;

#ifdef GM82
out vec3 frag_specular;

// IWannaOpen: the light that one defined by GameMaker 8.2's extensions gives, worked out like Direct3D does.
// `towards` is the vertex's normal the other way around.
vec3 extra_light(int i, vec3 position, vec3 towards) {
    vec4 direction = extra_lights[i].direction;
    vec3 ray = direction.xyz;
    float amount = 1.0;
    if (direction.w != 3.0) {
        ray = position - lights[i].pos.xyz;
        float dist = length(ray);
        if (dist > lights[i].range) return vec3(0.0);
        vec4 attenuation = extra_lights[i].attenuation;
        amount = 1.0 / (attenuation.x + attenuation.y * dist + attenuation.z * dist * dist);
        if (direction.w == 2.0) {
            float inside = dot(normalize(ray), normalize(direction.xyz));
            vec4 cone = extra_lights[i].cone;
            if (inside <= cone.y) return vec3(0.0);
            if (inside < cone.x) amount *= pow((inside - cone.y) / (cone.x - cone.y), attenuation.w);
        }
    }
    ray = normalize(ray);
    float facing = dot(ray, towards);
    if (facing <= 0.0) return vec3(0.0);
    if (specular_enabled) {
        // How close the normal is to halfway between the light and the viewer
        vec3 seen = normalize((view * vec4(position, 1.0)).xyz);
        vec3 halfway = normalize(-normalize((view * vec4(ray, 0.0)).xyz) - seen);
        float shine = dot(halfway, normalize(-(view * vec4(towards, 0.0)).xyz));
        if (shine > 0.0) {
            frag_specular += extra_lights[i].specular.rgb * pow(shine, specular_power) * amount;
        }
    }
    return lights[i].colour.rgb * facing * amount;
}

// IWannaOpen: texture coordinates made from where a vertex is and faces (D3DTSS_TCI_...)
vec2 made_tex_coord(vec3 seen, vec3 facing) {
    vec3 mirrored = reflect(normalize(seen), facing);
    if (texture_mode == 0x10000) return facing.xy;
    if (texture_mode == 0x20000) return seen.xy;
    if (texture_mode == 0x30000) return mirrored.xy;
    float m = 2.0 * length(vec3(mirrored.xy, mirrored.z - 1.0));
    return mirrored.xy / max(m, 0.000001) + 0.5;
}
#endif

// IWannaOpen: with a pixel shader of the game's own, `main` comes after this and calls it (see d3d9_shader.rs)
#ifdef FOR_PIXEL_SHADER
void fixed_vertex() {
#else
void main() {
#endif
    vec4 world_pos = model * vec4(pos, 1.0);
    frag_atlas_xywh = atlas_xywh;
#ifndef PLAIN
    frag_blend_flat = vec4(1.0);
#endif
#ifdef GM82
    vec4 own_colour = gm8p_input(blend, 1);
    frag_specular = vec3(0.0);
#else
    vec4 own_colour = blend;
#endif

    if (any(isnan(tex_coord))) {
        frag_tex_coord = vec2(0.0);
        frag_blend = own_colour;
    } else {
        frag_tex_coord = tex_coord;
#ifdef FOR_PIXEL_SHADER
        frag_blend = own_colour;
#else
        frag_blend = colour_blending ? own_colour : vec4(1.0);
#endif
    }

#ifndef PLAIN
    if (lighting_enabled) {
        vec3 light_col = vec3(0.0);
        vec3 new_normal = -(model * vec4(normal, 0.0)).xyz;
        if (gm81_normalize) {
            new_normal = normalize(new_normal);
        }
        for (int i = 0; i < 8; i++) {
            if (lights[i].enabled) {
#ifdef GM82
                if (extra_lights[i].direction.w != 0.0) {
                    light_col += extra_light(i, world_pos.xyz, new_normal);
                    continue;
                }
#endif
                vec3 this_light_col = lights[i].colour.rgb;
                vec3 ray = lights[i].pos.xyz;
                if (lights[i].is_point) {
                    ray = world_pos.xyz - ray;
                    float dist = length(ray);
                    if (dist < lights[i].range) {
                        this_light_col /= 1.0 + (4.0 / lights[i].range) * dist;
                    } else {
                        this_light_col = vec3(0.0);
                    }
                }
                light_col += this_light_col * clamp(dot(normalize(ray), new_normal), 0.0, 1.0);
            }
        }
        if (gouraud_shading) {
            frag_blend.rgb *= light_col;
            frag_blend.rgb += ambient_colour.rgb;
        } else {
            frag_blend_flat.rgb *= light_col;
            frag_blend_flat.rgb += ambient_colour.rgb;
        }
#ifdef GM82
        // Direct3D keeps a vertex's colours in range before it blends them
        frag_blend = clamp(frag_blend, 0.0, 1.0);
        frag_specular = clamp(frag_specular, 0.0, 1.0);
#endif
    }
#endif
    gl_Position = viewproj * world_pos;
#ifdef GM82
    vec3 seen = (view * world_pos).xyz;
    if (texture_mode != 0) {
        frag_tex_coord = made_tex_coord(seen, normalize((view * (model * vec4(normal, 0.0))).xyz));
    }
    fog_z = gm8p_fog(gl_Position, seen);
    gl_Position.z = gl_Position.z * clip_fix.z + clip_fix.w * gl_Position.w;
    gl_PointSize = gm8p_point_size(seen);
#else
    fog_z = gl_Position.z;
    // Point size is undefined on OpenGL ES unless written (desktop GL ignores this by default)
    gl_PointSize = 1.0;
#endif
}
