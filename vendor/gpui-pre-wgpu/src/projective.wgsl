struct Projection {
    viewport: vec2<f32>,
    viewport_origin: vec2<f32>,
    origin: vec2<f32>,
    source_origin: vec2<f32>,
    source_size: vec2<f32>,
    angles: vec2<f32>,
    distance_and_depth: vec2<f32>,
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

@fragment fn fragment(input: Vertex) -> @location(0) vec4<f32> {
    return textureSample(layer, layer_sampler, input.uv);
}
