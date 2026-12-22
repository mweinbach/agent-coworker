// The new slide spins out of the middle.
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let t = progress();
    let p = place(in.uv);
    let size = max(ease(t), 0.0001);
    let q = spin(p, (1.0 - ease(t)) * 4.0 * PI) / size;
    return over(new_at(q, 1.0 / size), old_at(p, 0.01));
}
