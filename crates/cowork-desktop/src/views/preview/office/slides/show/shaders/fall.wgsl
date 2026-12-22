// The slide tips over its corner and falls.
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let t = progress();
    let mirror = vec2<f32>(select(1.0, -1.0, way().x > 0.0), 1.0);
    let p = place(in.uv) * mirror;
    let below = new_at(p * mirror, 0.01);
    // Slow at first, then faster, as things fall.
    let turn = -1.75 * pow(t, 2.4);
    let tilt = 0.9 * t * t;
    let corner = vec3<f32>(-half_size().x, 0.5 + 0.9 * pow(t, 5.0), 0.0);
    let across = vec3<f32>(cos(turn), sin(turn), 0.0);
    let down = vec3<f32>(-sin(turn) * cos(tilt), cos(turn) * cos(tilt), -sin(tilt));
    let h = hit(p, corner, across, down);
    let q = h.xy + vec2<f32>(-half_size().x, 0.5);
    let cast = cover(p - vec2<f32>(-0.4 * t, 0.2 * t), 40.0) * (1.0 - t) * min(t * 6.0, 1.0);
    let shade = lit(below, 1.0 - 0.35 * cast);
    if (h.z <= 0.0) { return shade; }
    return over(lit(old_at(q * mirror, h.z), 1.0 - 0.4 * t), shade);
}
