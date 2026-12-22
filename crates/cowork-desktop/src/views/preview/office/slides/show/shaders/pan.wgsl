// The content of both slides moves by together.
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let p = place(in.uv);
    let far = way() * half_size() * 2.0;
    let s = ease(progress());
    let a = old_at(p - far * s, 1.0);
    let b = new_at(p - far * (s - 1.0), 1.0);
    return over(b, over(a, ground(in.uv)));
}
