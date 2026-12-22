// The slide fans out into cards that close again as the new one.
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let p = place(in.uv);
    let t = progress();
    let open = sin(PI * ease(t));
    var out = ground(in.uv);
    // From the outside in, so that the middle card is on top.
    for (var ring = 3; ring >= 0; ring = ring - 1) {
        for (var i = 0; i < 2; i = i + 1) {
            if (ring == 0 && i == 1) { continue; }
            let n = f32(ring) * (f32(i) * 2.0 - 1.0);
            let turn = (n * 0.34 + (t - 0.5) * 1.2) * open;
            let o = vec3<f32>(n * 0.46 * open, 0.0, (0.75 + 0.3 * abs(n)) * open);
            let h = hit(p, o, vec3<f32>(cos(turn), 0.0, sin(turn)), vec3<f32>(0.0, 1.0, 0.0));
            if (h.z <= 0.0) { continue; }
            let swap = ease(span(t, 0.3 + 0.05 * (n + 3.0) * 0.6, 0.55 + 0.05 * (n + 3.0) * 0.6));
            let color = mix(old_at(h.xy, h.z), new_at(h.xy, h.z), swap);
            var seen = min(open * 2.0, 1.0) * (0.8 - 0.12 * abs(n));
            if (ring == 0) { seen = 1.0 - 0.12 * open; }
            out = over(lit(color, 1.0 - 0.12 * abs(n) * open) * seen, out);
        }
    }
    return out;
}
