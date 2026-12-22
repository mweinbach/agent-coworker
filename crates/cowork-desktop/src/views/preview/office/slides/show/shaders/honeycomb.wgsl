// The slide breaks into cells that swirl past, and the new one is put together from them.
fn cell_of(p: vec2<f32>) -> vec4<f32> {
    let s = vec2<f32>(1.0, 1.7320508);
    let a = floor(p / s) * s + s * 0.5;
    let b = floor((p + s * 0.5) / s) * s;
    var c = b;
    if (dot(p - a, p - a) < dot(p - b, p - b)) { c = a; }
    let q = abs(p - c);
    // How far it is to the edge of the cell.
    let edge = 0.5 - max(q.x, dot(q, vec2<f32>(0.5, 0.8660254)));
    return vec4<f32>(c, edge, 0.0);
}
fn layer(p: vec2<f32>, e: f32, side: f32, is_new: bool) -> vec4<f32> {
    // The whole comes closer and turns while its cells come loose.
    let near = 1.0 + e * e * 5.0;
    let q = spin(p, side * e * 1.7) / near;
    let size = 0.13;
    let c = cell_of(q / size);
    let home = c.xy * size;
    let chance = hash1(floor(home * 100.0) + 0.5);
    let gone = ease(span(e, 0.45 + 0.3 * chance, 1.0 + 0.2 * chance));
    let gap = c.z - 0.5 * gone - 0.03 * min(e * 6.0, 1.0);
    let on = clamp(gap * size * near / pixel() + 0.5, 0.0, 1.0) * (1.0 - 0.4 * gone) * (1.0 - span(e, 0.85, 1.0));
    let rim = 1.0 + 0.5 * e * (1.0 - smoothstep(0.0, 0.08, gap));
    var color = old_at(q, 1.0);
    if (is_new) { color = new_at(q, 1.0); }
    return lit(color, rim * (1.0 - 0.3 * e)) * on;
}
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let p = place(in.uv);
    let t = progress();
    var out = ground(in.uv);
    let enter = 1.0 - span(t, 0.3, 1.0);
    let leave = span(t, 0.0, 0.7);
    if (t > 0.3) { out = over(layer(p, enter * enter * (3.0 - 2.0 * enter), -1.0, true), out); }
    if (t < 0.7) { out = over(layer(p, ease(leave), 1.0, false), out); }
    return out;
}
