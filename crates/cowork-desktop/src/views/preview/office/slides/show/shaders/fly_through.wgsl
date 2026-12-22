// The content comes from far away, or from behind the viewer. Forms: in, out, and both with a
// bounce.
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let p = place(in.uv);
    let t = progress();
    let f = form();
    let is_out = f > 0.5 && f < 1.5 || f > 2.5;
    let leave = ease(span(t, 0.0, 0.6));
    var enter = ease(span(t, 0.25, 1.0));
    if (f > 1.5) {
        // Goes a little too far and swings back.
        let u = span(t, 0.25, 1.0);
        enter = 1.0 - exp(-6.0 * u) * cos(9.0 * u) * (1.0 - u);
    }
    var a = 1.0 + 2.2 * leave;
    var b = mix(0.25, 1.0, enter);
    if (is_out) {
        a = 1.0 - 0.75 * leave;
        b = mix(3.0, 1.0, enter);
    }
    var out = over(old_at(p / a, 1.0 / a) * (1.0 - leave), ground(in.uv));
    out = over(new_at(p / b, 1.0 / b) * ease(span(t, 0.25, 0.7)), out);
    return out;
}
