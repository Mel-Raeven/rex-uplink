// One instanced quad per cell background, glyph, decoration or cursor.
// Colours are sRGB values blended in sRGB space (a non-sRGB surface), like most terminals,
// so text weight matches Ghostty rather than looking thin.

struct Uniforms {
    screen: vec2<f32>,
    atlas: vec2<f32>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var atlas_tex: texture_2d<f32>;
@group(0) @binding(2) var atlas_samp: sampler;

struct Inst {
    @location(0) pos: vec2<f32>,
    @location(1) size: vec2<f32>,
    @location(2) uv: vec4<f32>,
    @location(3) color: vec4<f32>,
    @location(4) kind: u32,
};

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) @interpolate(flat) kind: u32,
};

const KIND_RECT: u32 = 0u;
const KIND_MASK: u32 = 1u;

@vertex
fn vs(@builtin(vertex_index) vi: u32, i: Inst) -> VOut {
    let corner = vec2<f32>(f32(vi & 1u), f32((vi >> 1u) & 1u));
    let px = i.pos + corner * i.size;
    var o: VOut;
    o.pos = vec4<f32>(px.x / u.screen.x * 2.0 - 1.0, 1.0 - px.y / u.screen.y * 2.0, 0.0, 1.0);
    o.uv = mix(i.uv.xy, i.uv.zw, corner) / u.atlas;
    o.color = i.color;
    o.kind = i.kind;
    return o;
}

@fragment
fn fs(v: VOut) -> @location(0) vec4<f32> {
    let t = textureSampleLevel(atlas_tex, atlas_samp, v.uv, 0.0);
    if v.kind == KIND_RECT {
        return vec4<f32>(v.color.rgb * v.color.a, v.color.a);
    }
    if v.kind == KIND_MASK {
        let a = t.a * v.color.a;
        return vec4<f32>(v.color.rgb * a, a);
    }
    // colour glyph (emoji): straight alpha from the atlas
    let a = t.a * v.color.a;
    return vec4<f32>(t.rgb * a, a);
}
