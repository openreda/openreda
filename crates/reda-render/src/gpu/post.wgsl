// What is done to a finished 3D picture, a full-screen triangle at a time:
// adding up supersampled pictures in
// linear light, sharpening their mean, and FXAA. srgb.wgsl goes before it. Pictures are premultiplied by alpha.

@group(0) @binding(0) var picture: texture_2d<f32>;
@group(0) @binding(1) var bilinear: sampler;

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = select(-1.0, 3.0, i == 1u);
    let y = select(-1.0, 3.0, i == 2u);
    return vec4<f32>(x, y, 0.0, 1.0);
}

fn texel(at: vec4<f32>) -> vec4<f32> {
    return textureLoad(picture, vec2<i32>(at.xy), 0);
}

// An sRGB picture in linear light: a sample to add up, or what an sRGB target stores.
@fragment
fn fs_decode(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let c = texel(at);
    let a = max(c.a, 1.0 / 255.0);
    return vec4<f32>(to_linear(min(c.rgb / a, vec3<f32>(1.0))) * c.a, c.a);
}

fn encoded(c: vec4<f32>) -> vec4<f32> {
    let a = max(c.a, 1.0 / 1024.0);
    return vec4<f32>(to_srgb(c.rgb / a) * c.a, c.a);
}

// A picture in linear light back in sRGB.
@fragment
fn fs_encode(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    return encoded(texel(at));
}

// How much of a pixel's difference from its four neighbours sharpening adds.
const SHARPEN: f32 = 0.45;

fn beside(at: vec4<f32>, x: i32, y: i32) -> vec4<f32> {
    let last = vec2<i32>(textureDimensions(picture)) - 1;
    let p = clamp(vec2<i32>(at.xy) + vec2<i32>(x, y), vec2<i32>(0), last);
    return encoded(textureLoad(picture, p, 0));
}

// The same, sharpened. No pixel gets brighter or darker than all of those beside it, so an
// edge gets no halo.
@fragment
fn fs_sharpen(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let c = encoded(texel(at));
    let w = beside(at, -1, 0);
    let e = beside(at, 1, 0);
    let n = beside(at, 0, -1);
    let s = beside(at, 0, 1);
    let sharp = c + SHARPEN * (c - 0.25 * (w + e + n + s));
    let lo = min(c, min(min(w, e), min(n, s)));
    let hi = max(c, max(max(w, e), max(n, s)));
    return clamp(sharp, lo, hi);
}

fn seen_at(p: vec2<f32>) -> vec4<f32> {
    let size = vec2<f32>(textureDimensions(picture));
    return textureSampleLevel(picture, bilinear, p / size, 0.0);
}

// How bright a pixel is. A clear one counts as darker than black, so a part's outline is
// an edge on a transparent background too.
fn brightness(c: vec4<f32>) -> f32 {
    return dot(c.rgb, vec3<f32>(0.299, 0.587, 0.114)) + c.a - 1.0;
}

// Fast approximate antialiasing: where the corners around a pixel differ enough, it is
// averaged along the edge between them.
@fragment
fn fs_fxaa(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let p = at.xy;
    let here = texel(at);
    let nw = brightness(seen_at(p + vec2<f32>(-1.0, -1.0)));
    let ne = brightness(seen_at(p + vec2<f32>(1.0, -1.0)));
    let sw = brightness(seen_at(p + vec2<f32>(-1.0, 1.0)));
    let se = brightness(seen_at(p + vec2<f32>(1.0, 1.0)));
    let middle = brightness(here);
    let lo = min(middle, min(min(nw, ne), min(sw, se)));
    let hi = max(middle, max(max(nw, ne), max(sw, se)));
    if hi - lo < max(0.0312, hi * 0.125) {
        return here;
    }
    let across = vec2<f32>(sw + se - nw - ne, nw + sw - ne - se);
    let soften = max((nw + ne + sw + se) * 0.03125, 0.0078125);
    let scale = 1.0 / (min(abs(across.x), abs(across.y)) + soften);
    let along = clamp(across * scale, vec2<f32>(-8.0), vec2<f32>(8.0));
    let near = 0.5 * (seen_at(p - along / 6.0) + seen_at(p + along / 6.0));
    let far = 0.5 * near + 0.25 * (seen_at(p - along * 0.5) + seen_at(p + along * 0.5));
    let reached = brightness(far);
    // Too far along: it met another edge.
    if reached < lo || reached > hi {
        return near;
    }
    return far;
}
