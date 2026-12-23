// REDA's 3D mesh shader: placed, coloured triangle meshes, lit by one light that moves
// with the view. Positions are millimetres in each mesh's own frame; an instance's 3 × 4
// transform takes them to the board's frame, and the view matrix to clip space.

struct View {
    // Board millimetres to clip space, column-major.
    view_proj: mat4x4<f32>,
    // The direction towards the light, in board coordinates, unit length.
    light: vec3<f32>,
    // 1 when the target stores sRGB, so the shader must output linear colour.
    srgb: u32,
}

@group(0) @binding(0) var<uniform> view: View;

struct Vertex {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
}

struct Instance {
    // The rows of the 3 × 4 transform: rotation and translation.
    @location(2) row0: vec4<f32>,
    @location(3) row1: vec4<f32>,
    @location(4) row2: vec4<f32>,
    // sRGB with straight alpha.
    @location(5) colour: vec4<f32>,
}

struct Out {
    @builtin(position) clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) colour: vec4<f32>,
}

@vertex
fn vs_main(v: Vertex, i: Instance) -> Out {
    let p = vec4<f32>(v.position, 1.0);
    let world = vec3<f32>(dot(i.row0, p), dot(i.row1, p), dot(i.row2, p));
    let n = vec4<f32>(v.normal, 0.0);
    var o: Out;
    o.clip = view.view_proj * vec4<f32>(world, 1.0);
    o.normal = vec3<f32>(dot(i.row0, n), dot(i.row1, n), dot(i.row2, n));
    o.colour = i.colour;
    return o;
}

fn to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

// The share of a face's colour an unlit face keeps, and a face lit from behind gets back.
const AMBIENT: f32 = 0.45;
const BACK: f32 = 0.25;

@fragment
fn fs_main(i: Out) -> @location(0) vec4<f32> {
    // Only faces seen from outside are drawn, so the normal points at the viewer's side.
    let n = normalize(i.normal);
    let d = dot(n, view.light);
    let diffuse = max(d, 0.0) + BACK * max(-d, 0.0);
    var rgb = i.colour.rgb * (AMBIENT + (1.0 - AMBIENT) * diffuse);
    if view.srgb != 0u {
        rgb = to_linear(rgb);
    }
    let a = i.colour.a;
    return vec4<f32>(rgb * a, a);
}
