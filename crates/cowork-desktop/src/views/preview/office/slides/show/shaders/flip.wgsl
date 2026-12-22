// The slide turns over, with the new one on its back.
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let p = place(in.uv);
    let t = progress();
    let turn = ease(t) * PI * way().x;
    let o = vec3<f32>(0.0, 0.0, 0.7 * sin(PI * t));
    let ax = vec3<f32>(cos(turn), 0.0, sin(turn));
    let ay = vec3<f32>(0.0, 1.0, 0.0);
    let h = hit(p, o, ax, ay);
    let out = ground(in.uv);
    if (h.z <= 0.0) { return out; }
    let light = 1.0 - 0.45 * abs(sin(turn));
    if (faces(p, ax, ay)) { return over(lit(old_at(h.xy, h.z), light), out); }
    return over(lit(new_at(vec2<f32>(-h.x, h.y), h.z), light), out);
}
