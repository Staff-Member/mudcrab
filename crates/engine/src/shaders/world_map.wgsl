// The land of the world map (docs: `world_map/land.rs`). One light from the north-west gives it its
// relief, and the land at the edge of the world goes over into the background.

#import bevy_pbr::{forward_io::VertexOutput, mesh_view_bindings::view}

struct MapLand {
    // The colour of what has no texture, and of the background.
    plain: vec4<f32>,
    far: vec4<f32>,
    // x: 1 for a texture with the bytes of the game, which are not linear. y: 1 to leave out what
    // is clear. z: 1 with a normal map. w: 1 without a texture.
    flags: vec4<f32>,
}

@group(#{MATERIAL_BIND_GROUP}) @binding(0) var<uniform> land: MapLand;
@group(#{MATERIAL_BIND_GROUP}) @binding(1) var colours: texture_2d<f32>;
@group(#{MATERIAL_BIND_GROUP}) @binding(2) var colour_sampler: sampler;
@group(#{MATERIAL_BIND_GROUP}) @binding(3) var normals: texture_2d<f32>;

const LIGHT: vec3<f32> = vec3<f32>(-0.52, 0.68, -0.52);
const SHADE: f32 = 0.42;
const SUN: f32 = 0.95;
// Where the land begins to go over into the background, and where it is gone.
const FADES: f32 = 190000.0;
const GONE: f32 = 420000.0;

fn bytes(linear: vec3<f32>) -> vec3<f32> {
    return pow(max(linear, vec3(0.0)), vec3(1.0 / 2.2));
}

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let texel = textureSample(colours, colour_sampler, in.uv);
    let bump = textureSample(normals, colour_sampler, in.uv).xyz * 2.0 - 1.0;
    if land.flags.y > 0.5 && texel.a < 0.5 {
        discard;
    }
    var colour = select(bytes(texel.rgb), texel.rgb, land.flags.x > 0.5);
    colour = select(colour, land.plain.rgb, land.flags.w > 0.5);
    var normal = normalize(in.world_normal);
    if land.flags.z > 0.5 {
        // The map has east, north and up.
        normal = normalize(normal + vec3(bump.x, 0.0, -bump.y));
    }
    colour *= SHADE + SUN * max(dot(normal, LIGHT), 0.0);
    let away = distance(in.world_position.xyz, view.world_position);
    colour = mix(colour, land.far.rgb, smoothstep(FADES, GONE, away));
    return vec4(pow(colour, vec3(2.2)), 1.0);
}
