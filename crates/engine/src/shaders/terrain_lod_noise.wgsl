#import engine::terrain_blend::{ARRIVING_LAND_DEPTH_SCALE, LodOverlap, TerrainLodSettings, lod_block_normal, lod_clip_z_bias, lod_land_drop, lod_overlap_cell, noisy_land_colour}

#import bevy_pbr::{
    forward_io::{Vertex, VertexOutput, FragmentOutput},
    mesh_bindings::mesh,
    mesh_functions,
    mesh_view_bindings::view,
    pbr_bindings,
    pbr_types::{
        STANDARD_MATERIAL_FLAGS_BASE_COLOR_TEXTURE_BIT,
        STANDARD_MATERIAL_FLAGS_RETAIL_LIGHTING_BIT,
        STANDARD_MATERIAL_FLAGS_UNLIT_BIT,
    },
    pbr_fragment::pbr_input_from_standard_material,
    pbr_functions,
    pbr_functions::{
        alpha_discard, apply_pbr_lighting, calculate_tbn_mikktspace,
        main_pass_post_lighting_processing,
    },
    view_transformations::position_world_to_clip,
}

@group(#{MATERIAL_BIND_GROUP}) @binding(100) var land_noise: texture_2d<f32>;
@group(#{MATERIAL_BIND_GROUP}) @binding(101) var land_noise_sampler: sampler;
@group(#{MATERIAL_BIND_GROUP}) @binding(102) var<uniform> lod_settings: TerrainLodSettings;
@group(#{MATERIAL_BIND_GROUP}) @binding(103) var<storage, read> lod_overlap: LodOverlap;

struct GrassTint {
    // xy: the point of the map at the render origin. z: points per unit. w: where the colour ends,
    // in units from the eye; 0 without a map.
    place: vec4<f32>,
    // The colour times the share of the ground that it covers, and that share. 512 points a row.
    texels: array<u32>,
}
@group(#{MATERIAL_BIND_GROUP}) @binding(104) var<storage, read> grass_tint: GrassTint;

fn grass_tint_point(at: vec2<i32>) -> vec4<f32> {
    let wrapped = vec2<u32>(at & vec2<i32>(511));
    return unpack4x8unorm(grass_tint.texels[wrapped.y * 512u + wrapped.x]);
}

// The land with the grass that grows there (`grass/tint.rs`), which is too far away to be drawn.
fn grassy_land(base: vec3<f32>, world: vec3<f32>) -> vec3<f32> {
    let end = grass_tint.place.w;
    let distance = length(world.xz - view.world_position.xz);
    if distance >= end {
        return base;
    }
    let point = grass_tint.place.xy + vec2<f32>(world.x, -world.z) * grass_tint.place.z - 0.5;
    let low = floor(point);
    let part = point - low;
    let at = vec2<i32>(low);
    let south = mix(grass_tint_point(at), grass_tint_point(at + vec2<i32>(1, 0)), part.x);
    let north = mix(grass_tint_point(at + vec2<i32>(0, 1)), grass_tint_point(at + vec2<i32>(1, 1)), part.x);
    let grass = mix(south, north, part.y) * clamp((end - distance) / (0.25 * end), 0.0, 1.0);
    return base * (1.0 - grass.a) + grass.rgb;
}

// Whether the point, with the 15 units around it, touches a cell whose near land is not drawn yet.
fn over_undrawn_land(creation_xy: vec2<f32>) -> bool {
    let rect = lod_overlap.rect;
    for (var corner = 0u; corner < 4u; corner += 1u) {
        let column = u32(lod_overlap_cell(creation_xy.x, rect.x, rect.z, select(-15.0, 15.0, (corner & 1u) != 0u)));
        let row = u32(lod_overlap_cell(creation_xy.y, rect.y, rect.w, select(-15.0, 15.0, (corner & 2u) != 0u)));
        if ((lod_overlap.holes[row / 4u][row % 4u] >> column) & 1u) != 0u {
            return true;
        }
    }
    return false;
}

// Whether the point lies in a cell whose real ground blends in.
fn in_arriving_cell(creation_xy: vec2<f32>) -> bool {
    let rect = lod_overlap.arriving_rect;
    let delta = abs(creation_xy - rect.xy);
    if delta.x > rect.z + 15.0 || delta.y > rect.w + 15.0 {
        return false;
    }
    let column = u32(lod_overlap_cell(creation_xy.x, rect.x, rect.z, 0.0));
    let row = u32(lod_overlap_cell(creation_xy.y, rect.y, rect.w, 0.0));
    return ((lod_overlap.arriving[row / 4u][row % 4u] >> column) & 1u) != 0u;
}

@vertex
fn vertex(in: Vertex) -> VertexOutput {
    var out: VertexOutput;
    let world_from_local = mesh_functions::get_world_from_local(in.instance_index);
#ifdef VERTEX_NORMALS
    out.world_normal = mesh_functions::mesh_normal_local_to_world(in.normal, in.instance_index);
#endif
#ifdef VERTEX_POSITIONS
    out.world_position = mesh_functions::mesh_position_local_to_world(world_from_local, vec4<f32>(in.position, 1.0));
    let creation_xy = vec2<f32>(out.world_position.x, -out.world_position.z);
    let drop = lod_land_drop(
        creation_xy,
        out.world_position.y,
        lod_overlap.rect,
        lod_settings.flags.y,
        lod_settings.flags.z,
    );
    if drop > 0.0 && !over_undrawn_land(creation_xy) {
        out.world_position.y -= drop;
    }
    var clip = position_world_to_clip(out.world_position.xyz);
    clip.z = lod_clip_z_bias(clip.z, clip.w);
    if in_arriving_cell(creation_xy) {
        clip.z *= ARRIVING_LAND_DEPTH_SCALE;
    }
    out.position = clip;
#endif
#ifdef VERTEX_UVS_A
    out.uv = in.uv;
#endif
#ifdef VERTEX_UVS_B
    out.uv_b = in.uv_b;
#endif
#ifdef VERTEX_TANGENTS
    out.world_tangent = mesh_functions::mesh_tangent_local_to_world(world_from_local, in.tangent, in.instance_index);
#endif
#ifdef VERTEX_COLORS
    out.color = in.color;
#endif
#ifdef VERTEX_OUTPUT_INSTANCE_INDEX
    out.instance_index = in.instance_index;
#endif
#ifdef VISIBILITY_RANGE_DITHER
    out.visibility_range_dither = mesh_functions::get_visibility_range_dither_level(in.instance_index, world_from_local[3]);
#endif
    return out;
}

// Ordinary exterior terrain LOD uses the non-projected key 12000005.
// Key selection: https://github.com/Mudcrab-Team/skyrim_decomp/pull/947, G01.
//
// A retail surface (the `skyrim` profile) takes the LOD land inputs of
// https://github.com/Mudcrab-Team/skyrim_decomp/pull/946, G02 to G05: the block diffuse and normal
// are read at mip 0 with the chunk material's clamp, linear sampler (RF-S9-A1-5), the vertex colour
// is white (RF-S9-A1-7), and the normal keeps its length (RF-S9-A1-6). The explicit level also
// keeps the engine's anisotropic world sampler from filtering these maps. The light sum, the
// output tail, the lack of a sun shadow and the lack of specular come from the matte retail path
// (RF-S9-A1-8).
@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
#ifdef VISIBILITY_RANGE_DITHER
    // The depth prepass leaves out the same pixels (`fade_in.rs`).
    pbr_functions::visibility_range_dither(in.position, in.visibility_range_dither);
#endif
    var input = pbr_input_from_standard_material(in, is_front);
    let retail = (input.material.flags & STANDARD_MATERIAL_FLAGS_RETAIL_LIGHTING_BIT) != 0u;
#ifdef VERTEX_UVS_A
#ifdef STANDARD_MATERIAL_BASE_COLOR_UV_B
    let base_uv = (input.material.uv_transform * vec3<f32>(in.uv_b, 1.0)).xy;
#else
    let base_uv = (input.material.uv_transform * vec3<f32>(in.uv, 1.0)).xy;
#endif
    if retail && (input.material.flags & STANDARD_MATERIAL_FLAGS_BASE_COLOR_TEXTURE_BIT) != 0u {
        input.material.base_color = pbr_bindings::material.base_color * textureSampleLevel(
            pbr_bindings::base_color_texture, pbr_bindings::base_color_sampler, base_uv, 0.0);
    }
    input.material.base_color = vec4<f32>(
        grassy_land(input.material.base_color.rgb, in.world_position.xyz),
        input.material.base_color.a,
    );
    if lod_settings.flags.x > 0.5 {
        let base = input.material.base_color;
        input.material.base_color = vec4<f32>(noisy_land_colour(base.rgb, land_noise, land_noise_sampler, base_uv), base.a);
    }
#ifdef VERTEX_TANGENTS
#ifdef STANDARD_MATERIAL_NORMAL_MAP
    if retail {
#ifdef STANDARD_MATERIAL_NORMAL_MAP_UV_B
        let normal_uv = (input.material.uv_transform * vec3<f32>(in.uv_b, 1.0)).xy;
#else
        let normal_uv = (input.material.uv_transform * vec3<f32>(in.uv, 1.0)).xy;
#endif
        let texel = textureSampleLevel(
            pbr_bindings::normal_map_texture, pbr_bindings::normal_map_sampler, normal_uv, 0.0);
        let tbn = calculate_tbn_mikktspace(in.world_normal, in.world_tangent);
        input.N = lod_block_normal(texel.rgb, tbn[0], tbn[1], tbn[2]);
    }
#endif
#endif
#endif
    input.material.base_color = alpha_discard(input.material, input.material.base_color);
    var out: FragmentOutput;
    if (input.material.flags & STANDARD_MATERIAL_FLAGS_UNLIT_BIT) == 0u {
        out.color = apply_pbr_lighting(input);
    } else {
        out.color = input.material.base_color;
    }
    out.color = main_pass_post_lighting_processing(input, out.color);
    return out;
}
