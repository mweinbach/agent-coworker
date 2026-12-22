// Both slides rush by while one fades into the other. Form 1 moves out.
fn rush(p: vec2<f32>, size: f32, blur: f32, is_new: bool) -> vec4<f32> {
    var sum = vec4<f32>(0.0);
    // Every pixel starts elsewhere, so that the steps do not show.
    let start = hash1(floor((p + 3.0) / pixel()));
    for (var i = 0; i < 16; i = i + 1) {
        let q = p / (size * (1.0 + blur * ((f32(i) + start) / 16.0 - 0.5)));
        let at = clamp(q, -half_size(), half_size());
        if (is_new) { sum = sum + new_at(at, 0.01); } else { sum = sum + old_at(at, 0.01); }
    }
    return sum / 16.0;
}
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let p = place(in.uv);
    let t = progress();
    let s = ease(t);
    let blur = 0.22 * sin(PI * t);
    // Moving in, both grow. Moving out, both shrink. The edges never come into view.
    var a = 1.0 + 0.8 * s;
    var b = 1.0 + 0.25 * (1.0 - s) * s;
    if (form() > 0.5) {
        a = 1.0 + 0.25 * (1.0 - s) * s;
        b = 1.0 + 0.8 * (1.0 - s);
    }
    return mix(rush(p, a, blur, false), rush(p, b, blur, true), s);
}
