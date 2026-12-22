// The content goes by on a belt.
fn item(p: vec2<f32>, at: f32, t: f32) -> vec3<f32> {
    let lift = sin(PI * t);
    let turn = 0.5 * lift * way().x;
    let o = vec3<f32>(at * aspect() * 1.15, lift * 0.06, 0.7 * lift);
    return hit(p, o, vec3<f32>(cos(turn), 0.0, sin(turn)), vec3<f32>(0.0, 1.0, 0.0));
}
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let p = place(in.uv);
    let t = progress();
    let s = ease(t);
    let a = item(p, s * way().x, t);
    let b = item(p, (s - 1.0) * way().x, t);
    var out = ground(in.uv);
    if (a.z > 0.0) { out = over(old_at(a.xy, a.z), out); }
    if (b.z > 0.0) { out = over(new_at(b.xy, b.z), out); }
    return out;
}
