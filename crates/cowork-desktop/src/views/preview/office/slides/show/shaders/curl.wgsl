// A page that rolls off. Form 0 turns a leaf of a book, 1 turns the page, 2 peels it off.
fn sheet_of(p: vec2<f32>, is_leaf: bool) -> f32 {
    var on = cover(p, 1.0);
    if (is_leaf) { on = on * clamp(p.x / pixel() + 0.5, 0.0, 1.0); }
    return on;
}
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let t = progress();
    let s = mix(t, ease(t), 0.7);
    // Everything is worked out for a page that turns to the left.
    let mirror = vec2<f32>(select(1.0, -1.0, way().x > 0.0), 1.0);
    let p = place(in.uv) * mirror;
    let is_leaf = form() < 0.5;
    let is_peel = form() > 1.5;
    let lean = select(0.12, 0.75, is_peel) * (1.0 - s) * select(1.0, 0.8, is_leaf);
    let d = normalize(vec2<f32>(1.0, lean));
    let reach = dot(d, half_size());
    var radius = select(0.1, 0.14, is_peel);
    var line = mix(reach, -reach - 3.2 * radius, s);
    if (is_leaf) {
        radius = 0.09 * sin(PI * clamp(s, 0.0, 1.0)) + 0.0005;
        line = mix(reach, 0.0, s);
    }
    let a = dot(p, d);
    let under = new_at(p * mirror, 0.01);
    var out = under;
    if (a <= line) { out = old_at(p * mirror, 0.01); }
    // The shadow of the roll on both pages.
    let away = abs(a - line) - radius;
    let dark = 0.45 * (1.0 - smoothstep(0.0, 0.16, away)) * sin(PI * clamp(s * 1.02, 0.0, 1.0));
    out = lit(out, 1.0 - dark);
    if (a > line + radius) { return out; }
    if (a > line) {
        // The part that starts to rise.
        let turn = asin(clamp((a - line) / radius, 0.0, 1.0));
        let q = p + d * (line + radius * turn - a);
        out = over(lit(old_at(q * mirror, 0.01), 1.0 - 0.35 * sin(turn)) * sheet_of(q, false), out);
        let q2 = p + d * (line + radius * (PI - turn) - a);
        let on = sheet_of(q2, is_leaf);
        let light = 0.72 + 0.28 * (1.0 - sin(turn)) + 0.08 * sin(turn * 2.0);
        var back = mix(paper(light), lit(old_at(q2 * mirror, 0.01), light), 0.12);
        if (is_leaf) { back = lit(new_at(vec2<f32>(-q2.x, q2.y) * mirror, 0.01), light); }
        return over(back * on, out);
    }
    let q3 = p + d * (2.0 * (line - a) + PI * radius);
    let on = sheet_of(q3, is_leaf);
    let light = 1.0 - 0.14 * (1.0 - smoothstep(0.0, 0.1, line - a));
    var back = mix(paper(light), lit(old_at(q3 * mirror, 0.01), light), 0.12);
    if (is_leaf) { back = lit(new_at(vec2<f32>(-q3.x, q3.y) * mirror, 0.01), light); }
    return over(back * on, out);
}
