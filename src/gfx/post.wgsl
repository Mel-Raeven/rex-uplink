// Signal post-processing: the UI is drawn into `scene`; `glow` is a blurred bright-pass of
// it at half resolution; `fs_post` composites both onto the screen with the CRT treatment
// and the animated effect regions (CRT open, scan bar, glitch, flash).
//
// With curvature 0, every screen pixel samples exactly one scene pixel centre, so text
// stays as sharp as it was drawn; only colour is changed.

struct Region {
    // x, y, w, h in pixels
    rect: vec4<f32>,
    // kind, progress 0..1, seed, intensity
    p: vec4<f32>,
};

struct Post {
    // screen w, h, time (s), scale
    head: vec4<f32>,
    // scanline strength, glow strength, curvature, chromatic aberration (px)
    crt: vec4<f32>,
    accent: vec4<f32>,
    accent2: vec4<f32>,
    info: vec4<f32>,
    hidden: vec4<f32>,
    // cell w, cell h, region count, vignette
    cell: vec4<f32>,
    // cursor trail (see trail_alpha): rects in y-up pixels, then progress and on/off
    cursor: vec4<f32>,
    cursor_prev: vec4<f32>,
    trail: vec4<f32>,
    regions: array<Region, 16>,
};

@group(0) @binding(0) var<uniform> u: Post;
@group(0) @binding(1) var scene: texture_2d<f32>;
@group(0) @binding(2) var glow: texture_2d<f32>;
@group(0) @binding(3) var samp: sampler;

const CRT_OPEN: u32 = 1u;
const SCAN_RIGHT: u32 = 2u;
const SCAN_DOWN: u32 = 3u;
const GLITCH: u32 = 4u;
const FLASH: u32 = 5u;
const ALARM: u32 = 6u;

@vertex
fn vs_full(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    // one triangle covering the screen
    let x = f32((vi << 1u) & 2u);
    let y = f32(vi & 2u);
    return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

fn hash3(a: u32, b: u32, c: u32) -> u32 {
    var h = a * 0x9E3779B1u ^ b * 0x85EBCA77u ^ c * 0xC2B2AE3Du;
    h ^= h >> 15u;
    h *= 0x2C1B3C6Du;
    h ^= h >> 12u;
    h *= 0x297A2D39u;
    return h ^ (h >> 15u);
}

fn unit(h: u32) -> f32 {
    return f32(h & 0xffffu) / 65535.0;
}

fn luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.299, 0.587, 0.114));
}

fn sample_scene(p: vec2<f32>) -> vec3<f32> {
    return textureSampleLevel(scene, samp, p / u.head.xy, 0.0).rgb;
}

// ---- glow: bright-pass + blur, rendered at half resolution ----------------------------------

@fragment
fn fs_glow(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = pos.xy * 2.0; // half-res target -> scene pixels
    let r = 2.5 * u.head.w;
    var acc = vec3<f32>(0.0);
    var wsum = 0.0;
    for (var j = -3; j <= 3; j++) {
        for (var i = -3; i <= 3; i++) {
            let d = vec2<f32>(f32(i), f32(j));
            let w = exp(-dot(d, d) / 6.0);
            let c = sample_scene(p + d * r);
            acc += c * smoothstep(0.30, 0.85, luma(c)) * w;
            wsum += w;
        }
    }
    return vec4<f32>(acc / wsum, 1.0);
}

// ---- composite ---------------------------------------------------------------------------------

fn expo_out(t: f32) -> f32 {
    return select(1.0 - pow(2.0, -10.0 * t), 1.0, t >= 1.0);
}

fn quad_in_out(t: f32) -> f32 {
    return select(1.0 - pow(-2.0 * t + 2.0, 2.0) / 2.0, 2.0 * t * t, t < 0.5);
}

fn inside(p: vec2<f32>, r: vec4<f32>) -> bool {
    return p.x >= r.x && p.y >= r.y && p.x < r.x + r.z && p.y < r.y + r.w;
}

// ---- cursor trail: a port of Ghostty's cursor_smear.glsl -------------------------------------
// A hexagon joins the cursor's old and new cells; its trailing corner catches up with ease-out
// over the animation. Coordinates are pixels with y pointing up, as in the original.

fn ease_cubic(x: f32) -> f32 {
    let t = 1.0 - x;
    return 1.0 - t * t * t;
}

fn sd_hexagon(p: vec2<f32>, verts: array<vec2<f32>, 6>) -> f32 {
    var v = verts;
    var min_d = 1e20;
    var inside = 1.0;
    for (var i = 0; i < 6; i++) {
        let a = v[i];
        let b = v[(i + 1) % 6];
        let edge = b - a;
        let pa = p - a;
        let t = clamp(dot(pa, edge) / dot(edge, edge), 0.0, 1.0);
        let diff = pa - edge * t;
        min_d = min(min_d, dot(diff, diff));
        inside = min(inside, step(0.0, edge.x * pa.y - edge.y * pa.x));
    }
    let d = sqrt(max(min_d, 0.0));
    return mix(d, -d, inside);
}

fn sd_rect(p: vec2<f32>, center: vec2<f32>, half_size: vec2<f32>) -> f32 {
    let d = abs(p - center) - half_size;
    return length(max(d, vec2<f32>(0.0))) + min(max(d.x, d.y), 0.0);
}

// How much of the trail covers pixel `p` (y-up), 0 outside the trail or on the cursor itself.
fn trail_alpha(p: vec2<f32>) -> f32 {
    let progress = u.trail.x;
    if u.trail.y < 0.5 || progress >= 1.0 {
        return 0.0;
    }
    let cur = u.cursor.xy;
    let prev = u.cursor_prev.xy;
    let cs = u.cursor.zw;
    let ps = u.cursor_prev.zw;
    // quad corners: top-left, top-right, bottom-left, bottom-right
    let c_tl = cur;
    let c_tr = cur + vec2<f32>(cs.x, 0.0);
    let c_bl = cur - vec2<f32>(0.0, cs.y);
    let c_br = cur + vec2<f32>(cs.x, -cs.y);
    let p_tl = prev;
    let p_tr = prev + vec2<f32>(ps.x, 0.0);
    let p_bl = prev - vec2<f32>(0.0, ps.y);
    let p_br = prev + vec2<f32>(ps.x, -ps.y);
    let sel = step(vec2<f32>(0.0), cur - prev);
    // corners facing the movement, counter-clockwise
    let c1 = mix(mix(c_tr, c_tl, sel.x), mix(c_br, c_bl, sel.x), sel.y);
    let c2 = mix(mix(c_tl, c_bl, sel.x), mix(c_tr, c_br, sel.x), sel.y);
    let c3 = mix(mix(c_br, c_tr, sel.x), mix(c_bl, c_tl, sel.x), sel.y);
    let c4 = mix(mix(c_bl, c_br, sel.x), mix(c_tl, c_tr, sel.x), sel.y);
    let q1 = mix(mix(p_tr, p_tl, sel.x), mix(p_br, p_bl, sel.x), sel.y);
    let q2 = mix(mix(p_tl, p_bl, sel.x), mix(p_tr, p_br, sel.x), sel.y);
    let q3 = mix(mix(p_br, p_tr, sel.x), mix(p_bl, p_tl, sel.x), sel.y);
    let eased = ease_cubic(progress);
    let eased2 = ease_cubic(min(progress * 2.0, 1.0));
    let t1 = mix(q1, c1, eased);
    let t2 = mix(q2, c2, eased2);
    let t3 = mix(q3, c3, eased2);
    let sd = sd_hexagon(p, array<vec2<f32>, 6>(t1, t2, c2, c4, c3, t3));
    let alpha = 1.0 - smoothstep(-1.0, 1.0, sd);
    let on_cursor = sd_rect(p, cur + vec2<f32>(cs.x, -cs.y) * 0.5, cs * 0.5) <= 0.0;
    return select(alpha, 0.0, on_cursor);
}

@fragment
fn fs_post(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let size = u.head.xy;
    let scale = u.head.w;
    let cw = u.cell.x;
    let ch = u.cell.y;

    // Barrel curvature (off by default; see crt.z).
    let c = pos.xy / size - 0.5;
    let r2 = dot(c, c);
    let uv = 0.5 + c * (1.0 + u.crt.z * r2);
    if any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    var p = select(uv * size, pos.xy, u.crt.z == 0.0);

    // -- region effects that move or hide pixels, evaluated before sampling
    var hidden = 0.0;
    // Static aberration only toward the corners, so 1px lines and text stay clean in the middle.
    var aberr = u.crt.w * smoothstep(0.08, 0.5, r2) * 2.0;
    var gtint = vec4<f32>(0.0); // glitch colour, weighted by the brightness of what tore
    var tint = vec4<f32>(0.0); // rgb added on top, a = mix amount toward rgb
    var add = vec3<f32>(0.0);
    let n = u32(u.cell.z);
    for (var i = 0u; i < n; i++) {
        let rg = u.regions[i];
        let kind = u32(rg.p.x);
        let t = clamp(rg.p.y, 0.0, 1.0);
        let seed = u32(rg.p.z);
        let k = rg.p.w;
        if !inside(p, rg.rect) {
            continue;
        }
        let local = (p - rg.rect.xy) / rg.rect.zw;
        switch kind {
            case 1u: { // CRT_OPEN: a bright line that opens into the area
                let a = expo_out(t);
                let half = a * 0.5;
                let hw = min(a * 3.0, 1.0) * 0.5;
                let dy = abs(local.y - 0.5);
                let dx = abs(local.x - 0.5);
                let line = (1.5 * scale) / rg.rect.w;
                if dx > hw || dy > half + line {
                    hidden = 1.0;
                } else if dy > half - line && a < 0.97 {
                    tint = vec4<f32>(u.accent.rgb, 1.0);
                } else {
                    add += u.accent.rgb * (1.0 - a) * 0.35;
                }
            }
            case 2u, 3u: { // SCAN: a solid bar sweeps across, revealing with a glowing trail
                let horiz = kind == SCAN_RIGHT;
                let len = select(rg.rect.w, rg.rect.z, horiz);
                let along = select(p.y - rg.rect.y, p.x - rg.rect.x, horiz);
                let bar = select(ch * 0.5, cw, horiz);
                let trail = select(ch * 3.0, cw * 12.0, horiz);
                let head = quad_in_out(t) * (len + bar + trail);
                let d = head - along;
                if d < 0.0 {
                    hidden = 1.0;
                } else if d < bar {
                    tint = vec4<f32>(u.accent.rgb, 1.0);
                } else if d < bar + trail {
                    let kk = 1.0 - (d - bar) / trail;
                    tint = vec4<f32>(u.accent.rgb, max(tint.a, kk * kk * 0.45));
                    aberr += kk * 2.0 * scale;
                }
            }
            case 4u: { // GLITCH: rows tear sideways with colour split, settling
                let strength = pow(1.0 - t, 1.4) * k;
                let tick = u32(t * 24.0);
                let row = u32(max(p.y - rg.rect.y, 0.0) / max(ch * 0.5, 1.0));
                if unit(hash3(row, tick, seed)) < strength * 0.6 {
                    let shift = f32(i32(hash3(row, tick, seed ^ 0x55u) % 9u) - 4) * cw * 0.6;
                    p.x -= shift;
                    aberr += strength * 4.0 * scale;
                    let pick = (hash3(row, tick, seed ^ 0x77u) & 1u) == 0u;
                    let tc = select(u.info.rgb, u.accent2.rgb, pick);
                    gtint = vec4<f32>(tc, max(gtint.a, strength));
                }
            }
            case 5u: { // FLASH
                add += u.accent.rgb * pow(1.0 - t, 2.0) * 0.30 * k;
            }
            case 6u: { // ALARM (bell): pink flash with a quick double pulse
                let pulse = abs(sin(t * 6.2832));
                add += u.accent2.rgb * pow(1.0 - t, 1.5) * 0.35 * pulse * k;
            }
            default: {}
        }
    }

    // -- sample with chromatic aberration growing toward the edges
    let ab = vec2<f32>(aberr, 0.0);
    var col = vec3<f32>(
        sample_scene(p + ab).r,
        sample_scene(p).g,
        sample_scene(p - ab).b,
    );

    // cursor trail, in the cursor colour pushed toward full saturation (as Ghostty's does)
    let ta = trail_alpha(vec2<f32>(p.x, size.y - p.y));
    if ta > 0.0 {
        let gray = luma(u.accent.rgb);
        let vivid = clamp(mix(vec3<f32>(gray), u.accent.rgb, 1.8), vec3<f32>(0.0), vec3<f32>(1.0));
        col = mix(col, vivid, ta);
    }

    // phosphor glow
    col += textureSampleLevel(glow, samp, p / size, 0.0).rgb * u.crt.y;

    // scanlines: a soft dark band every 3 device-independent pixels
    let period = 3.0 * scale;
    let s = 0.5 + 0.5 * cos(pos.y * 6.2832 / period);
    col *= 1.0 - u.crt.x * (1.0 - s);

    // vignette
    col *= 1.0 - u.cell.w * smoothstep(0.15, 0.75, r2 * 2.0);

    col += add;
    col = mix(col, gtint.rgb, gtint.a * (0.06 + 0.7 * smoothstep(0.05, 0.6, luma(col))));
    col = mix(col, tint.rgb, tint.a);
    col = mix(col, u.hidden.rgb, hidden);
    return vec4<f32>(col, 1.0);
}
