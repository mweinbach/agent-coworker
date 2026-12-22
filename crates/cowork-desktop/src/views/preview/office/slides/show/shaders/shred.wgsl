// Pieces of the slide fly apart in depth, and those of the new one come together. Forms 0 and 1
// are strips, 2 and 3 rectangles. The even ones move in.
fn pieces(p: vec2<f32>, e: f32, side: f32, is_new: bool, below: vec4<f32>) -> vec4<f32> {
    var grid = vec2<f32>(22.0, 1.0);
    if (form() > 1.5) { grid = vec2<f32>(9.0, 6.0); }
    let full = half_size() * 2.0;
    let half = full / grid * 0.5;
    let count = i32(grid.x * grid.y);
    var out = below;
    var nearest = 1000.0;
    for (var i = 0; i < count; i = i + 1) {
        let n = f32(i);
        let id = vec2<f32>(n - floor(n / grid.x) * grid.x, floor(n / grid.x));
        let chance = hash2(id + 5.0);
        let own = e * (0.45 + 0.9 * chance.x);
        let home = (id + 0.5) / grid * full - half_size();
        let o = vec3<f32>(home * (1.0 + own * 0.3) + (chance - 0.5) * own * 0.5, side * own * 2.0);
        let turn = own * 2.2 * (chance.y - 0.5) * 2.0;
        let h = hit(p, o, vec3<f32>(cos(turn), 0.0, sin(turn)), vec3<f32>(0.0, 1.0, 0.0));
        if (h.z <= 0.0 || h.z >= nearest) { continue; }
        // The pieces touch as long as they are in place.
        if (abs(h.x) > half.x || abs(h.y) > half.y) { continue; }
        var color = old_at(home + h.xy, 0.01);
        if (is_new) { color = new_at(home + h.xy, 0.01); }
        nearest = h.z;
        out = over(lit(color, 1.0 - 0.5 * abs(sin(turn))) * (1.0 - ease(span(e, 0.45, 1.0))), below);
    }
    return out;
}
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let p = place(in.uv);
    let t = progress();
    let f = form();
    let is_out = f > 0.5 && f < 1.5 || f > 2.5;
    let side = select(1.0, -1.0, is_out);
    var out = ground(in.uv);
    let leave = span(t, 0.0, 0.6);
    let enter = 1.0 - span(t, 0.35, 1.0);
    if (t > 0.35) { out = pieces(p, enter * enter, -side, true, out); }
    if (t < 0.6) { out = pieces(p, leave * leave, side, false, out); }
    return out;
}
