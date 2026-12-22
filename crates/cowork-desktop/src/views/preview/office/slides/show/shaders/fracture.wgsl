// The slide breaks into pieces that fall out of it.
const GRID: vec2<f32> = vec2<f32>(10.0, 6.0);
fn seed(cell: vec2<f32>) -> vec2<f32> { return cell + 0.15 + 0.7 * hash2(cell + 3.0); }
// The piece that a place belongs to, and how close it is to the next one.
fn piece(p: vec2<f32>) -> vec3<f32> {
    let cell = floor(p);
    var best = 9.0;
    var second = 9.0;
    var id = cell;
    for (var y = -1; y <= 1; y = y + 1) {
        for (var x = -1; x <= 1; x = x + 1) {
            var c = cell + vec2<f32>(f32(x), f32(y));
            if (c.x < 0.0 || c.y < 0.0 || c.x >= GRID.x || c.y >= GRID.y) { continue; }
            let d = length(p - seed(c));
            if (d < best) { second = best; best = d; id = c; } else if (d < second) { second = d; }
        }
    }
    return vec3<f32>(id, second - best);
}
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let p = place(in.uv);
    let t = progress();
    let full = half_size() * 2.0;
    var out = new_at(p, 0.01);
    var nearest = 1000.0;
    for (var y = 0; y < 6; y = y + 1) {
        for (var x = 0; x < 10; x = x + 1) {
            let id = vec2<f32>(f32(x), f32(y));
            let home = seed(id) / GRID * full - half_size();
            let chance = hash2(id + 20.0);
            let begin = 0.1 + 0.35 * length(home - vec2<f32>(0.1, -0.05)) + 0.12 * chance.x;
            let e = max(t - begin, 0.0) / 0.6;
            let o = vec3<f32>(home + home * e * 0.5 + vec2<f32>(0.0, 1.9 * e * e), -0.9 * e * (0.4 + chance.y));
            let near = EYE / (EYE + o.z);
            if (length(p - o.xy * near) > 0.24 * near) { continue; }
            let yaw = e * 2.6 * (chance.x - 0.5) * 2.0;
            let pitch = e * 2.6 * (chance.y - 0.5) * 2.0;
            let ax = vec3<f32>(cos(yaw), 0.0, sin(yaw));
            let ay = vec3<f32>(sin(pitch) * sin(yaw), cos(pitch), -sin(pitch) * cos(yaw));
            let h = hit(p, o, ax, ay);
            if (h.z <= 0.0 || h.z >= nearest) { continue; }
            let q = home + h.xy;
            if (cover(q, 1.0) <= 0.0) { continue; }
            let own = piece((q + half_size()) / full * GRID);
            if (own.x != id.x || own.y != id.y) { continue; }
            nearest = h.z;
            let crack = span(t, 0.0, 0.12) * (1.0 - smoothstep(0.0, 0.05, own.z));
            let light = 1.0 + 0.35 * sin(yaw) - 0.3 * abs(sin(pitch)) + 0.35 * crack;
            out = lit(old_at(q, 0.01), light - 0.6 * crack * step(0.02, own.z));
        }
    }
    return out;
}
