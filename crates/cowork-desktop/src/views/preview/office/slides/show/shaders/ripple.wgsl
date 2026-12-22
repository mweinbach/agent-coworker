// Waves run over the slide and leave the new one behind.
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let p = place(in.uv);
    let t = progress();
    let start = -way() * half_size();
    let reach = length(half_size()) * select(1.0, 2.0, length(way()) > 0.5);
    let d = p - start;
    let r = length(d);
    let front = t * (reach + 0.75);
    let behind = front - r;
    // Highest at the front, and calm again after it and at the end.
    let calm = exp(-max(behind, 0.0) * 2.6) * smoothstep(-0.06, 0.05, behind) * (1.0 - ease(span(t, 0.7, 1.0)));
    let wave = sin(behind * 34.0) * calm;
    let shift = d / max(r, 0.001) * wave * 0.022;
    let q = clamp(p + shift, -half_size(), half_size());
    let color = mix(old_at(q, 0.01), new_at(q, 0.01), smoothstep(0.0, 0.42, behind));
    let glint = cos(behind * 34.0) * calm;
    return over(vec4<f32>(0.22) * max(glint, 0.0), lit(color, 1.0 - 0.25 * max(-glint, 0.0)));
}
