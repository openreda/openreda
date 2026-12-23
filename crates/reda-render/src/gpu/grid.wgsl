// The canvas grid: anti-aliased dots or lines computed per pixel on a full-screen triangle, so the
// grid costs no geometry. Everything is in target pixels; the CPU works out the phase in
// f64 so far-off Document coordinates lose no precision.
//
// A grid may be turned (a Local Grid's), drawn only inside one area (a Local Grid's quad or
// annulus sector) and left out of others (the areas of the Local Grids that win over it).
// A polar grid (a polar Local Grid's) draws its points where rings cross spokes.

const MAX_HOLES: u32 = 16u;
const TAU: f32 = 6.28318530718;

struct Grid {
    // Half the target size in pixels.
    half_size: vec2<f32>,
    // Where a grid point sits in the grid's own frame (see `frame`), reduced modulo the
    // pitch.
    phase: vec2<f32>,
    // The dot spacing along the grid's X and Y, and the dot radius, in pixels.
    pitch: vec2<f32>,
    radius: f32,
    // 1 when the target stores sRGB, so the shader must output linear colour.
    srgb: u32,
    // Straight-alpha sRGB colour.
    color: vec4<f32>,
    // The paper in target pixels: min x, min y, max x, max y. The grid stops at its edge.
    clip: vec4<f32>,
    // The coarse grid's phase and pitch in pixels; a zero pitch draws none.
    coarse_phase: vec2<f32>,
    coarse_pitch: vec2<f32>,
    // 1 draws lines, 0 dots.
    lines: u32,
    // From a pixel offset off the target centre to the grid's own frame: the rows of a
    // 2 × 2 matrix, (m00, m01, m10, m11).
    frame: vec4<f32>,
    // The area the grid is drawn inside, in pixels off the centre, with its kind: 0 none,
    // 1 a quad as a corner and two edges, (corner.x, corner.y, a.x, a.y) and (b.x, b.y,
    // 1, holes), 2 a sector as (centre.x, centre.y, inner, outer radius) and (start
    // angle, sweep, 2, holes), the sweep signed the way the board's counter-clockwise
    // turns on the target.
    inside_a: vec4<f32>,
    inside_b: vec4<f32>,
    // The areas it is left out of, two vec4 each as `inside_a` and `inside_b`.
    holes: array<vec4<f32>, 32>,
    // A polar grid, in pixels off the centre: (centre.x, centre.y, first ring radius,
    // ring spacing), (first spoke's angle, spoke spacing signed as a sector's sweep, last
    // ring index, spoke count) and (1 when polar, 1 round a whole circle, coarse every
    // how many, the closest spokes may come along a ring).
    polar_a: vec4<f32>,
    polar_b: vec4<f32>,
    polar_c: vec4<f32>,
}

@group(0) @binding(0) var<uniform> grid: Grid;

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let x = f32(i32(vi & 1u) * 4 - 1);
    let y = f32(i32(vi >> 1u) * 4 - 1);
    return vec4(x, y, 0.0, 1.0);
}

fn to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3(2.4));
    return select(hi, lo, c <= vec3(0.04045));
}

// Whether the pixel offset `p` lies in the quad at `corner` with edges `a` and `b`.
fn in_quad(p: vec2<f32>, corner: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> bool {
    let q = p - corner;
    let s = dot(q, a) / max(dot(a, a), 1e-12);
    let t = dot(q, b) / max(dot(b, b), 1e-12);
    return s >= 0.0 && s <= 1.0 && t >= 0.0 && t <= 1.0;
}

// `a` turned into `[0, TAU)`.
fn wrap(a: f32) -> f32 {
    return a - floor(a / TAU) * TAU;
}

// Whether `p` lies in the sector round `c` between `radii` that runs `sweep` from the
// target angle `start` (see `inside_a`).
fn in_sector(p: vec2<f32>, c: vec2<f32>, radii: vec2<f32>, start: f32, sweep: f32) -> bool {
    let q = p - c;
    let r = length(q);
    if r < radii.x || r > radii.y {
        return false;
    }
    if abs(sweep) >= TAU - 1e-5 {
        return true;
    }
    let u = wrap(sign(sweep) * (atan2(q.y, q.x) - start));
    // Half a pixel of slack along the arc.
    let e = 0.5 / max(r, 1e-6);
    return u <= abs(sweep) + e || u >= TAU - e;
}

// Whether `p` lies in the area `a`, `b` (two vec4 as `inside_a`, `inside_b`).
fn in_area(p: vec2<f32>, a: vec4<f32>, b: vec4<f32>) -> bool {
    if b.z > 1.5 {
        return in_sector(p, a.xy, a.zw, b.x, b.y);
    }
    return in_quad(p, a.xy, a.zw, b.xy);
}

// Whether index `i` is a coarse one, every `n`-th.
fn is_coarse(i: f32, n: f32) -> bool {
    return n > 1.5 && abs(i - round(i / n) * n) < 0.5;
}

// How much of the pixel offset `p` a polar grid's dot, ring or spoke covers.
fn polar_cover(p: vec2<f32>) -> f32 {
    let first = grid.polar_a.z;
    let pitch = grid.polar_a.w;
    let start = grid.polar_b.x;
    let step = abs(grid.polar_b.y);
    let rings = grid.polar_b.z;
    let spokes = grid.polar_b.w;
    let coarse = grid.polar_c.z;
    let min_px = grid.polar_c.w;
    let q = p - grid.polar_a.xy;
    let r = length(q);
    let k = clamp(round((r - first) / max(pitch, 1e-6)), 0.0, rings);
    let ring_r = first + k * pitch;
    // The spoke nearest by angle: below or above, or the first one (also a whole turn
    // on) or the last.
    let u = wrap(sign(grid.polar_b.y) * (atan2(q.y, q.x) - start));
    let below = floor(u / step);
    var j = 0.0;
    var best = min(u, TAU - u);
    for (var c = 0; c < 3; c++) {
        var cand = spokes - 1.0;
        if c == 0 {
            cand = below;
        } else if c == 1 {
            cand = below + 1.0;
        }
        cand = clamp(cand, 0.0, spokes - 1.0);
        let d0 = abs(u - cand * step);
        let d = min(d0, TAU - d0);
        if d < best {
            best = d;
            j = cand;
        }
    }
    let angle = start + sign(grid.polar_b.y) * j * step;
    let dir = vec2(cos(angle), sin(angle));
    if grid.lines != 0u {
        let ring_d = abs(r - ring_r);
        // A spoke runs from the first ring to the last, and is left out where spokes
        // crowd towards the centre.
        var spoke_d = abs(q.x * dir.y - q.y * dir.x);
        if dot(q, dir) < 0.0 || r < first - 0.5 || r > first + rings * pitch + 0.5
            || r * step < min_px {
            spoke_d = 1e9;
        }
        let ring_s = select(0.5, 1.0, is_coarse(k, coarse));
        let spoke_s = select(0.5, 1.0, is_coarse(j, coarse));
        return max(
            clamp(1.0 - ring_d, 0.0, 1.0) * ring_s,
            clamp(1.0 - spoke_d, 0.0, 1.0) * spoke_s,
        );
    }
    // Points crowding along a ring are left out, but for the centre.
    if ring_r > 0.5 && ring_r * step < min_px {
        return 0.0;
    }
    let d = length(q - ring_r * dir);
    let big = is_coarse(k, coarse) && is_coarse(j, coarse);
    let radius = select(grid.radius, grid.radius * 1.5, big);
    return clamp(radius + 0.5 - d, 0.0, 1.0);
}

@fragment
fn fs_main(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    if any(frag.xy < grid.clip.xy) || any(frag.xy > grid.clip.zw) {
        discard;
    }
    let p = frag.xy - grid.half_size;
    if grid.inside_b.z > 0.5 && !in_area(p, grid.inside_a, grid.inside_b) {
        discard;
    }
    let holes = min(u32(grid.inside_b.w), MAX_HOLES);
    for (var i = 0u; i < holes; i++) {
        if in_area(p, grid.holes[2u * i], grid.holes[2u * i + 1u]) {
            discard;
        }
    }
    var cover = 0.0;
    if grid.polar_c.x > 0.5 {
        cover = polar_cover(p);
    } else {
        cover = lattice_cover(p);
    }
    let a = cover * grid.color.a;
    if a <= 0.0 {
        discard;
    }
    var rgb = grid.color.rgb;
    if grid.srgb != 0u {
        rgb = to_linear(rgb);
    }
    return vec4(rgb * a, a);
}

// How much of the pixel offset `p` a dot or line of the (turned) lattice covers.
fn lattice_cover(p: vec2<f32>) -> f32 {
    let own = vec2(dot(grid.frame.xy, p), dot(grid.frame.zw, p));
    let local = own - grid.phase;
    let d = abs(local - round(local / grid.pitch) * grid.pitch);
    var coarse = vec2(1e9, 1e9);
    if grid.coarse_pitch.x > 0.0 {
        let c = own - grid.coarse_phase;
        coarse = abs(c - round(c / grid.coarse_pitch) * grid.coarse_pitch);
    }
    var cover = 0.0;
    if grid.lines != 0u {
        // Fine lines one pixel wide at half strength, coarse ones at full strength.
        cover = clamp(1.0 - min(d.x, d.y), 0.0, 1.0) * 0.5;
        cover = max(cover, clamp(1.0 - min(coarse.x, coarse.y), 0.0, 1.0));
    } else {
        // Coarse dots are half again as big.
        cover = clamp(grid.radius + 0.5 - length(d), 0.0, 1.0);
        cover = max(cover, clamp(grid.radius * 1.5 + 0.5 - length(coarse), 0.0, 1.0));
    }
    return cover;
}
