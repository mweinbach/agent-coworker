// The slide is a cloth that is drawn away to one side.
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let t = progress();
    let mirror = vec2<f32>(select(1.0, -1.0, way().x > 0.0), 1.0);
    let p = place(in.uv) * mirror;
    let hang = in.uv.y;
    let half = half_size().x;
    let below = new_at(p * mirror, 0.01);
    // The top is pulled first, and the rest swings after it.
    let pull = ease(span(t, 0.0, 0.8));
    let swing = ease(span(t, 0.05 + 0.2 * hang, 0.8 + 0.2 * hang));
    let edge = mix(half, -half - 0.12, mix(pull, swing, hang));
    let width = edge + half;
    let x = p.x + half;
    let gap = x - width;
    let shade = lit(below, 1.0 - 0.45 * (1.0 - smoothstep(0.0, 0.14, gap)) * sin(PI * t));
    if (width <= 0.0005) { return below; }
    let tight = 1.0 - width / (2.0 * half);
    let u = clamp(x / width, 0.0, 1.0);
    // More and deeper folds the closer it is drawn, leaning as it swings.
    let wave = u * 26.0 + hang * 5.0 * swing + t * 4.0;
    let deep = smoothstep(0.0, 0.35, tight);
    let source = vec2<f32>((clamp(u + sin(wave) * 0.018 * deep, 0.0, 1.0) * 2.0 - 1.0) * half, p.y);
    let light = 1.0 + deep * (0.26 * cos(wave) - 0.2) - 0.1 * tight;
    let hem = 0.5 - deep * 0.02 * (1.0 + sin(wave)) - 0.3 * tight * tight * u - p.y;
    let on = clamp(hem / pixel() + 0.5, 0.0, 1.0) * clamp(-gap / pixel() + 0.5, 0.0, 1.0);
    return over(lit(old_at(source * mirror, 0.01), light) * on, shade);
}
