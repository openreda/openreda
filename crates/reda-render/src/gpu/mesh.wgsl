// REDA's 3D mesh shader: placed triangle meshes in Studio light.
// Positions are millimetres
// in each mesh's own frame; an instance's 3 × 4 transform takes them to the board's frame,
// and the view matrix to clip space. Each surface region of a placed mesh has its own
// metallic-roughness material, shaded in linear light: a key and a fill light that turn
// with the view, and a studio of two softboxes that stands still around the board. A
// material may add a clear coat, a grain and light of its own. What blocks the light is in
// shadow.wgsl, text printed on a surface in print.wgsl, textures and relief in relief.wgsl,
// and srgb.wgsl goes before them.

struct View {
    // Board millimetres to clip space, column-major.
    view_proj: mat4x4<f32>,
    // The direction towards the key light, in board coordinates, unit length.
    light: vec3<f32>,
    // Which of the pictures whose mean is taken this one is.
    sample: u32,
    // Where the viewer is: the direction towards them (w = 0) or the eye's position (w = 1).
    eye: vec4<f32>,
    // The key light's long side and the side across it, unit vectors at right angles to the
    // light, each with the millimetres a texel of the shadow map covers that way.
    across: vec4<f32>,
    along: vec4<f32>,
    // Board millimetres to the shadow map: x and y over it, z from 0 at its top.
    light_proj: mat4x4<f32>,
    // The millimetres the shadow map is deep, then how strong the light is, 1 in the Studio.
    map: vec4<f32>,
}

@group(0) @binding(0) var<uniform> view: View;

// Every placed copy's materials (its regions', then its prints'), one after another, four texels each: the base colour (sRGB,
// straight alpha); metallic, roughness and unlit; the coat's strength and roughness, the
// grain's strength and its angle in 256ths of half a turn; and the light it gives off, its
// parts times two to the last byte less 128.
@group(1) @binding(0) var materials: texture_2d<f32>;
const TEXELS: u32 = 4u;
const PI: f32 = 3.14159265;

struct Vertex {
    @location(0) position: vec3<f32>,
    // The normal in 1/32767ths, and the surface region in the last 16 bits.
    @location(1) packed: vec4<i32>,
}

struct Instance {
    // The rows of the 3 × 4 transform: rotation and translation.
    @location(2) row0: vec4<f32>,
    @location(3) row1: vec4<f32>,
    @location(4) row2: vec4<f32>,
    // Where the copy's materials start: its region 0's.
    @location(5) first_material: u32,
    // Where the copy's prints start, and where its materials' textures are listed; 0 for one
    // without.
    @location(6) first_print: u32,
    @location(7) textures: u32,
}

struct Out {
    // The depth pass and the shaded one after it must agree to the last bit.
    @invariant @builtin(position) clip: vec4<f32>,
    // On the surface itself also where a pixel is covered only in part.
    @location(0) @interpolate(perspective, centroid) normal: vec3<f32>,
    @location(1) @interpolate(perspective, centroid) world: vec3<f32>,
    @location(2) @interpolate(flat) base: vec4<f32>,
    @location(3) @interpolate(flat) finish: vec4<f32>,
    @location(4) @interpolate(flat) coat: vec4<f32>,
    @location(5) @interpolate(flat) emission: vec3<f32>,
    // The surface's own horizontal, on the board.
    @location(6) @interpolate(perspective, centroid) tangent: vec3<f32>,
    // The point in the mesh's own coordinates, at the pixel's middle, so the difference
    // between neighbours is true at an edge too.
    @location(7) @interpolate(perspective) local: vec3<f32>,
    // The copy's first material, its prints, its textures, and the surface region.
    @location(8) @interpolate(flat) printed: vec4<u32>,
    // The rows of the copy's rotation.
    @location(9) @interpolate(flat) turn0: vec3<f32>,
    @location(10) @interpolate(flat) turn1: vec3<f32>,
    @location(11) @interpolate(flat) turn2: vec3<f32>,
}

// Where a material's first texel is.
fn material_at(slot: u32) -> vec2<u32> {
    let per_row = textureDimensions(materials).x / TEXELS;
    return vec2<u32>(TEXELS * (slot % per_row), slot / per_row);
}

fn emission_at(at: vec2<u32>) -> vec3<f32> {
    let e = textureLoad(materials, at + vec2<u32>(3u, 0u), 0);
    return e.rgb * exp2(round(e.a * 255.0) - 128.0);
}

// The horizontal of a surface that faces `n`, in its mesh's own coordinates: seen from
// outside with z up, to the right along a wall, and to the right on a flat end with y up.
fn tangent_of(n: vec3<f32>) -> vec3<f32> {
    let across = vec3<f32>(-n.y, n.x, 0.0);
    let long = length(across);
    if long < 0.001 {
        return vec3<f32>(select(-1.0, 1.0, n.z >= 0.0), 0.0, 0.0);
    }
    return across / long;
}

// Whether surfaces of a material throw shadows: those that are opaque and take light.
fn casts(slot: u32) -> bool {
    let at = material_at(slot);
    return textureLoad(materials, at, 0).a >= 0.999
        && textureLoad(materials, at + vec2<u32>(1u, 0u), 0).z < 0.5;
}

fn world_of(v: Vertex, i: Instance) -> vec3<f32> {
    let p = vec4<f32>(v.position, 1.0);
    return vec3<f32>(dot(i.row0, p), dot(i.row1, p), dot(i.row2, p));
}

fn slot_of(v: Vertex, i: Instance) -> u32 {
    return i.first_material + (u32(v.packed.w) & 0xffffu);
}

fn place(v: Vertex, i: Instance, blended: bool) -> Out {
    let world = world_of(v, i);
    let n = vec4<f32>(vec3<f32>(v.packed.xyz) / 32767.0, 0.0);
    let t = vec4<f32>(tangent_of(n.xyz), 0.0);
    let at = material_at(slot_of(v, i));
    var o: Out;
    o.clip = view.view_proj * vec4<f32>(world, 1.0);
    o.normal = vec3<f32>(dot(i.row0, n), dot(i.row1, n), dot(i.row2, n));
    o.world = world;
    o.base = textureLoad(materials, at, 0);
    o.finish = textureLoad(materials, at + vec2<u32>(1u, 0u), 0);
    o.coat = textureLoad(materials, at + vec2<u32>(2u, 0u), 0);
    o.emission = emission_at(at);
    o.tangent = vec3<f32>(dot(i.row0, t), dot(i.row1, t), dot(i.row2, t));
    o.local = v.position;
    o.printed = vec4<u32>(i.first_material, i.first_print, i.textures, u32(v.packed.w) & 0xffffu);
    o.turn0 = i.row0.xyz;
    o.turn1 = i.row1.xyz;
    o.turn2 = i.row2.xyz;
    // A region belongs to one pass, and a clear one to neither. A triangle's corners share
    // a region, so all three land on one point and it covers nothing.
    if (o.base.a < 0.999) != blended || o.base.a == 0.0 {
        o.clip = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    return o;
}

@vertex
fn vs_opaque(v: Vertex, i: Instance) -> Out {
    return place(v, i, false);
}

@vertex
fn vs_blended(v: Vertex, i: Instance) -> Out {
    return place(v, i, true);
}

// The shadow map: what the key light sees of the casters.
@vertex
fn vs_map(v: Vertex, i: Instance) -> @builtin(position) vec4<f32> {
    if !casts(slot_of(v, i)) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    return view.light_proj * vec4<f32>(world_of(v, i), 1.0);
}

// How far a surface spreads what it mirrors: GGX, stretched along `t`.
struct Gloss {
    n: vec3<f32>,
    v: vec3<f32>,
    t: vec3<f32>,
    // The square of its GGX alpha, and of the one along `t`.
    a2: f32,
    along2: f32,
}

struct Surface {
    gloss: Gloss,
    // What it reflects face on, and what it scatters.
    f0: vec3<f32>,
    diffuse: vec3<f32>,
}

fn fifth(x: f32) -> f32 {
    let y = clamp(1.0 - x, 0.0, 1.0);
    return y * y * y * y * y;
}

// The gloss of a surface as rough as `rough`, stretched by `grain`: the roughness along `t`
// goes up to chalk's as glTF's KHR_materials_anisotropy has it.
fn gloss(n: vec3<f32>, v: vec3<f32>, t: vec3<f32>, rough: f32, grain: f32) -> Gloss {
    let a = rough * rough;
    let along = mix(a, 1.0, grain * grain);
    return Gloss(n, v, t, a * a, along * along);
}

// The part of a light from `l` that surfaces lying halfway to it mirror, with Smith's
// visibility.
fn glint(g: Gloss, l: vec3<f32>, h: vec3<f32>) -> f32 {
    let nv = max(dot(g.n, g.v), 0.001);
    let nl = max(dot(g.n, l), 0.0);
    let nh = max(dot(g.n, h), 0.0);
    let th = dot(g.t, h);
    let tv = dot(g.t, g.v);
    let tl = dot(g.t, l);
    let more = g.along2 - g.a2;
    let q = 1.0 + nh * nh * (g.a2 - 1.0) + th * th * (g.a2 / g.along2 - 1.0);
    let spread = g.a2 * sqrt(g.a2 / g.along2) / (q * q);
    let smith = nl * sqrt(nv * nv * (1.0 - g.a2) + g.a2 + more * tv * tv)
        + nv * sqrt(nl * nl * (1.0 - g.a2) + g.a2 + more * tl * tl);
    return spread * 0.5 / max(0.001, smith);
}

// What a light from `l` gives, with Schlick's Fresnel term.
fn direct(s: Surface, l: vec3<f32>) -> vec3<f32> {
    let h = normalize(s.gloss.v + l);
    let f = s.f0 + (1.0 - s.f0) * fifth(dot(s.gloss.v, h));
    return max(dot(s.gloss.n, l), 0.0) * ((1.0 - f) * s.diffuse + glint(s.gloss, l, h) * f);
}

// What the studio shows a reflection leaving `g`: soft room light, a tall softbox on the
// left and a cooler one behind, each blurred as far as the surface spreads it that way.
fn studio(g: Gloss) -> vec3<f32> {
    let r = reflect(-g.v, g.n);
    let blur = sqrt(vec2<f32>(g.a2) + (g.along2 - g.a2) * g.t.xy * g.t.xy);
    let w = vec2<f32>(0.14) + 0.65 * blur;
    let x = (r.x + 0.32) / w.x;
    let y = (r.y - 0.72) / (0.7 * w.y);
    let left = exp(-x * x) * smoothstep(-0.9, 0.2, r.z) / w.x;
    let back = exp(-y * y) / w.y;
    return vec3<f32>(0.14, 0.16, 0.20) + vec3<f32>(1.0, 0.97, 0.91) * (0.13 + 0.12 * r.z)
        + (left * vec3<f32>(1.0, 0.97, 0.9) + back * vec3<f32>(0.55, 0.65, 0.8)) * 0.23;
}

const AMBIENT: f32 = 0.31;
const KEY: f32 = 0.64;
const FILL: f32 = 0.19;

// Depth alone: it writes no colour.
@fragment
fn fs_depth(i: Out) -> @location(0) vec4<f32> {
    return vec4<f32>(0.0);
}

// The picture is sRGB, premultiplied, whatever the window takes: post.wgsl sees to that.
fn stored(rgb: vec3<f32>, a: f32) -> vec4<f32> {
    return vec4<f32>(rgb * a, a);
}

// One material, as its texels hold it.
struct Material {
    base: vec4<f32>,
    finish: vec4<f32>,
    coat: vec4<f32>,
    emission: vec3<f32>,
    // What a texture multiplies the base colour by, linear.
    tint: vec3<f32>,
}

// `m` as its texture has it here.
fn textured(m: Material, by: Varied) -> Material {
    var o = m;
    o.tint = by.base;
    o.finish.x *= by.metal;
    o.finish.y *= by.rough;
    o.coat.x *= by.coat;
    o.coat.z *= by.grain;
    o.emission *= by.glow;
    return o;
}

fn material(slot: u32) -> Material {
    let at = material_at(slot);
    return Material(
        textureLoad(materials, at, 0),
        textureLoad(materials, at + vec2<u32>(1u, 0u), 0),
        textureLoad(materials, at + vec2<u32>(2u, 0u), 0),
        emission_at(at),
        vec3<f32>(1.0),
    );
}

// What reaches a point, whatever it is made of.
struct Light {
    n: vec3<f32>,
    // Towards the viewer, and the surface's horizontal.
    v: vec3<f32>,
    level: vec3<f32>,
    // The key light that gets there, and how much of what comes from all around.
    key: f32,
    open: f32,
    // The spread of the slopes a pixel hides, along the horizontal and up from it.
    lost: vec2<f32>,
}

// `g` as rough as the slopes it hides make it too: they turn what it mirrors by twice their
// spread.
fn hiding(g: Gloss, lost: vec2<f32>, level: vec3<f32>) -> Gloss {
    if !RELIEF {
        return g;
    }
    let c = dot(g.t, level);
    let c2 = c * c;
    var o = g;
    o.along2 = min(g.along2 + 2.0 * mix(lost.y, lost.x, c2), 1.0);
    o.a2 = min(g.a2 + 2.0 * mix(lost.x, lost.y, c2), 1.0);
    return o;
}

// The light `m` sends to the viewer, linear.
fn seen(m: Material, w: Light) -> vec3<f32> {
    let base = to_linear(m.base.rgb) * m.tint;
    if m.finish.z > 0.5 {
        return base;
    }
    let metal = m.finish.x;
    let rough = max(m.finish.y, 0.04);
    let turn = m.coat.w * 255.0 / 256.0 * PI;
    let t = w.level * cos(turn) + cross(w.n, w.level) * sin(turn);
    var s: Surface;
    s.gloss = hiding(gloss(w.n, w.v, t, rough, m.coat.z), w.lost, w.level);
    s.f0 = mix(vec3<f32>(0.04), base, metal);
    s.diffuse = base * (1.0 - metal);
    let fill_from = normalize(1.7 * w.v - view.light);
    let edge = max(vec3<f32>(1.0 - rough), s.f0) - s.f0;
    let f = s.f0 + edge * fifth(dot(w.n, w.v));
    let lit = w.key * direct(s, view.light)
        + w.open * (AMBIENT * s.diffuse + FILL * direct(s, fill_from)
            + studio(s.gloss) * f * (1.0 - 0.45 * rough))
        + m.emission;
    if m.coat.x == 0.0 {
        return lit;
    }
    // The lacquer mirrors on its own, and keeps that much from what is under it.
    let coat_rough = max(m.coat.y, 0.04);
    var c: Surface;
    c.gloss = hiding(gloss(w.n, w.v, t, coat_rough, 0.0), w.lost, w.level);
    c.f0 = vec3<f32>(0.04);
    c.diffuse = vec3<f32>(0.0);
    let share = m.coat.x * (0.04 + max(0.96 - coat_rough, 0.0) * fifth(dot(w.n, w.v)));
    return lit * (1.0 - share)
        + m.coat.x * (w.key * direct(c, view.light) + w.open * FILL * direct(c, fill_from))
        + w.open * share * studio(c.gloss) * (1.0 - 0.45 * coat_rough);
}

@fragment
fn fs_main(i: Out) -> @location(0) vec4<f32> {
    let across = dpdx(i.local);
    let along = dpdy(i.local);
    if i.finish.z > 0.5 && i.printed.y == 0u {
        return stored(i.base.rgb, i.base.a);
    }
    // Only faces seen from outside are drawn, so the normal points at the viewer's side.
    let n = normalize(i.normal);
    let v = normalize(view.eye.xyz - i.world * view.eye.w);
    let level = normalize(i.tangent - n * dot(n, i.tangent));
    // The key light can be blocked; what comes from all around is only lost in corners.
    let power = view.map.y;
    var light = Light(n, v, level, power * KEY * key_seen(i.world, n), power * openness(i.world, n), vec2<f32>(0.0));
    var spot: Spot;
    spot.at = i.local;
    spot.across = across;
    spot.along = along;
    var own = Material(i.base, i.finish, i.coat, i.emission, vec3<f32>(1.0));
    var a = i.base.a;
    let texture = select(0u, texture_of(i.printed.z, i.printed.w), RELIEF);
    // Bands ask which way the surface looks, relief all of it.
    let turn = mat3x3<f32>(i.turn0, i.turn1, i.turn2);
    spot.n = turn * n;
    if RELIEF && (texture != 0u || i.printed.y != 0u) {
        spot.t = turn * level;
        spot.b = turn * cross(n, level);
        // Seen from outside, also on a copy that mirrors.
        spot.b *= sign(dot(cross(spot.n, spot.t), spot.b));
        spot = shifted(spot, texture, i.printed, turn * v);
        let by = varied(texture, spot);
        own = textured(own, by);
        a *= by.cover;
        let relief = composed(by, i.printed, spot);
        let slope = vec3<f32>(
            dot(i.turn0, relief.slope), dot(i.turn1, relief.slope), dot(i.turn2, relief.slope));
        light.n = normalize(n - slope);
        light.level = normalize(level - light.n * dot(light.n, level));
        light.lost = relief.lost;
    }
    var lit = seen(own, light);
    var next = select(0u, i.printed.y + 1u, i.printed.y != 0u);
    while next != 0u {
        let ink = print_at(next, spot, i.printed.z);
        if ink.cover > 0.0 {
            var m = material(i.printed.x + ink.slot);
            var cover = ink.cover;
            if RELIEF {
                let by = varied(ink.paint, spot);
                m = textured(m, by);
                cover *= by.cover;
            }
            // Source over, each colour weighed by how much of it there is.
            let under = a * (1.0 - cover);
            let over = m.base.a * cover;
            a = under + over;
            lit = (lit * under + seen(m, light) * over) / max(a, 0.0001);
        }
        next = ink.next;
    }
    return stored(to_srgb(lit), a);
}
