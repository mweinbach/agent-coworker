// Strips of both slides move past each other.
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let along = abs(way());
    let s = ease(progress());
    let strip = floor(dot(in.uv, along.yx) * 10.0);
    let side = 1.0 - 2.0 * (strip - 2.0 * floor(strip * 0.5));
    let shifted = in.uv - along * side * s;
    let at = dot(shifted, along);
    if (at >= 0.0 && at <= 1.0) { return old_at(place(shifted), 1.0); }
    return new_at(place(shifted + along * side), 0.01);
}
