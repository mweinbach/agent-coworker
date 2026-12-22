// Small tiles turn over one after the other and catch the light. Form 0 has six sides, 1 four.
fn tile(p: vec2<f32>) -> vec2<f32> {
    if (form() > 0.5) {
        // Squares that stand on a corner.
        let q = vec2<f32>(p.x + p.y, p.x - p.y);
        let c = floor(q) + 0.5;
        return vec2<f32>(c.x + c.y, c.x - c.y) * 0.5;
    }
    let s = vec2<f32>(1.0, 1.7320508);
    let a = floor(p / s) * s + s * 0.5;
    let b = floor((p + s * 0.5) / s) * s;
    if (dot(p - a, p - a) < dot(p - b, p - b)) { return a; }
    return b;
}
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let p = place(in.uv);
    let t = progress();
    let size = 0.045;
    let home = tile(p / size) * size;
    let chance = hash2(floor(home * 400.0));
    // The wave starts at the side that things come from.
    let far = clamp(dot(share_of(home) - 0.5, way()) + 0.5, 0.0, 1.0);
    let f = span(t, far * 0.62 + chance.x * 0.12, far * 0.62 + chance.x * 0.12 + 0.26);
    let turn = ease(f) * PI;
    let c = cos(turn);
    let local = p - home;
    let squeezed = vec2<f32>(local.x / max(abs(c), 0.03), local.y);
    let is_new = c < 0.0;
    var color = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    let on = tile((home + squeezed) / size) * size;
    let is_same = length(on - home) < size * 0.1;
    if (is_same) {
        if (is_new) { color = new_at(home + squeezed, 0.01); } else { color = old_at(home + squeezed, 0.01); }
    }
    let active = sin(PI * f);
    let glint = pow(max(sin(turn * 2.0 + chance.y * 6.0), 0.0), 6.0) * active * step(0.55, chance.y);
    color = lit(color, 1.0 - 0.35 * active + 0.6 * glint);
    return over(vec4<f32>(vec3<f32>(0.85), 0.85) * glint * select(0.0, 1.0, is_same), color);
}
