// A flash, out of which the new slide comes.
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let t = progress();
    let p = place(in.uv);
    let white = vec4<f32>(1.0);
    if (t < 0.2) { return mix(old_at(p, 0.01), white, ease(t / 0.2)); }
    return mix(white, new_at(p, 0.01), ease(span(t, 0.25, 1.0)));
}
