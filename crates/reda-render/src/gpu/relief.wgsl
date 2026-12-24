// What varies a surface from place to place, and how paint stands out of it:
// part of the 3D shader, in use
// where RELIEF is set. gpu/mesh/textures.rs writes what is read here, as records of
// print.wgsl's texture.
//
// Heights are in nm over the smooth surface and slopes in nm per nm. Nothing here moves the
// surface: outlines, depth and shadows stay those of the mesh. What a pixel is too large to
// show is left out of the slope and kept as how far slopes spread ("lost"), which makes the
// surface that much rougher.

// Whether anything drawn has a texture or stands out.
override RELIEF: bool = false;

const NONE: u32 = 0xffu;

// A point of a surface, in its mesh's own coordinates (mm).
struct Spot {
    at: vec3<f32>,
    // How far a pixel goes along each of its sides.
    across: vec3<f32>,
    along: vec3<f32>,
    // Unit vectors: out of the surface, its horizontal, and up from that.
    n: vec3<f32>,
    t: vec3<f32>,
    b: vec3<f32>,
}

// What a texture makes of a material there: what its values are multiplied by, and relief.
struct Varied {
    base: vec3<f32>,
    glow: vec3<f32>,
    rough: f32,
    metal: f32,
    cover: f32,
    coat: f32,
    grain: f32,
    height: f32,
    slope: vec3<f32>,
    // The slope of a normal map, which has no height.
    tilt: vec3<f32>,
    // The spread (variance) of the slopes a pixel hides, along the horizontal and up.
    lost: vec2<f32>,
}

fn unvaried() -> Varied {
    return Varied(vec3<f32>(1.0), vec3<f32>(1.0), 1.0, 1.0, 1.0, 1.0, 1.0, 0.0,
        vec3<f32>(0.0), vec3<f32>(0.0), vec2<f32>(0.0));
}

// Coordinates on a surface (nm) and the directions they grow in.
struct Charted {
    uv: vec2<f32>,
    u: vec3<f32>,
    v: vec3<f32>,
}

fn charted(texture: u32, how: u32, s: Spot) -> Charted {
    let kind = (how >> 8u) & 0xffu;
    let row = print_reals(texture + 1u);
    if kind == 2u {
        let second = print_reals(texture + 2u);
        let p = vec4<f32>(s.at, 1.0);
        return Charted(vec2<f32>(dot(row, p), dot(second, p)), row.xyz * 1e-6, second.xyz * 1e-6);
    }
    if kind == 3u {
        // After the maps, as print.wgsl reads a line round a cylinder.
        let first = texture + 3u + 3u * (how & 0xffu);
        let x = print_reals(first);
        let y = print_reals(first + 1u);
        let axis = print_reals(first + 2u);
        let to_u = print_reals(first + 3u);
        let to_v = print_reals(first + 4u);
        let p = vec4<f32>(s.at, 1.0);
        let out = vec2<f32>(dot(x, p), dot(y, p));
        let way = (y.xyz * out.x - x.xyz * out.y) / max(length(out), 1e-9);
        let at = vec3<f32>(atan2(out.y, out.x) * to_u.w, dot(axis, p), 1.0);
        return Charted(vec2<f32>(dot(to_u.xyz, at), dot(to_v.xyz, at)),
            (to_u.x * way + to_u.y * axis.xyz) * 1e-6, (to_v.x * way + to_v.y * axis.xyz) * 1e-6);
    }
    if kind == 1u && abs(s.n.z) < 0.5 {
        return Charted(vec2<f32>(atan2(s.at.y, s.at.x) * row.x, s.at.z) * 1e6, s.t, s.b);
    }
    return Charted(vec2<f32>(dot(s.at, s.t), dot(s.at, s.b)) * 1e6, s.t, s.b);
}

// One corner of a noise cell, 0 to 1.
fn noise_corner(cell: vec3<i32>, seed: u32) -> f32 {
    var h = seed;
    h = (h ^ bitcast<u32>(cell.x)) * 16777619u;
    h = (h ^ bitcast<u32>(cell.y)) * 16777619u;
    h = (h ^ bitcast<u32>(cell.z)) * 16777619u;
    h = (h ^ (h >> 16u)) * 2246822519u;
    h = h ^ (h >> 13u);
    // In two halves, as a float holds only 24 bits.
    return f32(h >> 16u) / 65536.0 + f32(h & 0xffffu) / 4294967296.0;
}

// Value noise at `p`, in cells, and its slope there.
fn noise(p: vec3<f32>, seed: u32) -> vec4<f32> {
    let first = floor(p);
    let c = vec3<i32>(first);
    let t = p - first;
    let w = t * t * (3.0 - 2.0 * t);
    let dw = 6.0 * t * (1.0 - t);
    let x0 = vec4<f32>(
        noise_corner(c, seed),
        noise_corner(c + vec3<i32>(0, 1, 0), seed),
        noise_corner(c + vec3<i32>(0, 0, 1), seed),
        noise_corner(c + vec3<i32>(0, 1, 1), seed),
    );
    let x1 = vec4<f32>(
        noise_corner(c + vec3<i32>(1, 0, 0), seed),
        noise_corner(c + vec3<i32>(1, 1, 0), seed),
        noise_corner(c + vec3<i32>(1, 0, 1), seed),
        noise_corner(c + vec3<i32>(1, 1, 1), seed),
    );
    let x = mix(x0, x1, w.x);
    let dx = mix((x1 - x0).xz, (x1 - x0).yw, w.y);
    let y = mix(x.xz, x.yw, w.y);
    let dy = x.yw - x.xz;
    return vec4<f32>(
        mix(y.x, y.y, w.z),
        mix(dx.x, dx.y, w.z) * dw.x,
        mix(dy.x, dy.y, w.z) * dw.y,
        (y.y - y.x) * dw.z,
    );
}

// How far the slopes of value noise spread, in cells: their mean square.
const NOISE_SPREAD: f32 = 0.1106;

// A recipe's results at a point, and the height's slope along the recipe's axes with the
// spread of those the pixel hides.
struct Fielded {
    base: vec3<f32>,
    rough: f32,
    metal: f32,
    cover: f32,
    height: f32,
    slope: vec3<f32>,
    lost: vec3<f32>,
}

fn field_at(first: u32, at: vec3<f32>, across: vec3<f32>, along: vec3<f32>) -> Fielded {
    let head = print_record(first);
    let rows = array<vec4<f32>, 3>(
        print_reals(first + 1u), print_reals(first + 2u), print_reals(first + 3u));
    let p = vec4<f32>(at, 1.0);
    let place = vec3<f32>(dot(rows[0], p), dot(rows[1], p), dot(rows[2], p));
    let right = vec3<f32>(
        dot(rows[0].xyz, across), dot(rows[1].xyz, across), dot(rows[2].xyz, across));
    let up = vec3<f32>(dot(rows[0].xyz, along), dot(rows[1].xyz, along), dot(rows[2].xyz, along));
    // Each value with its slope along the three axes, and the spread hidden along them.
    var held: array<vec4<f32>, 16>;
    var lost: array<vec3<f32>, 16>;
    for (var i = 0u; i < head.x; i++) {
        let step = print_record(first + 4u + 2u * i);
        let k = print_reals(first + 5u + 2u * i).xyz;
        let a = step.y & 0xffu;
        let b = (step.y >> 8u) & 0xffu;
        let c = (step.y >> 16u) & 0xffu;
        var value = vec4<f32>(0.0);
        var hidden = vec3<f32>(0.0);
        switch step.x & 0xffu {
            case 0u: {
                value.x = k.x;
            }
            case 1u: {
                value = vec4<f32>(place[step.z], vec3<f32>(vec3<u32>(0u, 1u, 2u) == vec3<u32>(step.z)));
            }
            case 2u: {
                value = held[a] + held[b];
                hidden = lost[a] + lost[b];
            }
            case 3u: {
                let x = held[a].x * 1e-6;
                let y = held[b].x * 1e-6;
                value = vec4<f32>(held[a].x * y, held[a].yzw * y + held[b].yzw * x);
                hidden = lost[a] * y * y + lost[b] * x * x;
            }
            case 4u: {
                let m = held[c].x * 1e-6;
                let t = clamp(m, 0.0, 1.0);
                let far = (held[b].x - held[a].x) * 1e-6;
                let inside = f32(m > 0.0 && m < 1.0);
                value = mix(held[a], held[b], t)
                    + vec4<f32>(0.0, held[c].yzw * far * inside);
                hidden = lost[a] * (1.0 - t) * (1.0 - t) + lost[b] * t * t
                    + lost[c] * far * far * inside;
            }
            case 5u: {
                let v = (held[a].x - k.x) * k.y;
                let inside = f32(v > 0.0 && v < 1e6);
                value = vec4<f32>(clamp(v, 0.0, 1e6), held[a].yzw * k.y * inside);
                hidden = lost[a] * k.y * k.y * inside;
            }
            default: {
                let cells = vec3<f32>(held[a].x, held[b].x, held[c].x) * k;
                let da = held[a].yzw * k.x;
                let db = held[b].yzw * k.y;
                let dc = held[c].yzw * k.z;
                // How many cells the pixel spans, the way it spans most.
                let wide = abs(vec3<f32>(dot(da, right), dot(db, right), dot(dc, right)))
                    + abs(vec3<f32>(dot(da, up), dot(db, up), dot(dc, up)));
                let shown = 1.0 - smoothstep(0.35, 1.0, max(wide.x, max(wide.y, wide.z)));
                if shown > 0.0 {
                    let n = noise(cells, step.z);
                    value = vec4<f32>(n.x - 0.5, da * n.y + db * n.z + dc * n.w) * 1e6 * shown;
                }
                value.x += 5e5;
                hidden = (da * da + db * db + dc * dc)
                    * 1e12 * NOISE_SPREAD * (1.0 - shown * shown);
            }
        }
        let to = (step.x >> 8u) & 0xffu;
        held[to] = value;
        lost[to] = hidden;
    }
    var o = Fielded(vec3<f32>(1.0), 1.0, 1.0, 1.0, 0.0, vec3<f32>(0.0), vec3<f32>(0.0));
    for (var i = 0u; i < 7u; i++) {
        let node = (head[1u + i / 4u] >> (8u * (i % 4u))) & 0xffu;
        if node == NONE {
            continue;
        }
        let share = clamp(held[node].x * 1e-6, 0.0, 1.0);
        switch i {
            case 3u: { o.rough = share; }
            case 4u: { o.metal = share; }
            case 5u: { o.cover = share; }
            case 6u: {
                o.height = held[node].x;
                o.slope = held[node].yzw;
                o.lost = lost[node];
            }
            default: { o.base[i] = share; }
        }
    }
    return o;
}

// Where texel `x` of `size` is, past the edges too.
fn wrapped(x: i32, size: i32, how: u32) -> i32 {
    if how == 1u {
        return clamp(x, 0, size - 1);
    }
    let turn = select(size, 2 * size, how == 2u);
    let y = ((x % turn) + turn) % turn;
    return select(y, turn - 1 - y, y >= size);
}

// One texel's values and one's differences to its neighbours, between four texels.
struct Sampled {
    value: vec4<f32>,
    // How the first value grows a texel right and up.
    right: f32,
    up: f32,
}

fn texel_at(first: u32, i: u32, channel: u32) -> vec4<f32> {
    let pair = print_record(first + i / 2u);
    let words = select(pair.xy, pair.zw, i % 2u == 1u);
    if channel == 8u {
        return vec4<f32>(bitcast<f32>(words.x), 0.0, unpack2x16float(words.y));
    }
    if channel == 7u {
        return vec4<f32>(unpack2x16float(words.x), unpack2x16float(words.y));
    }
    return vec4<f32>(unpack2x16unorm(words.x), unpack2x16unorm(words.y));
}

fn level_at(picture: u32, level: u32, uv: vec2<f32>, channel: u32, how: u32) -> Sampled {
    var size = print_record(picture).xy;
    var start = 0u;
    for (var k = 0u; k < level; k++) {
        start += size.x * size.y;
        size = (size + 1u) / 2u;
    }
    let wrap = (how >> 8u) & 0xffu;
    let whole = vec2<i32>(size);
    var at = uv * vec2<f32>(size) - 0.5;
    if level == 0u && ((how >> 16u) & 1u) == 1u {
        at = round(at);
    }
    let first = floor(at);
    let f = at - first;
    let c = vec2<i32>(first);
    let x = vec2<i32>(wrapped(c.x, whole.x, wrap), wrapped(c.x + 1, whole.x, wrap));
    let y = vec2<i32>(wrapped(c.y, whole.y, wrap), wrapped(c.y + 1, whole.y, wrap));
    let base = picture + 1u;
    let t00 = texel_at(base, start + u32(y.x * whole.x + x.x), channel);
    let t10 = texel_at(base, start + u32(y.x * whole.x + x.y), channel);
    let t01 = texel_at(base, start + u32(y.y * whole.x + x.x), channel);
    let t11 = texel_at(base, start + u32(y.y * whole.x + x.y), channel);
    return Sampled(
        mix(mix(t00, t10, f.x), mix(t01, t11, f.x), f.y),
        mix(t10.x - t00.x, t11.x - t01.x, f.y) * f32(whole.x),
        mix(t01.x - t00.x, t11.x - t10.x, f.x) * f32(whole.y),
    );
}

// A picture at `uv`, where a pixel goes `right` and `up` in it: from the size whose texels
// are as large as the pixel. Its slopes are across the whole picture.
fn picture_at(picture: u32, uv: vec2<f32>, right: vec2<f32>, up: vec2<f32>, how: u32) -> Sampled {
    let size = vec2<f32>(print_record(picture).xy);
    let channel = how & 0xffu;
    let most = ceil(log2(max(size.x, size.y)));
    let level = clamp(log2(max(length(right * size), length(up * size))), 0.0, most);
    let low = level_at(picture, u32(level), uv, channel, how);
    let f = fract(level);
    if f == 0.0 {
        return low;
    }
    let high = level_at(picture, u32(level) + 1u, uv, channel, how);
    return Sampled(
        mix(low.value, high.value, f), mix(low.right, high.right, f), mix(low.up, high.up, f));
}

// The spread along the surface's horizontal and up of slopes that spread `lost` along `u`
// and `v`.
fn spread_on(s: Spot, u: vec3<f32>, v: vec3<f32>, lost: vec2<f32>) -> vec2<f32> {
    let h = vec2<f32>(dot(u, s.t), dot(v, s.t));
    let w = vec2<f32>(dot(u, s.b), dot(v, s.b));
    return vec2<f32>(dot(h * h, lost), dot(w * w, lost));
}

// What `texture` makes of its material at `s`.
fn varied(texture: u32, s: Spot) -> Varied {
    var o = unvaried();
    if texture == 0u {
        return o;
    }
    let head = print_record(texture);
    let chart = charted(texture, head.y, s);
    let right = vec2<f32>(dot(chart.u, s.across), dot(chart.v, s.across)) * 1e6;
    let up = vec2<f32>(dot(chart.u, s.along), dot(chart.v, s.along)) * 1e6;
    if head.x != 0u {
        let on_chart = print_record(head.x).w == 1u;
        var f: Fielded;
        if on_chart {
            f = field_at(head.x, vec3<f32>(chart.uv * 1e-6, 0.0), vec3<f32>(right * 1e-6, 0.0),
                vec3<f32>(up * 1e-6, 0.0));
        } else {
            f = field_at(head.x, s.at, s.across, s.along);
        }
        o.base = f.base;
        o.rough = f.rough;
        o.metal = f.metal;
        o.cover = f.cover;
        o.height = f.height;
        for (var k = 0u; k < 3u; k++) {
            var axis = print_reals(head.x + 1u + k).xyz * 1e-6;
            if on_chart {
                axis = axis.x * chart.u + axis.y * chart.v;
            }
            o.slope += f.slope[k] * axis;
            let way = vec2<f32>(dot(axis, s.t), dot(axis, s.b));
            o.lost += f.lost[k] * way * way;
        }
        o.slope -= s.n * dot(s.n, o.slope);
    }
    for (var i = 0u; i < (head.y & 0xffu); i++) {
        let first = texture + 3u + 3u * i;
        let which = print_record(first);
        let row_u = print_reals(first + 1u).xyz;
        let row_v = print_reals(first + 2u).xyz;
        let uv = vec2<f32>(dot(row_u, vec3<f32>(chart.uv, 1.0)), dot(row_v, vec3<f32>(chart.uv, 1.0)));
        let read = picture_at(
            which.x,
            uv,
            vec2<f32>(dot(row_u.xy, right), dot(row_v.xy, right)),
            vec2<f32>(dot(row_u.xy, up), dot(row_v.xy, up)),
            which.y,
        );
        let one = read.value[(which.y >> 24u) & 3u];
        switch which.y & 0xffu {
            case 0u: { o.base *= read.value.rgb; }
            case 1u: { o.glow *= read.value.rgb; }
            case 2u: { o.rough *= one; }
            case 3u: { o.metal *= one; }
            case 4u: { o.cover *= one; }
            case 5u: { o.coat *= one; }
            case 6u: { o.grain *= one; }
            case 7u: {
                o.tilt += read.value.x * chart.u + read.value.y * chart.v;
                o.lost += spread_on(s, chart.u, chart.v, read.value.zw * read.value.zw);
            }
            default: {
                // From across the picture to along the chart.
                let to_u = vec2<f32>(row_u.x, row_v.x);
                let to_v = vec2<f32>(row_u.y, row_v.y);
                let grows = vec2<f32>(read.right, read.up);
                o.height += read.value.x;
                o.slope += dot(grows, to_u) * chart.u + dot(grows, to_v) * chart.v;
                let hidden = read.value.zw * vec2<f32>(print_record(which.x).xy);
                let squares = hidden * hidden;
                o.lost += spread_on(s, chart.u, chart.v,
                    vec2<f32>(dot(squares, to_u * to_u), dot(squares, to_v * to_v)));
            }
        }
    }
    return o;
}

// The texture of the material `slot` places after a copy's first; `table` lists them.
fn texture_of(table: u32, slot: u32) -> u32 {
    if table == 0u {
        return 0u;
    }
    return print_record(table + slot / 4u)[slot % 4u];
}

// A surface with all its paint on it.
struct Relief {
    height: f32,
    slope: vec3<f32>,
    lost: vec2<f32>,
}

// Paint `ink`, whose own texture is `paint`, laid on `r`.
fn painted(r: Relief, ink: Ink, paint: Varied) -> Relief {
    var o = r;
    let dense = ink.opacity * paint.cover;
    // How high the paint is here: from nothing at its edge up to one. The pixel is counted
    // to the edge, so a step no wider than it is as steep as the pixel makes it.
    let width = max(ink.edge + ink.pixel, 0.001);
    let t = clamp((ink.inside + 0.5 * ink.pixel) / width, 0.0, 1.0);
    let q = dense * t * t * (3.0 - 2.0 * t);
    let rise = dense * 6.0 * t * (1.0 - t) / width;
    let even = select(0.0, ink.smoothing, ink.mode == 1u);
    let lift = select(ink.thickness, -ink.thickness, ink.mode == 2u);
    let more = lift + paint.height - even * r.height;
    o.height = r.height + q * more;
    o.slope = r.slope * (1.0 - q * even) + q * paint.slope + rise * more * ink.inwards
        + ink.cover * paint.cover * paint.tilt;
    o.lost = r.lost * (1.0 - q * even) * (1.0 - q * even) + q * q * paint.lost;
    return o;
}

fn composed(own: Varied, printed: vec4<u32>, s: Spot) -> Relief {
    var r = Relief(own.height, own.slope + own.tilt, own.lost);
    var next = select(0u, printed.y + 1u, printed.y != 0u);
    while next != 0u {
        let ink = print_at(next, s, printed.z);
        next = ink.next;
        if ink.near {
            r = painted(r, ink, varied(ink.paint, s));
        }
    }
    return r;
}

// `s` moved to where the viewer, towards `v`, sees the surface with its relief: a search
// down the line of sight from the highest it can be. A pixel or less of it is left to the
// slopes.
fn shifted(s: Spot, texture: u32, printed: vec4<u32>, v: vec3<f32>) -> Spot {
    var low = 0.0;
    var high = 0.0;
    if texture != 0u {
        let range = bitcast<vec2<f32>>(print_record(texture).zw);
        low += range.x;
        high += range.y;
    }
    if printed.y != 0u {
        let range = print_reals(printed.y).xy;
        low += range.x;
        high += range.y;
    }
    let facing = dot(s.n, v);
    let steep = sqrt(max(1.0 - facing * facing, 0.0));
    let pixel = length(cross(s.across, s.along)) / max(length(s.across), length(s.along));
    let pixels = (high - low) * 1e-6 * steep / max(pixel, 1e-9);
    let fade = smoothstep(0.5, 2.0, pixels) * smoothstep(0.02, 0.1, facing);
    if fade <= 0.0 {
        return s;
    }
    let way = (v - s.n * facing) / facing * 1e-6;
    let steps = clamp(ceil(2.0 * pixels), 4.0, 32.0);
    var over = high;
    var under = low;
    // Down until the surface is reached, then four halvings of the last step: one loop, as
    // each call in it is a copy of the whole surface to compile.
    var halving = 0;
    for (var k = 1.0; halving < 4; k += 1.0) {
        let searching = halving == 0 && under == low && k <= steps;
        let y = select(0.5 * (over + under), mix(high, low, k / steps), searching);
        if !searching {
            halving += 1;
        }
        var here = s;
        here.at += way * y;
        if composed(varied(texture, here), printed, here).height >= y {
            under = y;
        } else {
            over = y;
        }
    }
    var o = s;
    o.at += way * under * fade;
    return o;
}
