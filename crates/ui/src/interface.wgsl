// Lays the small pictures of the interface over each other, and the result over the frame.
// All colours are in the steps of the screen (sRGB), because the movies were made for that.

#import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput

struct Quad {
    @location(0) place: vec4<f32>,
    @location(1) origin: vec4<f32>,
    @location(2) times: vec4<f32>,
    @location(3) plus: vec4<f32>,
    @location(4) cut: vec4<f32>,
}

struct Corner {
    @builtin(position) position: vec4<f32>,
    // From a pixel of the screen to one of the page.
    @location(0) @interpolate(flat) away: vec2<f32>,
    @location(1) @interpolate(flat) page: i32,
    @location(2) @interpolate(flat) times: vec4<f32>,
    @location(3) @interpolate(flat) plus: vec4<f32>,
    @location(4) @interpolate(flat) cut: vec4<f32>,
}

@group(0) @binding(0) var pages: texture_2d_array<f32>;
@group(0) @binding(1) var<uniform> screen: vec4<f32>;

@vertex
fn corner(@builtin(vertex_index) index: u32, quad: Quad) -> Corner {
    let side = vec2<f32>(f32(index & 1u), f32(index >> 1u));
    let at = (quad.place.xy + side * quad.place.zw) / screen.xy;
    var out: Corner;
    out.position = vec4<f32>(at.x * 2.0 - 1.0, 1.0 - at.y * 2.0, 0.0, 1.0);
    out.away = quad.origin.xy - quad.place.xy;
    out.page = i32(quad.origin.z);
    out.times = quad.times;
    out.plus = quad.plus;
    out.cut = quad.cut;
    return out;
}

@fragment
fn lay(in: Corner) -> @location(0) vec4<f32> {
    let pixel = floor(in.position.xy);
    let found = textureLoad(pages, vec2<i32>(pixel + in.away), in.page, 0);
    let plain = vec4<f32>(found.rgb / max(found.a, 1e-6), found.a);
    let tinted = clamp(plain * in.times + in.plus * step(1e-6, found.a), vec4(0.0), vec4(1.0));
    var seen = 1.0;
    if in.cut.z >= 0.0 {
        seen = textureLoad(pages, vec2<i32>(pixel + in.cut.xy), i32(in.cut.z), 0).a;
    }
    return vec4<f32>(tinted.rgb * tinted.a, tinted.a) * seen;
}

@group(0) @binding(0) var frame: texture_2d<f32>;
@group(0) @binding(1) var interface_picture: texture_2d<f32>;

fn to_steps(light: vec3<f32>) -> vec3<f32> {
    let held = clamp(light, vec3(0.0), vec3(1.0));
    return select(1.055 * pow(held, vec3(1.0 / 2.4)) - 0.055, held * 12.92, held <= vec3(0.0031308));
}

fn to_light(steps: vec3<f32>) -> vec3<f32> {
    return select(pow((steps + 0.055) / 1.055, vec3(2.4)), steps / 12.92, steps <= vec3(0.04045));
}

@fragment
fn over(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let at = vec2<i32>(in.position.xy);
    let under = textureLoad(frame, at, 0);
    let top = textureLoad(interface_picture, at, 0);
    if top.a <= 0.0 && all(top.rgb <= vec3(0.0)) {
        return under;
    }
    return vec4<f32>(to_light(min(top.rgb + to_steps(under.rgb) * (1.0 - top.a), vec3(1.0))), under.a);
}
