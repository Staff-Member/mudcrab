// The sun disc and its glare, the moons and the stars. Each adds `colour x alpha` to the sky behind
// it (docs: `sky_bodies.rs`; SPEC-4 sections 8.3 to 8.5 and 9.1). Not fogged and not lit.

#import bevy_pbr::{
    mesh_functions::{get_world_from_local, mesh_position_local_to_world},
    view_transformations::position_world_to_clip,
}

struct BodyUniform {
    // The colour as record bytes / 255, and how much of the body shows.
    colour: vec4<f32>,
    // x: the scale of the colour. y: the light added to it. z: 1 for the `skyrim` pixel on raw
    // bytes. w: 1 for stars.
    params: vec4<f32>,
    // Three vectors for each moon: its middle (w: 1 when it hides stars), its right and upper sides.
    moons: array<vec4<f32>, 6>,
}

@group(#{MATERIAL_BIND_GROUP}) @binding(0) var<uniform> body: BodyUniform;
@group(#{MATERIAL_BIND_GROUP}) @binding(1) var body_texture: texture_2d<f32>;
@group(#{MATERIAL_BIND_GROUP}) @binding(2) var body_sampler: sampler;
@group(#{MATERIAL_BIND_GROUP}) @binding(3) var moon_mask: texture_2d<f32>;

// The height over which stars fade at the horizon, for a star model of radius 16.
const HORIZON: f32 = 17.0;
// World units in a unit of the sky (`SCALE`).
const SCALE: f32 = 64.0;
// Below this the mask of a moon does not hide stars.
const MASK_EDGE: f32 = 0.502;
const STAR_BOOST: f32 = 1.5;

struct Vertex {
    @builtin(instance_index) instance_index: u32,
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
}

struct BodyVertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    // From the middle of the sky, in units of the world.
    @location(1) direction: vec3<f32>,
}

@vertex
fn vertex(vertex: Vertex) -> BodyVertexOutput {
    let world_from_local = get_world_from_local(vertex.instance_index);
    let place = mesh_position_local_to_world(world_from_local, vec4<f32>(vertex.position, 1.0)).xyz;
    let clip = position_world_to_clip(place);
    var out: BodyVertexOutput;
    // On the far plane, like the dome (sky.wgsl).
    out.clip_position = vec4<f32>(clip.xy, 0.0, clip.w);
    out.uv = vertex.uv;
    // Stars turn about the middle of the sky; the other bodies do not use this.
    out.direction = (world_from_local * vec4<f32>(vertex.position, 0.0)).xyz;
    return out;
}

fn srgb_to_linear(colour: vec3<f32>) -> vec3<f32> {
    let low = colour / 12.92;
    let high = pow((colour + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(high, low, colour <= vec3<f32>(0.04045));
}

// How much of a star the moon with its first vector at `first` leaves.
fn past_moon(direction: vec3<f32>, first: u32) -> f32 {
    let middle = body.moons[first];
    let ahead = dot(direction, middle.xyz);
    if middle.w < 0.5 || ahead <= 0.0 {
        return 1.0;
    }
    let at = vec2<f32>(
        dot(direction, body.moons[first + 1u].xyz),
        dot(direction, body.moons[first + 2u].xyz),
    ) / ahead;
    if any(abs(at) > vec2<f32>(1.0)) {
        return 1.0;
    }
    let uv = vec2<f32>(0.5 + 0.5 * at.x, 0.5 - 0.5 * at.y);
    let mask = textureSampleLevel(moon_mask, body_sampler, uv, 0.0).a;
    return select(1.0, 0.0, mask >= MASK_EDGE);
}

@fragment
fn fragment(in: BodyVertexOutput) -> @location(0) vec4<f32> {
    let texel = textureSample(body_texture, body_sampler, in.uv);
    var colour = texel.rgb * body.colour.rgb;
    var alpha = texel.a * body.colour.a;
    var boost = 1.0;
    if body.params.w > 0.5 {
        boost = STAR_BOOST;
        alpha *= clamp(in.direction.y / (HORIZON * SCALE), 0.0, 1.0);
        alpha *= past_moon(in.direction, 0u) * past_moon(in.direction, 3u);
    }
    if body.params.z < 0.5 {
        colour = srgb_to_linear(colour); // colour-space: mudcrab profile only
    }
    return vec4<f32>(boost * (colour * body.params.x + vec3<f32>(body.params.y)), alpha);
}
