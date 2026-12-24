// Temporal antialiasing: a new
// picture of a view that moves, mixed into the last ones where they show the same surface.
// srgb.wgsl goes before it.

struct Motion {
    // Clip space to the scene, as this picture's camera has it.
    to_scene: mat4x4<f32>,
    // The scene to clip space, as the last one's had it.
    before: mat4x4<f32>,
    // The last one's viewer: the direction towards them (w = 0) or the eye's position (w = 1).
    eye: vec4<f32>,
    // How much the new picture counts where the last ones hold; and 1 when the camera stands
    // still, so they all do.
    share: vec4<f32>,
}

@group(0) @binding(0) var<uniform> motion: Motion;
// The new picture in sRGB, and its depths.
@group(0) @binding(1) var picture: texture_2d<f32>;
@group(0) @binding(2) var depths: texture_2d<f32>;
// The last ones in linear light, and the depths of the last.
@group(0) @binding(3) var history: texture_2d<f32>;
@group(0) @binding(4) var depths_before: texture_2d<f32>;
@group(0) @binding(5) var bilinear: sampler;

// How far in front of or behind what was seen there a point may lie, in mm.
const NEAR: f32 = 0.045;

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = select(-1.0, 3.0, i == 1u);
    let y = select(-1.0, 3.0, i == 2u);
    return vec4<f32>(x, y, 0.0, 1.0);
}

fn colour(p: vec2<i32>) -> vec4<f32> {
    let c = textureLoad(picture, p, 0);
    let a = max(c.a, 1.0 / 255.0);
    return vec4<f32>(to_linear(min(c.rgb / a, vec3<f32>(1.0))) * c.a, c.a);
}

@fragment
fn fs_carry(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(picture));
    let last = vec2<i32>(size) - 1;
    let p = vec2<i32>(at.xy);
    let now = colour(p);
    if motion.share.x >= 1.0 {
        return now;
    }
    if motion.share.y == 1.0 {
        return mix(textureLoad(history, p, 0), now, motion.share.x);
    }
    // The colours around, which what is kept has to lie between, and the nearest surface, so
    // an edge moves with what is in front.
    var lo = now;
    var hi = now;
    var depth = 1.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let q = clamp(p + vec2<i32>(x, y), vec2<i32>(0), last);
            let c = colour(q);
            lo = min(lo, c);
            hi = max(hi, c);
            depth = min(depth, textureLoad(depths, q, 0).x);
        }
    }
    // Where the last picture had it, and how deep. The background stands still.
    var was = at.xy;
    var deep = 1.0;
    var slack = 0.0;
    if depth < 1.0 {
        let clip = vec2<f32>(2.0 * at.x / size.x - 1.0, 1.0 - 2.0 * at.y / size.y);
        let there = motion.to_scene * vec4<f32>(clip, depth, 1.0);
        let point = there.xyz / there.w;
        let before = motion.before * vec4<f32>(point, 1.0);
        if before.w <= 0.0 {
            return now;
        }
        was = (vec2<f32>(before.x, -before.y) / before.w * 0.5 + 0.5) * size;
        deep = before.z / before.w;
        let towards = normalize(motion.eye.xyz - point * motion.eye.w);
        let nearer = motion.before * vec4<f32>(point + NEAR * towards, 1.0);
        slack = abs(nearer.z / nearer.w - deep);
    }
    if any(was < vec2<f32>(0.0)) || any(was >= size) {
        return now;
    }
    var front = 1.0;
    var back = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let q = clamp(vec2<i32>(was) + vec2<i32>(x, y), vec2<i32>(0), last);
            let d = textureLoad(depths_before, q, 0).x;
            front = min(front, d);
            back = max(back, d);
        }
    }
    // Something else was in front, or it was hidden: nothing of it is known.
    if deep < front - slack || deep > back + slack {
        return now;
    }
    let kept = clamp(textureSampleLevel(history, bilinear, was / size, 0.0), lo, hi);
    return mix(kept, now, motion.share.x);
}
