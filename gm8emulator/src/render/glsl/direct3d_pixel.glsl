// IWannaOpen: a pixel's last steps when a game has GameMaker 8.2's Direct3D extensions (see direct3d.glsl)

vec3 gm8p_fogged(vec3 colour, float fog) {
    if (!fog_enabled) return colour;
    float left = fog;
    if (fog_mode != 2) {
        left = fog_end == fog_begin
            ? (fog < fog_end ? 1.0 : 0.0)
            : clamp((fog_end - fog) / (fog_end - fog_begin), 0.0, 1.0);
    }
    return mix(fog_colour.rgb, colour, left);
}

bool gm8p_passes(float alpha) {
    if (alpha_function == 0) return !(alpha_test && alpha <= 0.0);
    // Alphas are compared as they'd be stored
    float a = floor(clamp(alpha, 0.0, 1.0) * 255.0 + 0.5);
    if (alpha_function == 1) return false;
    if (alpha_function == 2) return a < alpha_reference;
    if (alpha_function == 3) return a == alpha_reference;
    if (alpha_function == 4) return a <= alpha_reference;
    if (alpha_function == 5) return a > alpha_reference;
    if (alpha_function == 6) return a != alpha_reference;
    if (alpha_function == 7) return a >= alpha_reference;
    return true;
}
