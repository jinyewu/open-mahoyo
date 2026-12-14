// open-mahoyo 2D layer compositor.
// Vertices are in logical canvas pixels (1920x1080, +Y down); the render pass viewport is
// set to the letterboxed region, so the mapping to clip space is a constant.

struct VsIn {
    @location(0) pos: vec2<f32>,
    @location(1) uv: vec2<f32>,
    // Linear-space tint; alpha already multiplied by layer opacity.
    @location(2) color: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
};

const CANVAS: vec2<f32> = vec2<f32>(1920.0, 1080.0);

@vertex
fn vs_main(v: VsIn) -> VsOut {
    var o: VsOut;
    let ndc = v.pos / CANVAS * 2.0 - 1.0;
    o.clip = vec4<f32>(ndc.x, -ndc.y, 0.0, 1.0);
    o.uv = v.uv;
    o.color = v.color;
    return o;
}

@group(0) @binding(0) var t_tex: texture_2d<f32>;
@group(0) @binding(1) var s_tex: sampler;

// Textures are straight alpha; output is premultiplied so that every BlendMode
// (Normal / Add / Multiply / Screen) can be expressed with fixed-function blending.
@fragment
fn fs_main(i: VsOut) -> @location(0) vec4<f32> {
    let c = textureSample(t_tex, s_tex, i.uv) * i.color;
    return vec4<f32>(c.rgb * c.a, c.a);
}
