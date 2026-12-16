// A rounded rectangle of the blurred frame, its edge one pixel soft.
@group(0) @binding(0) var blurred: texture_2d<f32>;
struct Out {
    @builtin(position) clip: vec4<f32>,
    // From the rectangle's middle, screen px.
    @location(0) at: vec2<f32>,
    @location(1) @interpolate(flat) half: vec2<f32>,
    // Radius, alpha.
    @location(2) @interpolate(flat) shape: vec2<f32>,
}
@vertex fn vs_main(
    @builtin(vertex_index) i: u32,
    @location(0) rect: vec4<f32>,
    @location(1) params: vec4<f32>,
) -> Out {
    var corners = array<vec2<f32>, 6>(
        vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(1.0, 1.0),
        vec2(0.0, 0.0), vec2(1.0, 1.0), vec2(0.0, 1.0),
    );
    let c = corners[i];
    // A pixel past the edge, for its soft half.
    let p = mix(rect.xy - 1.0, rect.zw + 1.0, c);
    var out: Out;
    out.clip = vec4(p.x / params.z * 2.0 - 1.0, 1.0 - p.y / params.w * 2.0, 0.0, 1.0);
    out.half = (rect.zw - rect.xy) / 2.0;
    out.at = p - (rect.xy + rect.zw) / 2.0;
    out.shape = params.xy;
    return out;
}
@fragment fn fs_main(in: Out) -> @location(0) vec4<f32> {
    let q = abs(in.at) - in.half + vec2(in.shape.x);
    let away = length(max(q, vec2(0.0))) + min(max(q.x, q.y), 0.0) - in.shape.x;
    let cover = clamp(0.5 - away, 0.0, 1.0);
    let colour = textureLoad(blurred, vec2<i32>(in.clip.xy), 0).rgb;
    return vec4(colour, cover * in.shape.y);
}
