// Two sides of a block that turns. Form 1 is seen from inside.
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let p = place(in.uv);
    let t = progress();
    let s = ease(t);
    let is_inside = form() > 0.5;
    let w = way();
    let deep = abs(dot(w, half_size()));
    let back = sin(PI * t) * select(0.55, 0.25, is_inside);
    let sign_in = select(1.0, -1.0, is_inside);
    let middle = vec3<f32>(0.0, 0.0, deep * sign_in + back);
    var out = vec4<f32>(0.0);
    var nearest = 1000.0;
    for (var i = 0; i < 2; i = i + 1) {
        let turn = (s - f32(i)) * PI * 0.5 * sign_in;
        let c = cos(turn);
        let n = sin(turn);
        // The side, and which way it looks.
        let normal = vec3<f32>(w * n, -c) * sign_in;
        var ax = vec3<f32>(1.0, 0.0, 0.0);
        var ay = vec3<f32>(0.0, 1.0, 0.0);
        if (abs(w.x) > 0.5) { ax = vec3<f32>(c, 0.0, n * w.x); } else { ay = vec3<f32>(0.0, c, n * w.y); }
        let h = hit(p, middle + normal * deep, ax, ay);
        if (h.z <= 0.0 || !faces(p, ax, ay)) { continue; }
        var color = new_at(h.xy, h.z);
        if (i == 0) { color = old_at(h.xy, h.z); }
        let light = select(1.0 - 0.45 * abs(n), 1.0 - 0.15 * abs(n), moves_content());
        color = lit(color, light);
        if (h.z < nearest) { out = over(color, out); } else { out = over(out, color); }
        nearest = min(nearest, h.z);
    }
    return over(out, ground(in.uv));
}
