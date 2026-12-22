// The slide folds into a paper plane and flies off.
fn folded(q: vec2<f32>, n: vec2<f32>, nose: vec2<f32>, c: f32) -> vec3<f32> {
    // Where a flap that turns around a line comes from. The third number is 1 for a hit.
    let d = dot(q - nose, n);
    if (abs(c) < 0.02 || d * c <= 0.0) { return vec3<f32>(q, 0.0); }
    let from_d = d / c;
    return vec3<f32>(q + n * (from_d - d), 1.0);
}
fn first(q: vec2<f32>, nose: vec2<f32>, c: f32) -> vec4<f32> {
    let n = vec2<f32>(0.70711, 0.70711);
    let flap = folded(q, n, nose, c);
    let on = cover(flap.xy, 1.0) * flap.z;
    // The flap lies on the sheet, so its edge must not let the slide behind shine through.
    if (c < 0.0 && on > 0.5) { return paper(0.93 - 0.1 * (1.0 + c)); }
    if (c > 0.0 && flap.z > 0.0) { return vec4<f32>(0.2, 0.0, 0.0, on); }
    if (dot(q - nose, n) > 0.0) { return vec4<f32>(0.0); }
    return vec4<f32>(0.1, 0.0, 0.0, cover(q, 1.0));
}
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let t = progress();
    let side = way().x;
    var p = place(in.uv);
    p.x = p.x * side;
    let behind = new_at(place(in.uv), 1.0);
    let c1 = cos(PI * ease(span(t, 0.0, 0.2)));
    let c2 = cos(PI * ease(span(t, 0.2, 0.4)));
    let small = ease(span(t, 0.05, 0.5));
    let fly = span(t, 0.5, 1.0);
    let go = fly * fly;
    let center = vec2<f32>(go * (aspect() + 0.4), sin(fly * PI * 1.1) * 0.16 - go * 0.35);
    let size = mix(1.0, 0.5, small) * mix(1.0, 0.45, go);
    let angle = mix(0.0, -0.25, ease(span(t, 0.4, 0.6))) + sin(fly * PI * 2.0) * 0.12;
    var q = spin(p - center, -angle) / size;
    // The wings stand up a little.
    let wing = mix(1.0, 0.5, ease(span(t, 0.4, 0.55)));
    let is_low = q.y > 0.0;
    q.y = q.y / wing;
    let flipped = vec2<f32>(q.x, abs(q.y));
    let nose = vec2<f32>(half_size().x, 0.0);
    let n = vec2<f32>(0.38268, 0.92388);
    let flap = folded(flipped, n, nose, c2);
    var from_q = flipped;
    var out = vec4<f32>(0.0);
    if (c2 < 0.0 && flap.z > 0.0) {
        let sheet = first(flap.xy, nose, c1);
        out = paper(0.88) * sheet.a;
    }
    if (out.a < 0.99) {
        var beyond = dot(flipped - nose, n) > 0.0;
        if (c2 > 0.0 && flap.z > 0.0) { from_q = flap.xy; beyond = false; }
        if (!beyond) {
            var sheet = first(from_q, nose, c1);
            if (sheet.r < 0.3 && sheet.a > 0.0) {
                // Still the front of the slide.
                var source = from_q;
                if (sheet.r > 0.15) {
                    source = folded(from_q, vec2<f32>(0.70711, 0.70711), nose, c1).xy;
                }
                source.y = source.y * select(-1.0, 1.0, is_low);
                source.x = source.x * side;
                sheet = old_at(source, 1.0);
            }
            out = over(out, sheet);
        }
    }
    let fold = ease(span(t, 0.4, 0.55));
    out = lit(out, mix(1.0, select(1.0, 0.72, is_low), fold));
    let shadow = 0.25 * small * (1.0 - span(t, 0.1, 0.3)) * cover((p - center) / size - vec2<f32>(0.02, 0.04), 30.0);
    return over(out, lit(behind, 1.0 - shadow));
}
