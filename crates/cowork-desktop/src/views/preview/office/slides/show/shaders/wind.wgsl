// A gust carries the slide off like a flag.
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let t = progress();
    let mirror = vec2<f32>(select(-1.0, 1.0, way().x > 0.0), 1.0);
    let p = place(in.uv) * mirror;
    let below = new_at(p * mirror, 0.01);
    let force = ease(span(t, 0.0, 0.35));
    let gone = span(t, 0.3, 1.0);
    let shift = gone * gone * (aspect() + 0.35);
    var q = p - vec2<f32>(shift, -0.18 * gone * gone);
    // The free end flaps more than the one that is held.
    let loose = 0.35 + 0.65 * clamp(q.x / aspect() + 0.5, 0.0, 1.0);
    let wave = q.x * 7.5 + q.y * 1.6 - t * 24.0;
    let deep = force * loose;
    q.y = q.y + sin(wave) * 0.045 * deep + 0.1 * gone * q.x;
    q.x = q.x + cos(wave * 0.9) * 0.03 * deep - 0.12 * gone * q.y;
    let light = 1.0 + 0.32 * deep * cos(wave) - 0.08 * force;
    let cast = 0.3 * force * (1.0 - gone) * cover(q - vec2<f32>(0.03, 0.04), 25.0);
    return over(lit(old_at(q * mirror, 1.2), light), lit(below, 1.0 - cast));
}
