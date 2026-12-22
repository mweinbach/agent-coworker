// The slide is crumpled into a ball that drops.
struct Facet { slope: vec2<f32>, edge: f32 };
fn facet(p: vec2<f32>) -> Facet {
    let cell = floor(p);
    var best = 9.0;
    var second = 9.0;
    var id = cell;
    for (var y = -1; y <= 1; y = y + 1) {
        for (var x = -1; x <= 1; x = x + 1) {
            let c = cell + vec2<f32>(f32(x), f32(y));
            let d = length(p - c - hash2(c));
            if (d < best) { second = best; best = d; id = c; } else if (d < second) { second = d; }
        }
    }
    var out: Facet;
    out.slope = hash2(id + 7.0) * 2.0 - 1.0;
    out.edge = second - best;
    return out;
}
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let t = progress();
    let p = place(in.uv);
    let below = new_at(p, 1.0);
    let k = ease(span(t, 0.0, 0.62));
    let drop = span(t, 0.62, 1.0);
    let center = vec2<f32>(0.0, drop * drop * 1.3 - sin(drop * PI) * 0.06);
    let q = spin(p - center, drop * 2.5 + k * 0.5);
    let size = mix(1.0, 0.36, k);
    let big = facet(q / size * 4.0 + 3.0);
    let small = facet(q / size * 9.0 + 11.0);
    let slope = big.slope * 0.65 + small.slope * 0.35;
    let sheet = half_size() * size - abs(q);
    let ball = 0.2 - length(q);
    let gap = mix(min(sheet.x, sheet.y), ball, k * k) + (big.slope.x * 0.03 + small.slope.y * 0.015) * k;
    let on = clamp(gap / pixel() + 0.5, 0.0, 1.0);
    let source = clamp(q / size + slope * 0.22 * k, -half_size(), half_size());
    let round = 1.0 - 0.45 * k * smoothstep(0.05, 0.22, length(q));
    let crease = 1.0 - 0.35 * k * (1.0 - smoothstep(0.0, 0.08, big.edge));
    let light = (1.0 - slope.y * 0.45 * k - slope.x * 0.3 * k) * round * crease;
    // More of the back shows the smaller it gets.
    let is_back = step(0.55, hash1(floor(big.slope * 50.0))) * smoothstep(0.35, 0.8, k);
    let color = mix(lit(old_at(source, 0.01), light), paper(light * 0.95), is_back) * on;
    let shadow = 0.4 * k * (1.0 - drop) * (1.0 - smoothstep(0.0, 0.2, length(p - center - vec2<f32>(0.03, 0.05)) - 0.12));
    return over(color, lit(below, 1.0 - shadow));
}
