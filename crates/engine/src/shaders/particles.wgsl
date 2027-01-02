// Smoke, sparks, mist and drips (docs: `particles.rs`). Where a particle is follows from its number
// and the time alone, so nothing is kept from one frame to the next.

#import bevy_pbr::{
    mesh_functions::{get_tag, get_world_from_local},
    mesh_view_bindings::{globals, view},
    view_transformations::position_world_to_clip,
}

struct Emitter {
    // The axes of the place they come from, and where it is. w of the last: its size.
    x: vec4<f32>,
    y: vec4<f32>,
    z: vec4<f32>,
    at: vec4<f32>,
    // xyz: the size of the shape. w: 0 for a box, 1 for a cylinder, 2 for a ball.
    shape: vec4<f32>,
    // Pairs of a value and by how much it differs in all: speed and the angle away from up.
    speed_away: vec4<f32>,
    // The angle around up, and the radius.
    around_radius: vec4<f32>,
    // The seconds of a life, and the speed of turning.
    seconds_spin: vec4<f32>,
    // The first angle. z: 1 if some turn the other way. w: drag.
    angle: vec4<f32>,
    // What pulls the same way everywhere. w: how many particles there are.
    pull: vec4<f32>,
    // A place that pulls, and how much.
    center: vec4<f32>,
    // The colour of all. w: 1 if they only add light.
    color: vec4<f32>,
    fade: vec4<f32>,
    steps: vec4<f32>,
    colors: array<vec4<f32>, 3>,
    // How many pictures there are, the first and its range, and the last. The last is below 0 when
    // each particle keeps one picture.
    pictures: vec4<f32>,
    sizes: array<vec4<f32>, 4>,
    cells: array<vec4<f32>, 64>,
    // x: seconds until a number is used again.
    period: vec4<f32>,
    // x: 1 if the gradient gives the colour. y: 1 if it gives the clearness. z: how bright all is.
    gradient: vec4<f32>,
}

@group(#{MATERIAL_BIND_GROUP}) @binding(0) var<uniform> emitter: Emitter;
@group(#{MATERIAL_BIND_GROUP}) @binding(1) var picture: texture_2d<f32>;
@group(#{MATERIAL_BIND_GROUP}) @binding(2) var picture_sampler: sampler;
@group(#{MATERIAL_BIND_GROUP}) @binding(3) var gradient: texture_2d<f32>;
@group(#{MATERIAL_BIND_GROUP}) @binding(4) var gradient_sampler: sampler;

// Nearer than this a particle fades, so that none fills the view.
const NEAR: f32 = 60.0;
// STAND-IN(#1321): the game lets a particle fade where it cuts into a wall. Here it lies this much
// nearer than it is, at most, so that the flame of a torch is not cut off by the wall behind it.
const BEFORE: f32 = 16.0;

struct ParticleOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) near: f32,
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

fn one_of(range: vec2<f32>, chance: f32) -> f32 {
    return range.x + range.y * (chance - 0.5);
}

fn part_way(a: f32, b: f32, at: f32) -> f32 {
    return select(step(b, at), clamp((at - a) / (b - a), 0.0, 1.0), b > a);
}

fn color_at(life: f32) -> vec4<f32> {
    var color: vec4<f32>;
    if life < emitter.steps.z {
        color = mix(emitter.colors[0], emitter.colors[1], part_way(emitter.steps.x, emitter.steps.y, life));
    } else {
        color = mix(emitter.colors[1], emitter.colors[2], part_way(emitter.steps.z, emitter.steps.w, life));
    }
    if life < emitter.fade.x {
        color.a *= life / emitter.fade.x;
    }
    if life > emitter.fade.y && emitter.fade.y < 1.0 {
        color.a *= (1.0 - life) / (1.0 - emitter.fade.y);
    }
    return color;
}

fn size_at(life: f32) -> f32 {
    let at = clamp(life, 0.0, 1.0) * 15.0;
    let low = u32(at);
    let high = min(low + 1u, 15u);
    return mix(emitter.sizes[low / 4u][low % 4u], emitter.sizes[high / 4u][high % 4u], fract(at));
}

@vertex
fn vertex(
    @builtin(instance_index) instance: u32,
    @location(0) corner: vec3<f32>,
) -> ParticleOutput {
    var out: ParticleOutput;
    // Outside of the view.
    out.clip_position = vec4<f32>(2.0, 2.0, 2.0, 1.0);
    let number = corner.z;
    if number >= emitter.pull.w {
        return out;
    }
    let tag = get_tag(instance);
    // Two things of one kind do not smoke in step.
    let ahead = random(vec3<u32>(tag, 5u, 6u)).x;
    let turns = globals.time / emitter.period.x + ahead + 1.0 - number / emitter.pull.w;
    let age = fract(turns) * emitter.period.x;
    let cycle = u32(turns);
    let seed = u32(number) + tag * 1024u;
    let a = random(vec3<u32>(seed, cycle, 1u));
    let b = random(vec3<u32>(seed, cycle, 2u));
    let c = random(vec3<u32>(seed, cycle, 3u));
    let d = random(vec3<u32>(seed, cycle, 4u));
    let seconds = one_of(emitter.seconds_spin.xy, a.x);
    if seconds <= 0.0 || age >= seconds {
        return out;
    }
    let life = age / seconds;

    var start: vec3<f32>;
    let around = 6.2831853 * b.x;
    if emitter.shape.w < 0.5 {
        start = (2.0 * b - 1.0) * emitter.shape.xyz;
    } else if emitter.shape.w < 1.5 {
        let radius = emitter.shape.x * sqrt(b.y);
        start = vec3<f32>(cos(around) * radius, sin(around) * radius, (2.0 * b.z - 1.0) * emitter.shape.y);
    } else {
        let up = 2.0 * b.y - 1.0;
        let side = sqrt(max(1.0 - up * up, 0.0));
        start = vec3<f32>(cos(around) * side, sin(around) * side, up)
            * emitter.shape.x * pow(b.z, 0.3333);
    }
    let axes = mat3x3<f32>(emitter.x.xyz, emitter.y.xyz, emitter.z.xyz);
    var place = emitter.at.xyz + axes * start * emitter.at.w;

    let away = one_of(emitter.speed_away.zw, a.y);
    let side = one_of(emitter.around_radius.xy, a.z);
    let way = axes * vec3<f32>(sin(away) * cos(side), sin(away) * sin(side), cos(away));
    let speed = way * one_of(emitter.speed_away.xy, c.x);
    var pull = emitter.pull.xyz;
    let toward = emitter.center.xyz - place;
    pull += toward / max(length(toward), 1.0) * emitter.center.w;
    let drag = emitter.angle.w;
    if drag > 0.01 {
        let slowed = (1.0 - exp(-drag * age)) / drag;
        place += speed * slowed + pull * (age - slowed) / drag;
    } else {
        place += speed * age + 0.5 * pull * age * age;
    }

    let world = get_world_from_local(instance);
    let middle = (world * vec4<f32>(place, 1.0)).xyz;
    let radius = one_of(emitter.around_radius.zw, c.y) * size_at(life) * length(world[0].xyz);
    var spin = one_of(emitter.seconds_spin.zw, c.z);
    if emitter.angle.z > 0.5 && d.x < 0.5 {
        spin = -spin;
    }
    let angle = one_of(emitter.angle.xy, d.y) + spin * age;
    let right = view.world_from_view[0].xyz;
    let up = view.world_from_view[1].xyz;
    let across = right * cos(angle) + up * sin(angle);
    let along = up * cos(angle) - right * sin(angle);
    let seen = middle + (across * corner.x + along * corner.y) * radius;

    var cell = vec4<f32>(0.0, 1.0, 0.0, 1.0);
    let count = emitter.pictures.x;
    if count > 0.5 {
        var which = floor(d.z * count);
        if emitter.pictures.w >= 0.0 {
            let first = one_of(emitter.pictures.yz, d.z);
            which = floor(mix(first, emitter.pictures.w, life));
        }
        cell = emitter.cells[u32(clamp(which, 0.0, count - 1.0))];
    }
    out.uv = vec2<f32>(
        cell.x + cell.y * (0.5 + 0.5 * corner.x),
        cell.z + cell.w * (0.5 - 0.5 * corner.y),
    );
    out.color = color_at(life) * vec4<f32>(emitter.color.rgb, 1.0);
    out.near = smoothstep(0.0, NEAR, distance(middle, view.world_position));
    out.clip_position = position_world_to_clip(seen);
    // Only what covers it changes, not where it is in the picture.
    let to_eye = view.world_position - seen;
    let nearer = min(min(radius, BEFORE), 0.5 * length(to_eye));
    let depth = position_world_to_clip(seen + normalize(to_eye) * nearer);
    out.clip_position.z = depth.z / depth.w * out.clip_position.w;
    return out;
}

fn gradient_at(x: f32, y: f32) -> vec4<f32> {
    // The sampler repeats, so the edges stay half a texel away.
    let half_texel = 0.5 / vec2<f32>(textureDimensions(gradient));
    let uv = clamp(vec2<f32>(x, y), half_texel, vec2<f32>(1.0) - half_texel);
    return textureSampleLevel(gradient, gradient_sampler, uv, 0.0);
}

@fragment
fn fragment(in: ParticleOutput) -> @location(0) vec4<f32> {
    let texel = textureSample(picture, picture_sampler, in.uv);
    var color = texel * in.color;
    // As `effect_palette_functions.wgsl` does for the sheets of a fire.
    if emitter.gradient.x > 0.5 {
        color = vec4<f32>(gradient_at(texel.g, in.color.r).rgb, color.a);
    }
    if emitter.gradient.y > 0.5 {
        color.a = gradient_at(texel.a, in.color.a).a;
    }
    let alpha = clamp(color.a, 0.0, 1.0) * in.near;
    // What only adds light covers nothing behind it.
    return vec4<f32>(color.rgb * emitter.gradient.z * alpha, alpha * (1.0 - emitter.color.w));
}
