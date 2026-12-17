struct Projection {
    viewport: vec2<f32>,
    viewport_origin: vec2<f32>,
    origin: vec2<f32>,
    source_origin: vec2<f32>,
    source_size: vec2<f32>,
    angles: vec2<f32>,
    distance_and_depth: vec2<f32>,
    blur: f32,
    mask_radius: f32,
    mask_enabled: u32,
    pad0: u32,
    pad1: u32,
    pad2: u32,
    mask_bounds: vec4<f32>,
}

struct Vertex {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@group(0) @binding(0) var<uniform> geometry: Projection;
@group(0) @binding(1) var layer: texture_2d<f32>;
@group(0) @binding(2) var layer_sampler: sampler;

@vertex fn vertex(@builtin(vertex_index) index: u32) -> Vertex {
    let corner = array(vec2(0., 0.), vec2(1., 0.), vec2(0., 1.), vec2(1., 1.))[index];
    let sample_px = geometry.source_origin + corner * geometry.source_size;
    let p = sample_px - geometry.origin;
    let s = sin(geometry.angles);
    let c = cos(geometry.angles);
    let z = s.x * p.y - c.x * s.y * p.x - geometry.distance_and_depth.y;
    let w = 1.0 - z / geometry.distance_and_depth.x;
    let camera = vec2(c.y * p.x, c.x * p.y + s.x * s.y * p.x);
    let screen = camera + w * (geometry.origin - geometry.viewport_origin);
    let clip = screen / geometry.viewport * vec2(2., -2.) + vec2(-w, w);
    return Vertex(vec4(clip, 0., w), corner);
}

// Tent kernel weights for a five tap axis: 1, 4, 6, 4, 1.
fn kernel_weight(index: i32) -> f32 {
    var weights = array<f32, 5>(1., 4., 6., 4., 1.);
    return weights[index + 2] / 16.;
}

// Sample the layer with a bounded blur. The layer holds premultiplied
// colours, so averaging the samples keeps that alpha correct.
fn sample_blurred(uv: vec2<f32>) -> vec4<f32> {
    if (geometry.blur <= 0.0) {
        return textureSampleLevel(layer, layer_sampler, uv, 0.0);
    }
    let step = vec2<f32>(geometry.blur * 0.5) / geometry.source_size;
    var total = vec4<f32>(0.0);
    var weights = 0.0;
    for (var y = -2; y <= 2; y = y + 1) {
        for (var x = -2; x <= 2; x = x + 1) {
            let weight = kernel_weight(x) * kernel_weight(y);
            let offset = vec2<f32>(f32(x), f32(y)) * step;
            total = total + textureSampleLevel(layer, layer_sampler, uv + offset, 0.0) * weight;
            weights = weights + weight;
        }
    }
    return total / weights;
}

// Coverage of one rounded face, in source pixels.
fn mask_coverage(uv: vec2<f32>) -> f32 {
    let point = uv * geometry.source_size;
    let lower = geometry.mask_bounds.xy;
    let upper = geometry.mask_bounds.zw;
    let center = (lower + upper) * 0.5;
    let half = max((upper - lower) * 0.5, vec2<f32>(0.0));
    let radius = min(max(geometry.mask_radius, 0.0), min(half.x, half.y));
    let q = abs(point - center) - half + vec2<f32>(radius);
    let distance = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - radius;
    return 1.0 - smoothstep(-0.5, 0.5, distance);
}

@fragment fn fragment(input: Vertex) -> @location(0) vec4<f32> {
    var color = sample_blurred(input.uv);
    if (geometry.mask_enabled != 0u) {
        let coverage = mask_coverage(input.uv);
        color = vec4<f32>(color.rgb * coverage, color.a * coverage);
    }
    return color;
}
