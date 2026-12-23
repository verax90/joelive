// Un rectángulo con textura y, si la fuente los lleva, sus efectos (`Fx`).
struct U {
    dst: vec4<f32>, uv: vec4<f32>, color: vec4<f32>,
    shape: vec4<f32>, border: vec4<f32>, adjust: vec4<f32>, mode: vec4<f32>,
};
@group(0) @binding(0) var<uniform> u: U;
@group(1) @binding(0) var t: texture_2d<f32>;
@group(1) @binding(1) var s: sampler;

struct V { @builtin(position) pos: vec4<f32>, @location(0) at: vec2<f32> };

@vertex fn vs(@builtin(vertex_index) i: u32) -> V {
    var corners = array<vec2<f32>, 6>(
        vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(0.0, 1.0),
        vec2(0.0, 1.0), vec2(1.0, 0.0), vec2(1.0, 1.0),
    );
    let c = corners[i];
    var o: V;
    o.pos = vec4(mix(u.dst.x, u.dst.z, c.x), mix(u.dst.y, u.dst.w, c.y), 0.0, 1.0);
    o.at = c;
    return o;
}

// La imagen (premultiplicada) en `at`, de 0 a 1 dentro de la zona recortada.
fn image(at: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(t, s, mix(u.uv.xy, u.uv.zw, clamp(at, vec2(0.0), vec2(1.0))), 0.0);
}

fn hash(p: vec2<f32>) -> f32 {
    let q = fract(p * vec2(0.1031, 0.1030));
    let d = dot(q, q.yx + 33.33);
    return fract((q.x + q.y + d) * (d + 1.7));
}

// Distancia al borde de la forma (negativa por dentro), en píxeles de lienzo.
fn edge(p: vec2<f32>) -> f32 {
    let r = u.shape.z;
    let q = abs(p - u.shape.xy * 0.5) - u.shape.xy * 0.5 + r;
    return length(max(q, vec2(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

fn luma(c: vec3<f32>) -> f32 { return dot(c, vec3(0.2126, 0.7152, 0.0722)); }

fn adjusted(color: vec3<f32>) -> vec3<f32> {
    let warm = u.adjust.w;
    var c = color * vec3(1.0 + 0.22 * warm, 1.0 + 0.03 * warm, 1.0 - 0.22 * warm);
    c = pow(clamp(c, vec3(0.0), vec3(1.0)), vec3(exp2(-1.3 * u.adjust.x)));
    let k = u.adjust.y;
    c = (c - 0.5) * (1.0 + k * select(0.7, 1.0, k > 0.0)) + 0.5;
    c = mix(vec3(luma(c)), c, 1.0 + u.adjust.z);
    return clamp(c, vec3(0.0), vec3(1.0));
}

// Rojo, verde y azul leídos en sitios distintos, sin premultiplicar.
fn split(at: vec2<f32>, by: vec2<f32>) -> vec4<f32> {
    let m = image(at);
    let r = image(at - by);
    let b = image(at + by);
    return vec4(r.r / max(r.a, 0.001), m.g / max(m.a, 0.001), b.b / max(b.a, 0.001), m.a);
}

fn styled(at: vec2<f32>, look: i32, time: f32) -> vec4<f32> {
    let size = u.shape.xy;
    var c: vec4<f32>;
    if look == 4 {
        // Celdas cuadradas: unas 96 a lo ancho de la fuente.
        let cell = max(size.x / 96.0, 2.0);
        let middle = (floor(at * size / cell) + 0.5) * cell / size;
        let half = cell * 0.25 / size;
        let sum = image(middle - half) + image(middle + half)
            + image(middle + vec2(half.x, -half.y)) + image(middle + vec2(-half.x, half.y));
        c = vec4(sum.rgb / max(sum.a, 0.001), sum.a * 0.25);
    } else if look == 3 {
        // Cinta: bandas que tiemblan, color corrido hacia un lado.
        let row = floor(at.y * 240.0);
        let tick = floor(time * 24.0);
        let band = smoothstep(0.93, 1.0, sin(at.y * 5.0 - time * 0.9));
        let shift = (hash(vec2(row, tick)) - 0.5) * (0.0015 + 0.03 * band);
        c = split(at + vec2(shift, 0.0), vec2(0.0035, 0.0));
    } else if look == 5 {
        // A ratos, franjas desplazadas y los colores separados.
        let tick = floor(time * 14.0);
        let burst = step(0.62, hash(vec2(floor(time * 2.3), 7.0)));
        let row = floor(at.y * (6.0 + 22.0 * hash(vec2(tick, 3.0))));
        let hit = step(0.72, hash(vec2(row, tick))) * burst;
        let shift = (hash(vec2(row, tick + 11.0)) - 0.5) * 0.24 * hit;
        c = split(at + vec2(shift, 0.0), vec2(0.0025 + 0.012 * burst * hash(vec2(tick, 5.0)), 0.0));
    } else {
        let m = image(at);
        c = vec4(m.rgb / max(m.a, 0.001), m.a);
    }
    var rgb = adjusted(c.rgb);
    if look == 1 {
        rgb = vec3(luma(rgb));
    } else if look == 2 {
        rgb = min(luma(rgb) * vec3(1.12, 0.95, 0.72) + vec3(0.04, 0.02, 0.0), vec3(1.0));
    } else if look == 3 {
        let line = 0.92 + 0.08 * sin(at.y * size.y * 1.5708);
        let noise = (hash(floor(at * size * 0.5) + vec2(fract(time) * 913.0, fract(time * 1.7) * 577.0)) - 0.5) * 0.1;
        rgb = clamp((mix(vec3(luma(rgb)), rgb, 0.82) * 0.92 + 0.04) * line + noise, vec3(0.0), vec3(1.0));
    } else if look == 4 {
        // Pocos tonos por canal, como una consola antigua.
        rgb = floor(rgb * 7.0 + 0.5) / 7.0;
    }
    return vec4(rgb, c.a);
}

@fragment fn fs(v: V) -> @location(0) vec4<f32> {
    let mode = i32(u.mode.x);
    if mode == 0 {
        return image(v.at) * u.color;
    }
    let blur = u.mode.w;
    if mode >= 2 {
        // El rectángulo de la sombra es la forma más `blur * 1.5` por cada lado.
        let p = v.at * (u.shape.xy + blur * 3.0) - blur * 1.5;
        if mode == 2 {
            return vec4(0.0, 0.0, 0.0, (1.0 - smoothstep(-blur, blur * 1.4, edge(p))) * u.color.a);
        }
        var sum = 0.0;
        for (var i = 0; i < 24; i++) {
            let r = sqrt((f32(i) + 0.5) / 24.0) * blur;
            let a = f32(i) * 2.39996;
            let q = (p + vec2(cos(a), sin(a)) * r) / u.shape.xy;
            let inside = all(q >= vec2(0.0)) && all(q <= vec2(1.0));
            sum += select(0.0, image(q).a, inside);
        }
        return vec4(0.0, 0.0, 0.0, sum / 24.0 * u.color.a);
    }
    let d = edge(v.at * u.shape.xy);
    let c = styled(v.at, i32(u.mode.y), u.mode.z);
    var out = vec4(c.rgb * c.a, c.a);
    let width = u.shape.w;
    if width > 0.0 {
        out = mix(out, vec4(u.border.rgb, 1.0), smoothstep(-0.7, 0.7, d + width));
    }
    // Sin esquinas redondas el borde del rectángulo ya es exacto.
    let cover = select(1.0, 1.0 - smoothstep(-0.7, 0.7, d), u.shape.z > 0.0);
    return out * cover * u.color;
}
