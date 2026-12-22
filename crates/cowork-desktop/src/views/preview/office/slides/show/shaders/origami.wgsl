// The slide folds up into a bird, which flies away.
fn beside(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let d = b - a;
    return ((p.x - a.x) * d.y - (p.y - a.y) * d.x) / max(length(d), 0.0001);
}
// How far p is inside of a triangle.
fn corner(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>, c: vec2<f32>) -> f32 {
    // The corners can go around either way.
    let side = select(-1.0, 1.0, beside(c, a, b) > 0.0);
    return min(beside(p, a, b) * side, min(beside(p, b, c) * side, beside(p, c, a) * side));
}
fn facet(out: vec4<f32>, p: vec2<f32>, a: vec2<f32>, b: vec2<f32>, c: vec2<f32>, color: vec4<f32>, size: f32) -> vec4<f32> {
    let on = clamp(corner(p, a, b, c) * size / pixel() + 0.5, 0.0, 1.0);
    return over(color * on, out);
}
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let t = progress();
    let mirror = vec2<f32>(select(1.0, -1.0, way().x > 0.0), 1.0);
    let p = place(in.uv) * mirror;
    var out = new_at(p * mirror, 0.01);
    let fold = ease(span(t, 0.0, 0.28));
    let shrink = ease(span(t, 0.05, 0.42));
    let bird = ease(span(t, 0.38, 0.55));
    let fly = span(t, 0.55, 1.0);
    if (bird < 1.0) {
        // All four corners fold to the middle.
        let size = mix(vec2<f32>(1.0), vec2<f32>(0.42 / aspect() * 1.3, 0.5), shrink) * vec2<f32>(1.0 - 0.75 * bird, 1.0);
        let q = p / size;
        let n = normalize(half_size().yx);
        let q1 = abs(q);
        let d = dot(q1, n) - half_size().x * n.x;
        let c = cos(PI * fold);
        var color = vec4<f32>(0.0);
        if (d <= 0.0) { color = lit(old_at(q * mirror, 1.0), 1.0 - 0.1 * fold); }
        if (d * c > 0.0 && abs(c) > 0.02) {
            let from_q = q1 + n * (d / c - d);
            let on = cover(from_q, 1.0);
            if (c > 0.0) {
                color = over(old_at(from_q * sign(q) * mirror, 1.0), color);
            } else {
                let light = 0.98 - 0.16 * step(0.0, -q.x) - 0.12 * step(0.0, q.y);
                color = over(paper(light) * on, color);
            }
        }
        out = over(color, lit(out, 1.0 - 0.2 * shrink * (1.0 - fold) * cover(q - 0.05, 30.0)));
    }
    if (bird > 0.0) {
        let go = fly * fly;
        let center = vec2<f32>(-go * (half_size().x + 0.55), -go * 0.45 + 0.05 * sin(fly * 14.0));
        let size = 0.5 * mix(1.0, 0.6, go);
        let q = (p - center) / size;
        // The wings open, then beat.
        let beat = mix(1.2, cos(fly * 22.0), step(0.0001, fly));
        let up = mix(0.15, 0.55, bird) * beat;
        let tint = rune_sample(vec2<f32>(0.5, 0.35)) * 0.35 + rune_sample(vec2<f32>(0.2, 0.75)) * 0.25 + paper(1.0) * 0.4;
        let w = bird;
        // The far wing, the tail, the body, the neck with its beak, and the near wing.
        out = facet(out, q, vec2<f32>(-0.14, 0.02), vec2<f32>(0.2, 0.02), vec2<f32>(0.22 * w, -up * 0.95 - 0.02), lit(tint, 0.62), size);
        out = facet(out, q, vec2<f32>(0.05, 0.06), vec2<f32>(0.2, 0.02), vec2<f32>(0.62 * w + 0.1, -0.22 * w), lit(tint, 0.8), size);
        out = facet(out, q, vec2<f32>(-0.24, 0.0), vec2<f32>(0.24, 0.0), vec2<f32>(0.0, 0.2), lit(tint, 0.9), size);
        out = facet(out, q, vec2<f32>(-0.24, 0.0), vec2<f32>(0.24, 0.0), vec2<f32>(0.0, -0.1), lit(tint, 1.0), size);
        out = facet(out, q, vec2<f32>(-0.2, 0.05), vec2<f32>(-0.1, 0.0), vec2<f32>(-0.42 * w - 0.05, -0.3 * w), lit(tint, 0.84), size);
        out = facet(out, q, vec2<f32>(-0.42 * w - 0.05, -0.3 * w), vec2<f32>(-0.37 * w - 0.05, -0.22 * w), vec2<f32>(-0.56 * w - 0.05, -0.2 * w), lit(tint, 0.7), size);
        out = facet(out, q, vec2<f32>(-0.16, 0.04), vec2<f32>(0.18, 0.04), vec2<f32>(0.12 * w, -up + 0.02), lit(tint, 1.05), size);
    }
    return out;
}
