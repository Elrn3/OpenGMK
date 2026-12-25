// IWannaOpen: what vertex shaders share when a game has GameMaker 8.2's Direct3D extensions (see direct3d.glsl)

// A vertex's value. Direct3D keeps colours with red and blue the other way around.
vec4 gm8p_input(vec4 value, int place) {
    return (bgra_inputs & (1 << place)) != 0 ? value.zyxw : value;
}

// What fog goes by: how far away this vertex is, or how much of its colour the fog leaves if vertices decide that
float gm8p_fog(vec4 position, vec3 seen) {
    if (fog_mode == 2) {
        float distance = range_fog ? length(seen) : abs(seen.z);
        if (fog_end == fog_begin) return distance < fog_end ? 1.0 : 0.0;
        return clamp((fog_end - distance) / (fog_end - fog_begin), 0.0, 1.0);
    }
    return fog_mode == 3 ? position.w : position.z;
}

float gm8p_point_size(vec3 seen) {
    float size = point_size.x;
    if (point_scale.w != 0.0) {
        float d = length(seen);
        float scale = point_scale.x + point_scale.y * d + point_scale.z * d * d;
        size *= point_size.w * (scale > 0.0 ? inversesqrt(scale) : 0.0);
    }
    return clamp(size, max(point_size.y, 1.0), max(point_size.z, 1.0));
}
