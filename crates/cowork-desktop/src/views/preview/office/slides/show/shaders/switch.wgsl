// The slides change places, one passing behind the other.
fn card(p: vec2<f32>, turn: f32, side: f32) -> vec3<f32> {
    let o = vec3<f32>(sin(turn) * side * aspect() * 0.62, 0.0, (1.0 - cos(turn)) * 0.75);
    let yaw = -sin(turn) * side * 0.75;
    return hit(p, o, vec3<f32>(cos(yaw), 0.0, sin(yaw)), vec3<f32>(0.0, 1.0, 0.0));
}
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let p = place(in.uv);
    let turn = ease(progress()) * PI;
    let side = way().x;
    let a = card(p, turn, side);
    let b = card(p, PI - turn, -side);
    var old = vec4<f32>(0.0);
    var new = vec4<f32>(0.0);
    if (a.z > 0.0) { old = lit(old_at(a.xy, a.z), 1.0 - 0.3 * (1.0 - cos(turn))); }
    if (b.z > 0.0) { new = lit(new_at(b.xy, b.z), 1.0 - 0.3 * (1.0 + cos(turn))); }
    // The far one is still seen while it goes dark.
    let out = ground(in.uv);
    let fade = 1.0 - ease(span(progress(), 0.75, 1.0));
    let rise = ease(span(progress(), 0.0, 0.25));
    if (turn < PI * 0.5) { return over(old, over(new * rise, out)); }
    return over(new, over(old * fade, out));
}
