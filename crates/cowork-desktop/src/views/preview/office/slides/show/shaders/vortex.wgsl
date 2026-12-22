// Small tiles are drawn into a whirl, out of which those of the new slide come.
const TILE: f32 = 0.05;
fn held(r: f32, e: f32) -> f32 {
    // The share of its distance that something keeps. The middle goes first.
    return 1.0 - ease(e * 1.5 - r * 0.5);
}
fn whirl(r: f32, e: f32) -> f32 { return e * e * 3.5 + (1.0 - held(r, e)) * 3.2; }
fn tiles(p: vec2<f32>, center: vec2<f32>, e: f32, side: f32, is_new: bool) -> vec4<f32> {
    let d = p - center;
    let far = length(d);
    // Which distance ends up here.
    var low = 0.0;
    var high = 2.4;
    for (var i = 0; i < 12; i = i + 1) {
        let mid = (low + high) * 0.5;
        if (mid * held(mid, e) < far) { low = mid; } else { high = mid; }
    }
    let r = (low + high) * 0.5;
    let from_d = spin(d, -side * whirl(r, e)) * (r / max(far, 0.0001));
    let guess = floor((center + from_d) / TILE);
    var out = vec4<f32>(0.0);
    for (var y = -1; y <= 1; y = y + 1) {
        for (var x = -1; x <= 1; x = x + 1) {
            let id = guess + vec2<f32>(f32(x), f32(y));
            let home = (id + 0.5) * TILE;
            if (cover(home, 1.0) <= 0.0) { continue; }
            let h = home - center;
            let own = length(h);
            let keep = held(own, e);
            let angle = side * whirl(own, e);
            let at = center + spin(h, angle) * keep;
            let chance = hash1(id + 40.0);
            let size = max(keep, 0.05) * (1.0 - 0.25 * min(e * 4.0, 1.0));
            let q = spin(p - at, -angle - (1.0 - keep) * (chance - 0.5) * 6.0) / size;
            if (max(abs(q.x), abs(q.y)) > TILE * 0.505) { continue; }
            var color = old_at(home + q, 0.01);
            if (is_new) { color = new_at(home + q, 0.01); }
            out = over(lit(color, 1.0 - (1.0 - keep) * (0.2 + 0.5 * chance)) * smoothstep(0.02, 0.2, keep), out);
        }
    }
    return out;
}
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let p = place(in.uv);
    let t = progress();
    let center = -way() * half_size() * 0.5 * sin(PI * t);
    let side = select(-1.0, 1.0, way().x + way().y > 0.0);
    var out = ground(in.uv);
    if (t > 0.4) { out = over(tiles(p, center, pow(1.0 - span(t, 0.4, 1.0), 1.5), -side, true), out); }
    if (t < 0.6) { out = over(tiles(p, center, pow(span(t, 0.0, 0.6), 1.5), side, false), out); }
    return out;
}
