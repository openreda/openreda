// The shadows of the 3D pass, after
// mesh.wgsl, whose view and materials it reads: how much of the key light reaches a point
// (`key_seen`) and how open its surroundings are (`openness`).
//
// The traced treatments follow rays through the scene's records (`tree.rs`); the mapped ones
// read the depths of what the key light sees first. Both take the outside of opaque, lit
// surfaces alone as casters. Sample patterns are fixed: no pixel differs from its neighbour
// by chance. Rows and rings of a pattern would each draw an edge of their own inside a soft
// shadow, so no two samples line up, and each of the pictures a supersampled one is the mean
// of looks at places between the others' (`view.sample`).

// The treatment: the place of its name in `Shadows::ALL`.
override SHADOWS: u32 = 0u;

const HARD: u32 = 1u;
const PCF: u32 = 2u;
const PCSS: u32 = 3u;
const STUDIO_SOFT: u32 = 4u;
const AREA_64_AO: u32 = 6u;

@group(2) @binding(0) var records: texture_2d<u32>;
@group(2) @binding(1) var depths: texture_2d<f32>;

// The key light's half size as the board sees it, across and along (tangents), from the
// middle of its first sample to that of its last: `light_seen` adds the half samples round it.
const LIGHT: vec2<f32> = vec2<f32>(0.205, 0.077);
// How far off its surface a ray starts, and how far shadows of the key light reach, in mm.
const START: f32 = 0.002;
const FAR: f32 = 1e6;
// How far ambient occlusion reaches, in mm, and how much it takes away at most.
const NEAR_REACH: f32 = 0.32;
const NEAR_DEPTH: f32 = 0.95;
const NEAR_RAYS: u32 = 24u;
// The most triangles its rays are held against together.
const GATHERED: u32 = 2u;
const TAPS: u32 = 32u;
const GOLDEN: f32 = 2.39996323;
// How far one picture's samples are moved from the last one's, as a share of the pattern's
// size: multiples of these fill a square evenly however many there are.
const NEXT: vec2<f32> = vec2<f32>(0.754877666, 0.569840291);

fn moved() -> vec2<f32> {
    return fract(f32(view.sample) * NEXT);
}

fn record(i: u32, shift: u32) -> vec4<u32> {
    return textureLoad(records, vec2<u32>(i & ((1u << shift) - 1u), i >> shift), 0);
}

// Never quite 0 in any component, so its inverse is a number.
fn slanted(d: vec3<f32>) -> vec3<f32> {
    return select(d, vec3<f32>(1e-9), abs(d) < vec3<f32>(1e-9));
}

// Whether the ray from `o` misses the box within `reach`.
fn misses(lo: vec3<f32>, hi: vec3<f32>, o: vec3<f32>, inverse: vec3<f32>, reach: f32) -> bool {
    let a = (lo - o) * inverse;
    let b = (hi - o) * inverse;
    let near = min(a, b);
    let far = max(a, b);
    return max(max(near.x, near.y), max(near.z, 0.0))
        > 1.000001 * min(min(far.x, far.y), min(far.z, reach));
}

// One triangle as the rays from one point meet it: a ray along `d` passes inside its edges
// where all of `edges * d` are 0 or more, and meets it from outside where their sum is above
// 0, `far` over that sum along the way.
struct Facing {
    edges: mat3x3<f32>,
    far: f32,
}

// The triangle at record `at` seen from `o`, both in the mesh's coordinates.
fn facing(at: u32, o: vec3<f32>, shift: u32) -> Facing {
    let a = bitcast<vec3<f32>>(record(at, shift).xyz);
    let b = bitcast<vec3<f32>>(record(at + 1u, shift).xyz);
    let c = bitcast<vec3<f32>>(record(at + 2u, shift).xyz);
    let s = o - a;
    let u = cross(c, s);
    let v = cross(s, b);
    let w = cross(c, b) - u - v;
    // By rows, so a direction is weighed by all three at once.
    return Facing(transpose(mat3x3<f32>(u, v, w)), dot(c, v));
}

// A placed copy: the rows that take the board's coordinates to its mesh's, and where its
// nodes and triangles start, how many nodes, and its first material.
struct Placed {
    row0: vec4<f32>,
    row1: vec4<f32>,
    row2: vec4<f32>,
    mesh: vec4<u32>,
}

// The copy the leaf node with the run `run` holds, of a scene of `nodes` nodes.
fn placed(run: u32, nodes: u32, shift: u32) -> Placed {
    let at = 1u + 2u * nodes + 4u * ((run - 1u) / 4u);
    return Placed(
        bitcast<vec4<f32>>(record(at, shift)),
        bitcast<vec4<f32>>(record(at + 1u, shift)),
        bitcast<vec4<f32>>(record(at + 2u, shift)),
        record(at + 3u, shift),
    );
}

fn point_in(copy: Placed, p: vec3<f32>) -> vec3<f32> {
    let q = vec4<f32>(p, 1.0);
    return vec3<f32>(dot(copy.row0, q), dot(copy.row1, q), dot(copy.row2, q));
}

fn way_in(copy: Placed, d: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(dot(copy.row0.xyz, d), dot(copy.row1.xyz, d), dot(copy.row2.xyz, d));
}

// Whether the ray from `o` along `d` meets a surface of `copy` from outside.
fn copy_blocks(copy: Placed, o: vec3<f32>, d: vec3<f32>, shift: u32) -> bool {
    let from_ = point_in(copy, o);
    let along = slanted(way_in(copy, d));
    let inverse = 1.0 / along;
    let mesh = copy.mesh;
    var node = 0u;
    while node < mesh.z {
        let lo = record(mesh.x + 2u * node, shift);
        let hi = record(mesh.x + 2u * node + 1u, shift);
        if misses(bitcast<vec3<f32>>(lo.xyz), bitcast<vec3<f32>>(hi.xyz), from_, inverse, FAR) {
            node = lo.w;
            continue;
        }
        node += 1u;
        if hi.w == 0u {
            continue;
        }
        let first = (hi.w - 1u) / 4u;
        let last = first + (hi.w - 1u) % 4u;
        for (var i = first; i <= last; i += 1u) {
            let at = mesh.y + 3u * i;
            let f = facing(at, from_, shift);
            let e = f.edges * along;
            if f.far > 0.0 && all(e >= vec3<f32>(0.0)) && e.x + e.y + e.z > 0.0
                && casts(mesh.w + record(at, shift).w) {
                return true;
            }
        }
    }
    return false;
}

// Whether the ray from `o` along `d` meets a surface from outside.
fn blocks(o: vec3<f32>, d: vec3<f32>) -> bool {
    // How many nodes there are, and the width of the texture as a power of two.
    let head = textureLoad(records, vec2<u32>(0u, 0u), 0);
    let shift = head.w;
    let along = slanted(d);
    let inverse = 1.0 / along;
    var node = 0u;
    while node < head.x {
        let lo = record(1u + 2u * node, shift);
        let hi = record(2u + 2u * node, shift);
        if misses(bitcast<vec3<f32>>(lo.xyz), bitcast<vec3<f32>>(hi.xyz), o, inverse, FAR) {
            node = lo.w;
            continue;
        }
        node += 1u;
        if hi.w != 0u && copy_blocks(placed(hi.w, head.x, shift), o, along, shift) {
            return true;
        }
    }
    return false;
}

// All the rays from one point to the key light at once: the pyramid they fill, in the
// coordinates of the board or of a mesh.
struct Shaft {
    o: vec3<f32>,
    // To the light's middle, and from there to the middles of its sides.
    middle: vec3<f32>,
    across: vec3<f32>,
    along: vec3<f32>,
    // The normals of the pyramid's sides, inwards, and their sizes along the axes.
    sides: mat4x3<f32>,
    sizes: mat4x3<f32>,
    // The least and the most a ray goes along each axis.
    least: vec3<f32>,
    most: vec3<f32>,
    // Weigh a way from `o` by how far it goes to the light's middle and across it: the first
    // over the second is where on the light it leads to, -1 to 1.
    column: vec3<f32>,
    ahead: vec3<f32>,
}

fn shaft(o: vec3<f32>, middle: vec3<f32>, across: vec3<f32>, along: vec3<f32>) -> Shaft {
    // A little wider than the rays, so rounding leaves none outside.
    let x = 1.01 * across;
    let y = 1.01 * along;
    // A copy that mirrors turns the sides inside out.
    let out = sign(dot(cross(across, along), middle));
    let sides = mat4x3<f32>(
        out * cross(middle + x, along), out * cross(along, middle - x),
        out * cross(across, middle + y), out * cross(middle - y, across));
    let reach = abs(x) + abs(y);
    return Shaft(o, middle, across, along, sides,
        mat4x3<f32>(abs(sides[0]), abs(sides[1]), abs(sides[2]), abs(sides[3])),
        middle - reach, middle + reach, out * cross(along, middle), out * cross(across, along));
}

// Whether all of the box is outside the shaft.
fn outside(s: Shaft, lo: vec3<f32>, hi: vec3<f32>) -> bool {
    let a = lo - s.o;
    let b = hi - s.o;
    if any((s.least > vec3<f32>(0.0)) & (b < vec3<f32>(0.0)))
        || any((s.most < vec3<f32>(0.0)) & (a > vec3<f32>(0.0))) {
        return true;
    }
    let reach = 0.5 * (b - a) * s.sizes + 0.5 * (a + b) * s.sides;
    return any(reach < vec4<f32>(-1e-6));
}

// The `i`th of `count` points over the light, -1 to 1 both ways. They are a lattice with no
// two points in one row or column, so the edge of a shadow that falls along one of the
// light's sides has as many steps as there are points.
fn on_light(i: u32, count: u32, shift: vec2<f32>) -> vec2<f32> {
    let on = fract(vec2<f32>((f32(i) + 0.5) / f32(count), 0.61803399 * f32(i) + 0.5) + shift);
    return 2.0 * on - 1.0;
}

// The points over the light in an upright strip of it. No two share a column, so they are a
// run of numbers, round from the last to the first.
struct Columns {
    first: i32,
    last: i32,
}

// Those between `left` and `right`, -1 to 1 over the light.
fn columns(left: f32, right: f32, count: u32, shift: vec2<f32>) -> Columns {
    let ends = clamp(0.5 * vec2<f32>(left, right) + 0.5, vec2<f32>(0.0), vec2<f32>(1.0)) - shift.x;
    return Columns(i32(ceil(f32(count) * ends.x - 0.51)), i32(floor(f32(count) * ends.y - 0.49)));
}

// Points 0 to `end`, without it, a bit each.
fn before(end: u32) -> vec2<u32> {
    return vec2<u32>(
        select((1u << (end % 32u)) - 1u, 0xffffffffu, end >= 32u),
        select(select((1u << (end % 32u)) - 1u, 0xffffffffu, end >= 64u), 0u, end <= 32u));
}

fn points_in(c: Columns, count: u32) -> vec2<u32> {
    let long = u32(max(c.last - c.first + 1, 0));
    if long >= count {
        return before(count);
    }
    let first = u32(c.first + i32(count)) % count;
    let end = first + long;
    var points = before(min(end, count)) & ~before(first);
    if end > count {
        points |= before(end - count);
    }
    return points;
}

// The columns a box may hide.
fn columns_of(s: Shaft, lo: vec3<f32>, hi: vec3<f32>, count: u32, shift: vec2<f32>) -> Columns {
    let middle = 0.5 * (lo + hi) - s.o;
    let half = 0.5 * (hi - lo);
    let ahead = dot(s.ahead, middle);
    let deep = dot(abs(s.ahead), half);
    if ahead <= 1.001 * deep {
        return Columns(0, i32(count) - 1);
    }
    let across = dot(s.column, middle);
    let wide = dot(abs(s.column), half);
    let left = across - wide;
    let right = across + wide;
    return columns(left / (ahead + select(deep, -deep, left < 0.0)),
        right / (ahead + select(-deep, deep, right < 0.0)), count, shift);
}

// Which of the `count` points over the light the triangle at record `at` hides, but for those
// `hidden` already.
fn hidden_by(s: Shaft, at: u32, count: u32, turned: vec2<f32>, hidden: vec2<u32>,
    materials_: u32, shift: u32) -> vec2<u32> {
    let f = facing(at, s.o, shift);
    if f.far <= 0.0 {
        return vec2<u32>(0u);
    }
    // What the edges weigh changes evenly over the light: from what they do at its
    // middle and sides, no ray may pass inside, or all of them.
    let m = f.edges * s.middle;
    let x = f.edges * s.across;
    let y = f.edges * s.along;
    let reach = 1.0001 * (abs(x) + abs(y));
    if any(m + reach < vec3<f32>(0.0)) {
        return vec2<u32>(0u);
    }
    let corner = bitcast<vec3<f32>>(record(at, shift).xyz) - s.o;
    let corners = mat3x3<f32>(corner,
        corner + bitcast<vec3<f32>>(record(at + 1u, shift).xyz),
        corner + bitcast<vec3<f32>>(record(at + 2u, shift).xyz));
    let ahead = s.ahead * corners;
    var spans = Columns(0, i32(count) - 1);
    if all(ahead > vec3<f32>(0.0)) {
        let on = (s.column * corners) / ahead;
        spans = columns(min(on.x, min(on.y, on.z)), max(on.x, max(on.y, on.z)), count,
            turned);
    }
    if all((points_in(spans, count) & ~hidden) == vec2<u32>(0u)) {
        return vec2<u32>(0u);
    }
    var found = vec2<u32>(0u);
    for (var k = spans.first; k <= spans.last; k += 1) {
        let point = u32(k + i32(count)) % count;
        let on = on_light(point, count, turned);
        let e = m + x * on.x + y * on.y;
        if all(e >= vec3<f32>(0.0)) && e.x + e.y + e.z > 0.0 {
            found[point / 32u] |= 1u << (point % 32u);
        }
    }
    if any(found != vec2<u32>(0u)) && casts(materials_ + record(at, shift).w) {
        return found;
    }
    return vec2<u32>(0u);
}

// The share of `count` points over the key light (64 at most), `half` its size either way,
// that the point sees. The trees are gone through once for all of the rays: most points have
// nothing at all between them and the light, and what there is is held against every ray.
//
// Points beside each other take the same steps, whatever they come to: one loop finds each the
// next leaf that may hide something, through the scene's tree and the copies', and only then
// are its triangles looked at.
fn light_seen(o: vec3<f32>, count: u32, half: vec2<f32>) -> f32 {
    let head = textureLoad(records, vec2<u32>(0u, 0u), 0);
    let shift = head.w;
    let turned = moved();
    let whole = before(count);
    let board = shaft(o, view.light, half.x * view.across.xyz, half.y * view.along.xyz);
    var hidden = vec2<u32>(0u);
    // Where it is: the tree walked, from which record on and how many nodes, and the scene's
    // node after the copy it is in.
    var s = board;
    var from_ = 1u;
    var nodes = head.x;
    var node = 0u;
    var after = 0u;
    var triangles = 0u;
    var materials_ = 0u;
    var in_copy = false;
    loop {
        var leaf = 0u;
        loop {
            if node >= nodes {
                if !in_copy {
                    break;
                }
                in_copy = false;
                s = board;
                from_ = 1u;
                nodes = head.x;
                node = after;
                continue;
            }
            let lo = record(from_ + 2u * node, shift);
            let hi = record(from_ + 2u * node + 1u, shift);
            let low = bitcast<vec3<f32>>(lo.xyz);
            let high = bitcast<vec3<f32>>(hi.xyz);
            if outside(s, low, high) || (in_copy && all((points_in(columns_of(s, low, high,
                count, turned), count) & ~hidden) == vec2<u32>(0u))) {
                // Nothing there, or nothing that isn't hidden already.
                node = lo.w;
                continue;
            }
            node += 1u;
            if hi.w == 0u {
                continue;
            }
            if in_copy {
                leaf = hi.w;
                break;
            }
            let copy = placed(hi.w, head.x, shift);
            in_copy = true;
            after = node;
            s = shaft(point_in(copy, o), way_in(copy, board.middle), way_in(copy, board.across),
                way_in(copy, board.along));
            from_ = copy.mesh.x;
            nodes = copy.mesh.z;
            node = 0u;
            triangles = copy.mesh.y;
            materials_ = copy.mesh.w;
        }
        if leaf == 0u {
            break;
        }
        let first = (leaf - 1u) / 4u;
        let last = first + (leaf - 1u) % 4u;
        for (var i = first; i <= last; i += 1u) {
            let at = triangles + 3u * i;
            hidden |= hidden_by(s, at, count, turned, hidden, materials_, shift);
        }
        if all(hidden == whole) {
            return 0.0;
        }
    }
    return f32(count - countOneBits(hidden.x) - countOneBits(hidden.y)) / f32(count);
}

// Whether the triangle at record `at` may hide any of the light from the shaft's point.
fn may_hide(s: Shaft, at: u32, materials_: u32, shift: u32) -> bool {
    let f = facing(at, s.o, shift);
    // What the edges weigh changes evenly over the light: its middle and sides tell the most.
    let most = f.edges * s.middle + 1.0001 * (abs(f.edges * s.across) + abs(f.edges * s.along));
    return f.far > 0.0 && all(most >= vec3<f32>(0.0)) && casts(materials_ + record(at, shift).w);
}

// Where a walk through the trees is: in the scene's, or in the one of a copy.
struct Walk {
    // The next node, how many there are, and the record of the first.
    node: u32,
    nodes: u32,
    from_: u32,
    // In a copy: the scene's node after it, plus 1; 0 in the scene's tree.
    after: u32,
    // The copy's record of its rows, its triangles and its first material.
    copy: u32,
    triangles: u32,
    materials_: u32,
}

fn into_copy(w: Walk, run: u32, nodes: u32, shift: u32) -> Walk {
    let at = 1u + 2u * nodes + 4u * ((run - 1u) / 4u);
    let mesh = record(at + 3u, shift);
    return Walk(0u, mesh.z, mesh.x, w.node + 1u, at, mesh.y, mesh.w);
}

fn out_of_copy(w: Walk, nodes: u32) -> Walk {
    return Walk(w.after - 1u, nodes, 1u, 0u, 0u, 0u, 0u);
}

// What `light_seen` gives, for few rays: one walk through the trees shows whether anything at all
// is between the point and the light, and from there on the rays are followed one by one, each
// to the first thing it meets.
fn followed(o: vec3<f32>, count: u32, half: vec2<f32>) -> f32 {
    let head = textureLoad(records, vec2<u32>(0u, 0u), 0);
    let shift = head.w;
    let board = shaft(o, view.light, half.x * view.across.xyz, half.y * view.along.xyz);
    var w = Walk(0u, head.x, 1u, 0u, 0u, 0u, 0u);
    var s = board;
    var found = false;
    while !found {
        if w.node >= w.nodes {
            if w.after == 0u {
                return 1.0;
            }
            w = out_of_copy(w, head.x);
            s = board;
            continue;
        }
        let lo = record(w.from_ + 2u * w.node, shift);
        let hi = record(w.from_ + 2u * w.node + 1u, shift);
        if outside(s, bitcast<vec3<f32>>(lo.xyz), bitcast<vec3<f32>>(hi.xyz)) {
            w.node = lo.w;
            continue;
        }
        if hi.w != 0u && w.after != 0u {
            let first = (hi.w - 1u) / 4u;
            let last = first + (hi.w - 1u) % 4u;
            for (var i = first; i <= last && !found; i += 1u) {
                found = may_hide(s, w.triangles + 3u * i, w.materials_, shift);
            }
            if found {
                break;
            }
        }
        w.node += 1u;
        if hi.w != 0u && w.after == 0u {
            w = into_copy(w, hi.w, head.x, shift);
            let copy = Placed(bitcast<vec4<f32>>(record(w.copy, shift)),
                bitcast<vec4<f32>>(record(w.copy + 1u, shift)),
                bitcast<vec4<f32>>(record(w.copy + 2u, shift)), vec4<u32>(0u));
            s = shaft(point_in(copy, o), way_in(copy, board.middle), way_in(copy, board.across),
                way_in(copy, board.along));
        }
    }
    let start = w;
    let moved_ = moved();
    var seen = 0u;
    var ray = 0u;
    // Points beside each other so take the same steps, whichever ray each is at.
    var from_ = s.o;
    var on = on_light(0u, count, moved_);
    var way = s.middle + s.across * on.x + s.along * on.y;
    loop {
        var over = false;
        if w.node >= w.nodes {
            if w.after != 0u {
                w = out_of_copy(w, head.x);
                from_ = o;
                way = board.middle + board.across * on.x + board.along * on.y;
                continue;
            }
            seen += 1u;
            over = true;
        } else {
            let lo = record(w.from_ + 2u * w.node, shift);
            let hi = record(w.from_ + 2u * w.node + 1u, shift);
            if misses(bitcast<vec3<f32>>(lo.xyz), bitcast<vec3<f32>>(hi.xyz), from_,
                1.0 / slanted(way), FAR) {
                w.node = lo.w;
                continue;
            }
            w.node += 1u;
            if hi.w == 0u {
                continue;
            }
            if w.after == 0u {
                w = into_copy(w, hi.w, head.x, shift);
                let copy = Placed(bitcast<vec4<f32>>(record(w.copy, shift)),
                    bitcast<vec4<f32>>(record(w.copy + 1u, shift)),
                    bitcast<vec4<f32>>(record(w.copy + 2u, shift)), vec4<u32>(0u));
                from_ = point_in(copy, from_);
                way = way_in(copy, way);
                continue;
            }
            let first = (hi.w - 1u) / 4u;
            let last = first + (hi.w - 1u) % 4u;
            for (var i = first; i <= last; i += 1u) {
                let at = w.triangles + 3u * i;
                let f = facing(at, from_, shift);
                let e = f.edges * way;
                if f.far > 0.0 && all(e >= vec3<f32>(0.0)) && e.x + e.y + e.z > 0.0
                    && casts(w.materials_ + record(at, shift).w) {
                    over = true;
                    break;
                }
            }
        }
        if over {
            ray += 1u;
            if ray == count {
                break;
            }
            w = start;
            from_ = s.o;
            on = on_light(ray, count, moved_);
            way = s.middle + s.across * on.x + s.along * on.y;
        }
    }
    return f32(seen) / f32(count);
}

// The `i`th of `count` points spread evenly over the unit disk.
fn disk(i: u32, count: u32) -> vec2<f32> {
    let shift = moved();
    let angle = GOLDEN * f32(i) + 2.0 * PI * shift.x;
    return sqrt((f32(i) + fract(0.5 + shift.y)) / f32(count)) * vec2<f32>(cos(angle), sin(angle));
}

// What the shadow map holds near a point.
struct Lit {
    // The point on the map, in texels, and its height under the map's top, in mm.
    at: vec2<f32>,
    under: f32,
    // How the height changes across the surface, in mm a mm.
    slope: vec2<f32>,
    texel: vec2<f32>,
}

// How far over the surface, in mm, something blocks the light that falls `offset` mm beside
// the point; 0 or less when nothing does.
fn blocked(s: Lit, offset: vec2<f32>) -> f32 {
    let texel = floor(s.at + offset * vec2<f32>(1.0, -1.0) / s.texel);
    let size = vec2<f32>(textureDimensions(depths));
    if any(texel < vec2<f32>(0.0)) || any(texel >= size) {
        return 0.0;
    }
    // Held against the surface's own plane where the texel looks, not at the point.
    let moved = (texel + 0.5 - s.at) * s.texel * vec2<f32>(1.0, -1.0);
    let depth = textureLoad(depths, vec2<i32>(texel), 0).x * view.map.x;
    let slack = 0.005 + 0.5 * dot(abs(s.slope), s.texel);
    return s.under + dot(s.slope, moved) - slack - depth;
}

fn map_seen(p: vec3<f32>, n: vec3<f32>) -> f32 {
    let on_map = view.light_proj * vec4<f32>(p, 1.0);
    var s: Lit;
    s.at = (vec2<f32>(0.5) + vec2<f32>(0.5, -0.5) * on_map.xy)
        * vec2<f32>(textureDimensions(depths));
    s.under = on_map.z * view.map.x;
    s.slope = vec2<f32>(dot(n, view.across.xyz), dot(n, view.along.xyz))
        / max(dot(n, view.light), 0.1);
    s.texel = vec2<f32>(view.across.w, view.along.w);
    let finest = 1.5 * s.texel;
    var radius = max(vec2<f32>(0.0375), finest);
    if SHADOWS == PCSS {
        // What is over the point sets how wide the light's edge falls there.
        let search = max(LIGHT * clamp(s.under, 0.0, 4.0), finest);
        var over = 0.0;
        var found = 0.0;
        for (var i = 0u; i < TAPS; i += 1u) {
            let height = blocked(s, search * disk(i, TAPS));
            over += max(height, 0.0);
            found += select(0.0, 1.0, height > 0.0);
        }
        if found == 0.0 {
            return 1.0;
        }
        radius = clamp(LIGHT * over / found, finest, search);
    }
    var seen = 0.0;
    for (var i = 0u; i < TAPS; i += 1u) {
        seen += select(1.0, 0.0, blocked(s, radius * disk(i, TAPS)) > 0.0);
    }
    return seen / f32(TAPS);
}

// The share of the key light that reaches `p`, whose surface faces `n`.
fn key_seen(p: vec3<f32>, n: vec3<f32>) -> f32 {
    // Facing away, it has none to lose.
    if SHADOWS == 0u || dot(n, view.light) <= 0.0 {
        return 1.0;
    }
    if SHADOWS == PCF || SHADOWS == PCSS {
        return map_seen(p, n);
    }
    let o = p + START * n;
    if SHADOWS == HARD {
        return select(1.0, 0.0, blocks(o, view.light));
    }
    if SHADOWS == STUDIO_SOFT {
        return followed(o, 24u, LIGHT * vec2<f32>(6.0 / 5.0, 4.0 / 3.0));
    }
    return light_seen(o, 64u, LIGHT * 8.0 / 7.0);
}

// The rays from one point to all sides of its surface, in the coordinates of the board or of
// a mesh.
struct Around {
    o: vec3<f32>,
    // The board's directions along the surface and off it.
    frame: mat3x3<f32>,
    // The surface's normal, and its size along the axes.
    n: vec3<f32>,
    size: vec3<f32>,
    // How far the rays get along each axis.
    reach: vec3<f32>,
}

fn around(o: vec3<f32>, frame: mat3x3<f32>) -> Around {
    // A copy that mirrors turns the surface inside out.
    let n = cross(frame[0], frame[1]) * sign(dot(cross(frame[0], frame[1]), frame[2]));
    let by_axis = transpose(frame);
    let reach = NEAR_REACH * vec3<f32>(length(by_axis[0]), length(by_axis[1]), length(by_axis[2]));
    return Around(o, frame, n, abs(n), 1.0001 * reach);
}

// Whether all of the box is under the surface or out of reach.
fn beyond(s: Around, lo: vec3<f32>, hi: vec3<f32>) -> bool {
    let middle = 0.5 * (lo + hi) - s.o;
    let half = 0.5 * (hi - lo);
    return any(abs(middle) > half + s.reach) || dot(s.n, middle) + dot(s.size, half) < 0.0;
}

// Whether all of the triangle at record `at` is under the surface.
fn under(s: Around, at: u32, shift: u32) -> bool {
    let a = dot(s.n, bitcast<vec3<f32>>(record(at, shift).xyz) - s.o);
    let b = dot(s.n, bitcast<vec3<f32>>(record(at + 1u, shift).xyz));
    let c = dot(s.n, bitcast<vec3<f32>>(record(at + 2u, shift).xyz));
    return max(a, a + max(b, c)) < 0.0;
}

// How far along `d` the ray from `o` first meets a surface from outside, or `reach`.
fn nearest(o: vec3<f32>, d: vec3<f32>, reach: f32) -> f32 {
    let head = textureLoad(records, vec2<u32>(0u, 0u), 0);
    let shift = head.w;
    let across = slanted(d);
    var best = reach;
    var node = 0u;
    while node < head.x {
        let lo = record(1u + 2u * node, shift);
        let hi = record(2u + 2u * node, shift);
        if misses(bitcast<vec3<f32>>(lo.xyz), bitcast<vec3<f32>>(hi.xyz), o, 1.0 / across, best) {
            node = lo.w;
            continue;
        }
        node += 1u;
        if hi.w == 0u {
            continue;
        }
        let copy = placed(hi.w, head.x, shift);
        let from_ = point_in(copy, o);
        let along = slanted(way_in(copy, d));
        let inverse = 1.0 / along;
        let mesh = copy.mesh;
        var inner = 0u;
        while inner < mesh.z {
            let lo = record(mesh.x + 2u * inner, shift);
            let hi = record(mesh.x + 2u * inner + 1u, shift);
            if misses(bitcast<vec3<f32>>(lo.xyz), bitcast<vec3<f32>>(hi.xyz), from_, inverse,
                best) {
                inner = lo.w;
                continue;
            }
            inner += 1u;
            if hi.w == 0u {
                continue;
            }
            let first = (hi.w - 1u) / 4u;
            let last = first + (hi.w - 1u) % 4u;
            for (var i = first; i <= last; i += 1u) {
                let at = mesh.y + 3u * i;
                let f = facing(at, from_, shift);
                let e = f.edges * along;
                let sum = e.x + e.y + e.z;
                if f.far > 0.0 && all(e >= vec3<f32>(0.0)) && sum * best > f.far
                    && casts(mesh.w + record(at, shift).w) {
                    best = f.far / sum;
                }
            }
        }
    }
    return best;
}

// How much of the light from all around reaches `p`: less in corners and under edges.
//
// What is near is gathered in one walk and held against all the rays. Beside a small part of
// many triangles all of it is near, though each ray meets little of it: after `GATHERED`
// triangles the rays go on one by one, no farther than they got.
fn openness(p: vec3<f32>, n: vec3<f32>) -> f32 {
    if SHADOWS != AREA_64_AO {
        return 1.0;
    }
    let side = normalize(cross(n, select(vec3<f32>(0.0, 0.0, 1.0), vec3<f32>(1.0, 0.0, 0.0),
        abs(n.z) > 0.7)));
    let s = around(p + START * n, mat3x3<f32>(side, cross(n, side), n));
    let head = textureLoad(records, vec2<u32>(0u, 0u), 0);
    let shift = head.w;
    // The rays, and how far each gets; made when there is something for them to meet, which
    // for most points there isn't.
    var rays: array<vec4<f32>, NEAR_RAYS>;
    var gathered = 0u;
    var node = 0u;
    while node < head.x && gathered <= GATHERED {
        let lo = record(1u + 2u * node, shift);
        let hi = record(2u + 2u * node, shift);
        if beyond(s, bitcast<vec3<f32>>(lo.xyz), bitcast<vec3<f32>>(hi.xyz)) {
            node = lo.w;
            continue;
        }
        node += 1u;
        if hi.w == 0u {
            continue;
        }
        let copy = placed(hi.w, head.x, shift);
        let local = around(point_in(copy, s.o), mat3x3<f32>(way_in(copy, s.frame[0]),
            way_in(copy, s.frame[1]), way_in(copy, s.frame[2])));
        let mesh = copy.mesh;
        var inner = 0u;
        while inner < mesh.z && gathered <= GATHERED {
            let lo = record(mesh.x + 2u * inner, shift);
            let hi = record(mesh.x + 2u * inner + 1u, shift);
            if beyond(local, bitcast<vec3<f32>>(lo.xyz), bitcast<vec3<f32>>(hi.xyz)) {
                inner = lo.w;
                continue;
            }
            inner += 1u;
            if hi.w == 0u {
                continue;
            }
            let first = (hi.w - 1u) / 4u;
            let last = first + (hi.w - 1u) % 4u;
            for (var i = first; i <= last; i += 1u) {
                let at = mesh.y + 3u * i;
                let f = facing(at, local.o, shift);
                if f.far <= 0.0 {
                    continue;
                }
                if under(local, at, shift) || !casts(mesh.w + record(at, shift).w) {
                    continue;
                }
                // What the edges weigh along the surface and off it.
                let e = f.edges * local.frame;
                gathered += 1u;
                if gathered == 1u {
                    for (var k = 0u; k < NEAR_RAYS; k += 1u) {
                        // Even over the disk under the hemisphere: each ray counts as its
                        // cosine does.
                        let on = disk(k, NEAR_RAYS);
                        rays[k] = vec4<f32>(on, sqrt(max(0.0, 1.0 - dot(on, on))), NEAR_REACH);
                    }
                }
                for (var k = 0u; k < NEAR_RAYS; k += 1u) {
                    let along = e * rays[k].xyz;
                    let sum = along.x + along.y + along.z;
                    if all(along >= vec3<f32>(0.0)) && sum * rays[k].w > f.far {
                        rays[k].w = f.far / sum;
                    }
                }
            }
        }
    }
    if gathered == 0u {
        return 1.0;
    }
    var closed = 0.0;
    for (var k = 0u; k < NEAR_RAYS; k += 1u) {
        if gathered > GATHERED {
            rays[k].w = nearest(s.o, s.frame * rays[k].xyz, rays[k].w);
        }
        closed += 1.0 - smoothstep(0.0, NEAR_REACH, rays[k].w);
    }
    return 1.0 - NEAR_DEPTH * closed / f32(NEAR_RAYS);
}
