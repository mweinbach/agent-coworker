// Rune element shader: the first two uniforms hold style/look/theme/padding
// and radius/strength/period/mono. The remaining eight are sRGB palette stops.
const SMALL = 0u;
const MEDIUM = 1u;
const LINE = 2u;
const OUTSIDE = 4u;
const TAU = 6.28318530718;

fn palette(position: f32) -> vec3<f32> {
    let f = fract(position) * 8.0;
    let i = u32(f);
    return mix(u_rune.params[2u+i].rgb, u_rune.params[2u+((i+1u)%8u)].rgb, smoothstep(0.0, 1.0, fract(f)));
}

fn grain(cell: vec2<f32>) -> f32 {
    var v = fract(cell.xyx * vec3<f32>(0.1031, 0.1030, 0.0973));
    v += dot(v, v.yzx + 33.33);
    return fract((v.x + v.y) * v.z);
}

@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let config = u_rune.params[0];
    let style = u32(config.x);
    let dither = config.y > 0.0;
    let dark = config.z > 0.0;
    let outside = style == OUTSIDE;
    let options = u_rune.params[1];
    let half_size = u_rune.size * 0.5 - config.w;
    let radius = min(options.x, min(half_size.x, half_size.y));
    let pixel = select(1.0, 1.25, outside);
    let pos = in.uv * u_rune.size;
    let cell = floor(pos / pixel);
    let p = select(pos, (cell + 0.5) * pixel, dither) - 0.5 * u_rune.size;
    let q = abs(p) - half_size + radius;
    let sdf = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - radius;
    let depth = select(-sdf, sdf + 0.8, outside);
    let aa = 0.5 / u_rune.scale;
    let fade = select(1.0, 1.0 - smoothstep(12.0, 26.0, depth), outside);
    let mask = smoothstep(-aa, aa, depth) * fade;
    let stroke = 1.0 - smoothstep(1.0-aa, 1.0+aa, depth);
    let time = u_rune.time;
    let phase = time / options.z;
    let angle = atan2(p.y, p.x + 0.0001) / TAU;
    let around = atan2(p.y / half_size.y, (p.x + 0.0001) / half_size.x) / TAU + 0.375;
    var color_at = around;
    var light = 1.0;
    var spread = 8.0;
    var highlight = 0.0;

    if style <= MEDIUM {
        // Traveling conic mask with a sharp leading highlight and a long tail.
        let a = fract(angle + 0.25 - phase);
        let small = style == SMALL;
        light = smoothstep(select(0.30, 0.22, small), select(0.52, 0.46, small), a)
            * (1.0 - smoothstep(0.80, 0.96, a));
        highlight = exp(-pow(abs(a - 0.69) * 18.0, 2.0));
        spread = select(10.0, 5.0, small) * (0.6 + 0.4 * highlight);
        color_at += 0.065 * sin(time * 1.5);
    } else if style == LINE {
        // Bottom-edge sweep, changing width and rising rays at its brightest point.
        let x = 0.88 * (fract(phase + 0.5) - 0.5);
        let dx = p.x - x * half_size.x * 2.0;
        let width = (1.5 - 2.2 * abs(x)) * min(64.0, half_size.x);
        let foot = half_size.y - p.y;
        light = exp(-pow(abs(dx) / width, 2.0)) * (1.0 - smoothstep(0.26, 0.44, abs(x)))
            * (1.0 - smoothstep(0.0, 28.0, foot));
        highlight = exp(-abs(dx)*0.16 - foot*0.32);
        spread = 7.0 + 5.0 * pow(abs(cos(dx*0.28 + time)), 8.0);
        color_at = 0.8 + dx * 0.0035 + 0.08 * sin(time);
    } else {
        // Pulse: distinct lobes breathe at different rates, without rotating the mask.
        let breath = 0.5 + 0.5 * cos(TAU * phase);
        let lobe = 0.5 + 0.5 * sin(around * TAU * 3.0 + sin(phase * 3.7));
        light = 0.34 + 0.42 * breath + 0.24 * lobe;
        spread = select(7.0, 10.0, outside) * (0.45 + 0.45 * breath + 0.3 * lobe);
        color_at += time / select(16.0, 14.0, outside);
    }

    var rgb = palette(select(color_at, around, options.w > 0.0));
    if options.w > 0.0 {
        rgb = select(1.0 - rgb, rgb * 1.4, dark);
    } else {
        rgb = rgb * select(0.86, 1.28, dark);
    }
    rgb = mix(rgb, vec3<f32>(select(0.1, 1.0, dark)), 0.55 * highlight);
    let halo = exp(-max(depth, 0.0) / spread);
    var alpha = light * (0.84 * stroke + halo * select(0.39, 0.55, outside));
    if dither {
        // Screen-space square grains, with drifting sparse dust beyond the core.
        let dust = grain(cell + floor(normalize(p + 0.001) * time * select(3.0, -5.0, outside)));
        let density = light * (0.88 * stroke + 0.56 * halo + 0.12 * dust * sqrt(halo));
        let threshold = grain(cell) * 0.94;
        alpha = smoothstep(threshold, threshold + 0.06, density) * (0.45 + 0.55 * halo);
    }
    return rune_from_srgb(vec4<f32>(rgb, mask * options.y * min(1.0, alpha)));
}
