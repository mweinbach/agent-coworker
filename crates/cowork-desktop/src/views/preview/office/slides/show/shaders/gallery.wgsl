// The slides hang side by side over a floor that mirrors them.
fn wall(p: vec2<f32>, at: f32, back: f32) -> vec3<f32> {
    let turn = clamp(at, -1.0, 1.0) * 0.5;
    let o = vec3<f32>(at * aspect() * 1.12, 0.0, back + abs(at) * 0.35);
    return hit(p, o, vec3<f32>(cos(turn), 0.0, -sin(turn)), vec3<f32>(0.0, 1.0, 0.0));
}
fn hung(p: vec2<f32>, at: f32, back: f32, is_new: bool) -> vec4<f32> {
    let h = wall(p, at, back);
    if (h.z <= 0.0) { return vec4<f32>(0.0); }
    var q = h.xy;
    var light = 1.0 - 0.3 * min(abs(at), 1.0);
    if (q.y > 0.5) {
        q.y = 1.03 - q.y;
        light = light * 0.4 * max(q.y + 0.5, 0.0) * back * 2.0;
    }
    if (is_new) { return lit(new_at(q, h.z), light); }
    return lit(old_at(q, h.z), light);
}
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let p = place(in.uv);
    let t = progress();
    let s = ease(t);
    let back = 0.5 * sin(PI * t);
    let a = hung(p, s * way().x, back, false);
    let b = hung(p, (s - 1.0) * way().x, back, true);
    let out = ground(in.uv);
    if (s < 0.5) { return over(a, over(b, out)); }
    return over(b, over(a, out));
}
