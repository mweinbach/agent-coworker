// The slide opens in the middle and the new one comes through.
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let p = place(in.uv);
    let t = progress();
    let s = ease(t);
    let along = abs(way());
    let is_content = moves_content();
    var out = ground(in.uv);
    let far = hit(p, vec3<f32>(0.0, 0.0, 1.8 * (1.0 - s)), vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 1.0, 0.0));
    let enter = select(1.0 - 0.7 * (1.0 - s), ease(span(t, 0.2, 0.9)), is_content);
    if (is_content) {
        out = over(new_at(far.xy, far.z) * enter, out);
    } else {
        out = over(lit(new_at(far.xy, far.z), enter), out);
    }
    let deep = dot(along, half_size());
    // Doors open towards the viewer, windows away.
    let swing = s * select(1.75, -1.6, is_content);
    let leave = select(1.0, 1.0 - ease(span(t, 0.35, 0.95)), is_content);
    for (var i = 0; i < 2; i = i + 1) {
        let side = f32(i) * 2.0 - 1.0;
        // From the hinge at the outer edge to the middle.
        let c = cos(swing);
        let n = sin(swing);
        let arm = vec3<f32>(along * c, side * n);
        let hinge = vec3<f32>(along * side * deep, 0.0);
        var ax = vec3<f32>(1.0, 0.0, 0.0);
        var ay = vec3<f32>(0.0, 1.0, 0.0);
        if (along.x > 0.5) { ax = arm; } else { ay = arm; }
        let h = hit(p, hinge, ax, ay);
        let q = h.xy + along * side * deep;
        if (h.z <= 0.0 || dot(q, along) * side < 0.0) { continue; }
        out = over(lit(old_at(q, h.z), 1.0 - 0.5 * abs(n)) * leave, out);
    }
    return out;
}
