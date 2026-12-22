// The slide becomes the two halves of a stage curtain, which open.
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let p = place(in.uv);
    let t = progress();
    let half = half_size().x;
    let side = select(-1.0, 1.0, p.x > 0.0);
    // Counted from the outer end of the half.
    let x = half - abs(p.x);
    let hang = in.uv.y;
    let soft = ease(span(t, 0.0, 0.25));
    let open = ease(span(t, 0.2 + 0.06 * hang, 0.94 + 0.06 * hang));
    let gather = 1.0 - 0.25 * sin(PI * clamp(hang * 1.15, 0.0, 1.0)) * open;
    let width = max(half * (1.0 - open * 1.04) * gather, 0.0001);
    let u = x / width;
    let below = new_at(p, 1.0);
    let shade = lit(below, 1.0 - 0.5 * (1.0 - smoothstep(0.0, 0.12, x - width)) * (1.0 - open));
    if (u > 1.0) { return shade; }
    let folds = 7.0;
    let wave = u * folds * 2.0 * PI + sin(t * 9.0 + hang * 3.0) * 0.35 * soft;
    let source = vec2<f32>(side * (half - clamp(u + sin(wave) * 0.02 * soft, 0.0, 1.0) * half), p.y);
    let light = 1.0 - soft * (0.28 - 0.3 * cos(wave)) - 0.15 * open;
    let hem = 0.5 - 0.012 * soft * (1.0 - cos(wave)) - p.y;
    let on = clamp(hem / pixel() + 0.5, 0.0, 1.0);
    return over(lit(old_at(source, 0.01), light) * on, shade);
}
