// Text, marks and bands printed on the parts:
// part of the 3D shader. It lies in the
// surface itself: a fragment on the face a line is printed on finds how much of its pixel
// the letters cover. Lengths along a line are in capital heights. gpu/mesh/prints.rs writes
// what is read here.

// Records of four words, the textures' too (relief.wgsl). The first says how letters' cells are made: texels to a capital
// height, the furthest distance told apart, and the texels round a letter.
@group(1) @binding(1) var prints: texture_2d<u32>;

// How far from its face a print still shows, in millimetres: what rounding leaves.
const PRINT_REACH: f32 = 0.002;
// How far from a cylinder of radius 1 mm its print still shows, over that: what the chords of
// its mesh and the search down its relief leave. Its ink was checked to lie on one wall, so
// this only tells that from a wall inside it.
const ROUND_REACH: f32 = 0.02;

fn print_record(i: u32) -> vec4<u32> {
    let width = textureDimensions(prints).x;
    return textureLoad(prints, vec2<u32>(i % width, i / width), 0);
}

fn print_reals(i: u32) -> vec4<f32> {
    return bitcast<vec4<f32>>(print_record(i));
}

// A pixel on a line: its centre, and how far one goes along each of its sides.
struct Footprint {
    at: vec2<f32>,
    across: vec2<f32>,
    along: vec2<f32>,
}

// The area under x held to a half either way, from 0 to `x`.
fn held(x: f32) -> f32 {
    let a = abs(x);
    return select(0.5 * a - 0.125, 0.5 * a * a, a < 0.5);
}

// What the edge from `a` to `b` adds to the ink in the unit square round 0: the area
// between it and the square's middle line.
fn beside_edge(a: vec2<f32>, b: vec2<f32>) -> f32 {
    let from_y = clamp(a.y, -0.5, 0.5);
    let to_y = clamp(b.y, -0.5, 0.5);
    let rise = to_y - from_y;
    if rise == 0.0 {
        return 0.0;
    }
    let slope = (b.x - a.x) / (b.y - a.y);
    let from_x = a.x + (from_y - a.y) * slope;
    let to_x = a.x + (to_y - a.y) * slope;
    if min(from_x, to_x) >= 0.5 {
        return 0.5 * rise;
    }
    if max(from_x, to_x) <= -0.5 {
        return -0.5 * rise;
    }
    let run = to_x - from_x;
    if abs(run) < 0.01 {
        return clamp(0.5 * (from_x + to_x), -0.5, 0.5) * rise;
    }
    return rise * (held(to_x) - held(from_x)) / run;
}

// How much of the pixel a letter covers, exactly, from its outline.
fn outline_cover(places: vec4<u32>, p: Footprint) -> f32 {
    let area = p.across.x * p.along.y - p.across.y * p.along.x;
    if area == 0.0 {
        return 0.0;
    }
    let to_x = vec2<f32>(p.along.y, -p.along.x) / area;
    let to_y = vec2<f32>(-p.across.y, p.across.x) / area;
    var sum = 0.0;
    for (var k = 0u; k < places.y; k++) {
        let edge = print_reals(places.x + k);
        let a = edge.xy - p.at;
        let b = edge.zw - p.at;
        sum += beside_edge(
            vec2<f32>(dot(a, to_x), dot(a, to_y)),
            vec2<f32>(dot(b, to_x), dot(b, to_y)),
        );
    }
    return clamp(sum * sign(area), 0.0, 1.0);
}

fn cell_texel(places: vec4<u32>, x: u32, y: u32) -> f32 {
    let i = y * (places.w & 0xffffu) + x;
    let word = print_record(places.z + i / 16u)[(i / 4u) % 4u];
    return f32((word >> (8u * (i % 4u))) & 0xffu) / 127.5 - 1.0;
}

// How much of the pixel a letter covers, from its distance cell.
fn cell_cover(places: vec4<u32>, box: vec4<f32>, p: Footprint, how: vec3<f32>) -> f32 {
    let size = vec2<f32>(vec2<u32>(places.w & 0xffffu, places.w >> 16u));
    let at = (p.at - box.xy) * how.x + how.z - 0.5;
    if any(at < vec2<f32>(0.0)) || any(at > size - 1.0) {
        return 0.0;
    }
    let first = min(floor(at), size - 2.0);
    let f = at - first;
    let c = vec2<u32>(first);
    let t00 = cell_texel(places, c.x, c.y);
    let t10 = cell_texel(places, c.x + 1u, c.y);
    let t01 = cell_texel(places, c.x, c.y + 1u);
    let t11 = cell_texel(places, c.x + 1u, c.y + 1u);
    let distance = mix(mix(t00, t10, f.x), mix(t01, t11, f.x), f.y);
    let slope = vec2<f32>(mix(t10 - t00, t11 - t01, f.y), mix(t01 - t00, t11 - t10, f.x));
    let pixel = how.x * length(vec2<f32>(dot(slope, p.across), dot(slope, p.along)));
    return clamp(distance / max(pixel, 0.00001) + 0.5, 0.0, 1.0);
}

// How much of the pixel the `count` letters listed from record `first` cover.
fn line_cover(first: u32, count: u32, atlas: bool, p: Footprint) -> f32 {
    let how = print_reals(0u).xyz;
    // A cell is good while a pixel covers few of its texels; past that thin strokes and
    // narrow gaps run into each other, which the outline tells apart at any distance.
    let texels = how.x * max(length(p.across), length(p.along));
    let far = select(1.0, smoothstep(2.0, 4.0, texels), atlas);
    let reach = 0.5 * (abs(p.across) + abs(p.along)) + 1.0 / how.x;
    var sum = 0.0;
    for (var k = 0u; k < count; k++) {
        let letter = print_record(first + k);
        var here = p;
        here.at.x -= bitcast<f32>(letter.x);
        let box = print_reals(letter.y);
        if any(here.at < box.xy - reach) || any(here.at > box.zw + reach) {
            continue;
        }
        let places = print_record(letter.y + 1u);
        var cover = 0.0;
        if far > 0.0 {
            cover += far * outline_cover(places, here);
        }
        if far < 1.0 {
            cover += (1.0 - far) * cell_cover(places, box, here, how);
        }
        sum += cover;
    }
    return min(sum, 1.0);
}

// How far the pixel's centre is inside the ink of the `count` letters from record `first`,
// below 0 outside it, and the way in; in capital heights.
fn line_inside(first: u32, count: u32, at: vec2<f32>, reach: f32) -> vec3<f32> {
    var best = vec3<f32>(-1e9, 0.0, 0.0);
    for (var k = 0u; k < count; k++) {
        let letter = print_record(first + k);
        let p = vec2<f32>(at.x - bitcast<f32>(letter.x), at.y);
        let box = print_reals(letter.y);
        if any(p < box.xy - reach) || any(p > box.zw + reach) {
            continue;
        }
        let places = print_record(letter.y + 1u);
        var near = vec2<f32>(1e9, 0.0);
        var least = 1e18;
        var turns = 0;
        for (var j = 0u; j < places.y; j++) {
            let edge = print_reals(places.x + j);
            let a = edge.xy - p;
            let side = edge.zw - edge.xy;
            let to = a + side * clamp(-dot(a, side) / max(dot(side, side), 1e-20), 0.0, 1.0);
            let far = dot(to, to);
            if far < least {
                least = far;
                near = to;
            }
            // How often the outline goes round the point.
            if (a.y <= 0.0) != (a.y + side.y <= 0.0) {
                let left = side.x * a.y - side.y * a.x;
                if (left < 0.0) == (side.y > 0.0) {
                    turns += select(-1, 1, side.y > 0.0);
                }
            }
        }
        let far = sqrt(least);
        let inside = select(-far, far, turns != 0);
        if inside > best.x {
            best = vec3<f32>(inside, near / max(far, 1e-12) * select(1.0, -1.0, turns != 0));
        }
    }
    return best;
}

struct Ink {
    // How much of the pixel it hides, and its material after the copy's first.
    cover: f32,
    slot: u32,
    // The next print's first record; 0 after the last.
    next: u32,
    // Its material's texture.
    paint: u32,
    // Whether it changes the height here, and so the rest says anything.
    near: bool,
    opacity: f32,
    // Conformal, levelling or recessed; 3 for ink that lies flat.
    mode: u32,
    // How much it evens out, and its thickness and the width of its edge in nm.
    smoothing: f32,
    thickness: f32,
    edge: f32,
    // How far inside its edge the pixel's centre is, and how wide the pixel is, in nm.
    inside: f32,
    pixel: f32,
    // The way in, a unit vector along the mesh's own axes.
    inwards: vec3<f32>,
}

// How much of a pixel `wide` round `at` lies from `low` to `high`.
fn between(at: f32, wide: f32, low: f32, high: f32) -> f32 {
    let w = max(wide, 1e-9);
    return clamp((min(high, at + 0.5 * w) - max(low, at - 0.5 * w)) / w, 0.0, 1.0);
}

// The band at record `first`, which goes round the axis its rows lead to.
fn band_at(first: u32, s: Spot, flat_ink: Ink) -> Ink {
    var ink = flat_ink;
    let x = print_reals(first);
    let y = print_reals(first + 1u);
    let axis = print_reals(first + 2u);
    let place = vec4<f32>(s.at, 1.0);
    let out = vec2<f32>(dot(x, place), dot(y, place));
    let facing = vec2<f32>(dot(x.xyz, s.n), dot(y.xyz, s.n));
    // Along the body's own outline a step goes this much along the axis.
    let lean = dot(axis.xyz, s.n);
    let share = sqrt(max(1.0 - lean * lean, 0.0));
    let radius = length(out);
    if share < 0.01 || radius < 1e-6 || dot(out, facing) <= 0.0 {
        return ink;
    }
    let where_ = print_reals(first + 3u);
    let at = dot(axis, place);
    let tall = abs(dot(axis.xyz, s.across)) + abs(dot(axis.xyz, s.along));
    var cover = between(at, tall, where_.x, where_.y);
    let up = (axis.xyz - s.n * lean) / share;
    var inside = min(at - where_.x, where_.y - at) / share;
    var inwards = select(-up, up, at - where_.x < where_.y - at);
    if where_.w < 6.2831853 {
        let round = (y.xyz * out.x - x.xyz * out.y) / radius;
        var turn = atan2(out.y, out.x) - where_.z;
        turn -= 6.2831853 * floor(turn / 6.2831853);
        // From whichever end is nearer.
        turn -= select(0.0, 6.2831853, turn > 0.5 * where_.w + 3.1415927);
        let wide = abs(dot(round, s.across)) + abs(dot(round, s.along));
        let gone = turn * radius;
        let whole = where_.w * radius;
        cover *= between(gone, wide, 0.0, whole);
        if min(gone, whole - gone) < inside {
            inside = min(gone, whole - gone);
            inwards = select(-round, round, gone < whole - gone);
        }
    }
    ink.cover = ink.opacity * cover;
    ink.inside = inside * 1e6;
    ink.inwards = inwards;
    ink.near = (ink.mode != 3u || ink.paint != 0u) && ink.inside > -ink.pixel;
    return ink;
}

// The print at record `first`, at `s`, on a copy with these `textures`.
fn print_at(first: u32, s: Spot, textures: u32) -> Ink {
    let line = print_record(first + 4u);
    let how = print_record(first + 5u);
    var ink: Ink;
    ink.slot = line.z;
    ink.next = select(first + 6u, 0u, (line.w & 1u) != 0u);
    ink.opacity = bitcast<f32>(how.x);
    ink.mode = how.y & 0xffu;
    if RELIEF {
        ink.paint = texture_of(textures, ink.slot);
        ink.smoothing = f32(how.y >> 8u) / 100.0;
        ink.thickness = bitcast<f32>(how.z);
        ink.edge = bitcast<f32>(how.w);
        ink.pixel = 1e6 * max(length(s.across), length(s.along));
    }
    if (line.w & 4u) != 0u {
        return band_at(first, s, ink);
    }
    let round = (line.w & 8u) != 0u;
    ink.next += select(0u, 2u, round && ink.next != 0u);
    let place = vec4<f32>(s.at, 1.0);
    // The ways along the baseline and up from it, in capital heights a millimetre.
    var u = print_reals(first).xyz;
    var v = print_reals(first + 1u).xyz;
    var p: Footprint;
    if round {
        let x = print_reals(first);
        let y = print_reals(first + 1u);
        let axis = print_reals(first + 2u);
        let to_u = print_reals(first + 6u);
        let to_v = print_reals(first + 7u);
        let out = vec2<f32>(dot(x, place), dot(y, place));
        let facing = vec2<f32>(dot(x.xyz, s.n), dot(y.xyz, s.n));
        let radius = length(out);
        // On the wall itself, and not on an end or in a bore.
        if abs(radius - to_u.w) > PRINT_REACH + ROUND_REACH * to_u.w
            || dot(out, facing) < 0.8 * radius {
            return ink;
        }
        let way = (y.xyz * out.x - x.xyz * out.y) / radius;
        let at = vec3<f32>(atan2(out.y, out.x) * to_u.w, dot(axis, place), 1.0);
        p.at = vec2<f32>(dot(to_u.xyz, at), dot(to_v.xyz, at));
        u = to_u.x * way + to_u.y * axis.xyz;
        v = to_v.x * way + to_v.y * axis.xyz;
    } else {
        if abs(dot(print_reals(first + 2u), place)) > PRINT_REACH {
            return ink;
        }
        p.at = vec2<f32>(dot(print_reals(first), place), dot(print_reals(first + 1u), place));
    }
    p.across = vec2<f32>(dot(u, s.across), dot(v, s.across));
    p.along = vec2<f32>(dot(u, s.along), dot(v, s.along));
    let box = print_reals(first + 3u);
    let reach = abs(p.across) + abs(p.along);
    if any(p.at < box.xy - reach) || any(p.at > box.zw + reach) {
        return ink;
    }
    ink.cover = ink.opacity * line_cover(line.x, line.y, (line.w & 2u) != 0u, p);
    if RELIEF && (ink.mode != 3u || ink.paint != 0u) {
        let scale = length(u);
        let far = 0.5 * ink.pixel * 1e-6 * scale;
        let edge = line_inside(line.x, line.y, p.at, far);
        ink.inside = edge.x / scale * 1e6;
        ink.inwards = (edge.y * u + edge.z * v) / scale;
        ink.near = ink.inside > -ink.pixel;
    }
    return ink;
}
