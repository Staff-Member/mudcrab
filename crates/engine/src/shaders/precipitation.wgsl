// Rain and snow (docs: `precipitation.rs`). The place of a particle follows from its number: a point
// of a box that repeats itself, moved on by the time. Each adds its light to the picture.

#import bevy_pbr::{
    mesh_view_bindings::view,
    view_transformations::position_world_to_clip,
}

struct FallUniform {
    // The middle of the box, and its side.
    middle: vec4<f32>,
    // How far the box moved through the particles, as a share of its side. w: the turn so far.
    moved: vec4<f32>,
    // The way they fall. w: the length of a streak.
    way: vec4<f32>,
    // The width and the height to each side, and how far flakes swing at least and at most.
    shape: vec4<f32>,
    // x: layers of particles. y: 1 for snow. zw: pictures in the texture.
    look: vec4<f32>,
    // The light on them. w: the range of the first turn.
    light: vec4<f32>,
    // x: the size of a square of the map of roofs. y: squares on its side. zw: the one that the
    // camera is in.
    roofs: vec4<f32>,
}

@group(#{MATERIAL_BIND_GROUP}) @binding(0) var<uniform> fall: FallUniform;
@group(#{MATERIAL_BIND_GROUP}) @binding(1) var fall_texture: texture_2d<f32>;
@group(#{MATERIAL_BIND_GROUP}) @binding(2) var fall_sampler: sampler;
@group(#{MATERIAL_BIND_GROUP}) @binding(3) var roof_heights: texture_2d<f32>;

// Particles in a layer (`PARTICLES`).
const LAYER: f32 = 1000.0;
// Nearer than this a particle fades, so that none fills the view.
const NEAR: f32 = 40.0;
// The share of the box at its edge over which particles fade.
const EDGE: f32 = 0.1;

struct FallVertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) alpha: f32,
}

// Three numbers from 0 to 1 that look random (PCG, Jarzynski and Olano 2020).
fn random(seed: vec3<u32>) -> vec3<f32> {
    var v = seed * 1664525u + 1013904223u;
    v.x += v.y * v.z;
    v.y += v.z * v.x;
    v.z += v.x * v.y;
    v ^= v >> vec3<u32>(16u);
    v.x += v.y * v.z;
    v.y += v.z * v.x;
    v.z += v.x * v.y;
    return vec3<f32>(v >> vec3<u32>(8u)) / 16777216.0;
}

fn roof_over(place: vec3<f32>) -> f32 {
    let side = i32(fall.roofs.y);
    let square = vec2<i32>(floor(place.xz / fall.roofs.x));
    // Farther away than the map reaches no roof is known.
    let from_low = square - vec2<i32>(fall.roofs.zw) + side / 2;
    if any(from_low < vec2<i32>(0)) || any(from_low >= vec2<i32>(side)) {
        return -1.0e9;
    }
    let at = ((square % side) + side) % side;
    return textureLoad(roof_heights, at, 0).r;
}

@vertex
fn vertex(@location(0) corner: vec3<f32>) -> FallVertexOutput {
    var out: FallVertexOutput;
    // Outside of the view.
    out.clip_position = vec4<f32>(2.0, 2.0, 2.0, 1.0);
    let number = corner.z;
    let strength = clamp(fall.look.x - floor(number / LAYER), 0.0, 1.0);
    if strength <= 0.0 {
        return out;
    }
    let seed = u32(number);
    let first = random(vec3<u32>(seed, 1u, 2u));
    let second = random(vec3<u32>(seed, 3u, 4u));
    let share = fract(first + fall.moved.xyz) - 0.5;
    var place = fall.middle.xyz + share * fall.middle.w;
    let snow = fall.look.y > 0.5;
    let angle = second.x * fall.light.w + fall.moved.w;
    if snow {
        let swing = mix(fall.shape.z, fall.shape.w, second.y);
        place += swing * vec3<f32>(cos(angle), 0.0, sin(angle));
    }
    if place.y < roof_over(place) {
        return out;
    }
    let toward = place - view.world_position;
    let distance = length(toward);
    let ray = toward / max(distance, 1.0e-3);
    var across: vec3<f32>;
    var along: vec3<f32>;
    // One pixel at this distance, in units of the world.
    let pixel = 2.0 * distance / (view.clip_from_view[1][1] * view.viewport.w);
    var half_width = fall.shape.x;
    if snow {
        let right = normalize(cross(ray, vec3<f32>(0.0, 1.0, 1.0e-3)));
        let up = cross(right, ray);
        across = right * cos(angle) + up * sin(angle);
        along = up * cos(angle) - right * sin(angle);
    } else {
        across = normalize(cross(ray, fall.way.xyz) + vec3<f32>(1.0e-5));
        along = -fall.way.xyz;
    }
    // What is thinner than a pixel is drawn a pixel wide and fainter, so that it does not flicker.
    let width = max(half_width, 0.5 * pixel);
    let thin = half_width / width;
    let height = select(0.5 * fall.way.w, max(fall.shape.y, 0.5 * pixel), snow);
    place += across * corner.x * width + along * corner.y * height;

    let pictures = fall.look.zw;
    let picture = floor(second.z * pictures.x * pictures.y);
    let cell = vec2<f32>(picture % pictures.x, floor(picture / pictures.x));
    out.uv = (cell + vec2<f32>(0.5 + 0.5 * corner.x, 0.5 - 0.5 * corner.y)) / pictures;
    let edge = max(abs(share.x), max(abs(share.y), abs(share.z)));
    out.alpha = strength * thin * smoothstep(0.0, NEAR, distance)
        * clamp((0.5 - edge) / EDGE, 0.0, 1.0);
    out.clip_position = position_world_to_clip(place);
    return out;
}

@fragment
fn fragment(in: FallVertexOutput) -> @location(0) vec4<f32> {
    let texel = textureSample(fall_texture, fall_sampler, in.uv);
    return vec4<f32>(texel.rgb * fall.light.rgb, texel.a * in.alpha);
}
