// Shared by all transitions that draw with a shader. The old slide is the element itself and the
// new one is the first texture. Places are measured in slide heights from the middle, right and
// down, and depth goes away from the viewer.

const PI: f32 = 3.14159265;
// How far the eye is from the slide.
const EYE: f32 = 2.5;

fn progress() -> f32 { return clamp(rune_param(0u), 0.0, 1.0); }
fn way() -> vec2<f32> { return vec2<f32>(rune_param(1u), rune_param(2u)); }
fn form() -> f32 { return rune_param(3u); }
fn moves_content() -> bool { return rune_param(4u) > 0.5; }

fn aspect() -> f32 { return u_rune.size.x / max(u_rune.size.y, 1.0); }
fn half_size() -> vec2<f32> { return vec2<f32>(aspect(), 1.0) * 0.5; }
fn pixel() -> f32 { return 1.0 / max(u_rune.pixel_size.y, 1.0); }
fn place(uv: vec2<f32>) -> vec2<f32> { return (uv - 0.5) * vec2<f32>(aspect(), 1.0); }
fn share_of(p: vec2<f32>) -> vec2<f32> { return p / vec2<f32>(aspect(), 1.0) + 0.5; }

fn ease(t: f32) -> f32 {
    let x = clamp(t, 0.0, 1.0);
    return x * x * (3.0 - 2.0 * x);
}
// How far t is on the way from a to b.
fn span(t: f32, a: f32, b: f32) -> f32 { return clamp((t - a) / (b - a), 0.0, 1.0); }

fn hash1(p: vec2<f32>) -> f32 {
    let q = fract(p * vec2<f32>(0.1031, 0.1030) + 0.37);
    let r = q + dot(q, q.yx + 33.33);
    return fract((r.x + r.y) * (r.x * 7.13 + 1.7));
}
fn hash2(p: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(hash1(p), hash1(p + vec2<f32>(17.3, 41.7)));
}

fn spin(p: vec2<f32>, angle: f32) -> vec2<f32> {
    let c = cos(angle);
    let s = sin(angle);
    return vec2<f32>(p.x * c - p.y * s, p.x * s + p.y * c);
}

fn over(top: vec4<f32>, below: vec4<f32>) -> vec4<f32> { return top + below * (1.0 - top.a); }
fn lit(c: vec4<f32>, light: f32) -> vec4<f32> {
    return vec4<f32>(min(c.rgb * light, vec3<f32>(c.a)), c.a);
}
fn paper(light: f32) -> vec4<f32> {
    return vec4<f32>(vec3<f32>(0.95, 0.95, 0.94) * clamp(light, 0.0, 1.05), 1.0);
}

// How much of a pixel at p is on the slide. far is how much smaller things are there.
fn cover(p: vec2<f32>, far: f32) -> f32 {
    let gap = half_size() - abs(p);
    return clamp(min(gap.x, gap.y) / (pixel() * max(far, 0.01)) + 0.5, 0.0, 1.0);
}
fn old_at(p: vec2<f32>, far: f32) -> vec4<f32> {
    let uv = clamp(share_of(p), vec2<f32>(0.0), vec2<f32>(1.0));
    return rune_sample(uv) * cover(p, far);
}
fn new_at(p: vec2<f32>, far: f32) -> vec4<f32> {
    let uv = clamp(share_of(p), vec2<f32>(0.0005), vec2<f32>(0.9995));
    return rune_tex0(uv) * cover(p, far);
}
// What is behind everything: the dark, or one background fading into the other.
fn ground(uv: vec2<f32>) -> vec4<f32> {
    let dark = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    if (!moves_content()) { return dark; }
    let at = clamp(uv, vec2<f32>(0.0005), vec2<f32>(0.9995));
    return over(mix(rune_tex2(at), rune_tex1(at), ease(progress())), dark);
}

// Where the line of sight through p meets a flat thing at o with the sides ax and ay. The first
// two numbers are the place on it. The third is how far away it is, or below 0 for a miss.
fn hit(p: vec2<f32>, o: vec3<f32>, ax: vec3<f32>, ay: vec3<f32>) -> vec3<f32> {
    let ray = vec3<f32>(p, EYE);
    let n = cross(ax, ay);
    let along = dot(ray, n);
    if (abs(along) < 0.0001) { return vec3<f32>(0.0, 0.0, -1.0); }
    let eye = vec3<f32>(0.0, 0.0, -EYE);
    let k = dot(o - eye, n) / along;
    if (k <= 0.02) { return vec3<f32>(0.0, 0.0, -1.0); }
    let q = eye + ray * k - o;
    return vec3<f32>(dot(q, ax), dot(q, ay), k);
}
fn faces(p: vec2<f32>, ax: vec3<f32>, ay: vec3<f32>) -> bool {
    return dot(vec3<f32>(p, EYE), cross(ax, ay)) > 0.0;
}
