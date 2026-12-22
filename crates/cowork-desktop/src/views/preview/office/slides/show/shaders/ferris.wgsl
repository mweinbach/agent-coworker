// The content hangs on a large wheel and stays upright.
const WHEEL: f32 = 2.1;
fn offset(turn: f32) -> vec2<f32> {
    return vec2<f32>(sin(turn) * way().x, 1.0 - cos(turn)) * WHEEL;
}
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let p = place(in.uv);
    let s = ease(progress());
    let whole = 1.3;
    let a = p - offset(s * whole);
    let b = p - offset((s - 1.0) * whole);
    return over(new_at(b, 1.0), over(old_at(a, 1.0), ground(in.uv)));
}
