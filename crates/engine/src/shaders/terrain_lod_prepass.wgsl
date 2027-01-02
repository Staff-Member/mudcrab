#import engine::terrain_blend::{ARRIVING_LAND_DEPTH_SCALE, LodOverlap, TerrainLodSettings, lod_clip_z_bias, lod_land_drop, lod_overlap_cell}

#import bevy_pbr::{
    mesh_bindings::mesh,
    mesh_functions,
    prepass_io::{Vertex, VertexOutput},
    view_transformations::position_world_to_clip,
}
#ifdef MOTION_VECTOR_PREPASS
#import bevy_pbr::prepass_bindings
#endif

@group(#{MATERIAL_BIND_GROUP}) @binding(102) var<uniform> lod_settings: TerrainLodSettings;
@group(#{MATERIAL_BIND_GROUP}) @binding(103) var<storage, read> lod_overlap: LodOverlap;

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
#ifdef UNCLIPPED_DEPTH_ORTHO_EMULATION
    out.unclipped_depth = clip.z;
    clip.z = min(clip.z, 1.0);
#else
    clip.z = lod_clip_z_bias(clip.z, clip.w);
    if in_arriving_cell(creation_xy) {
        clip.z *= ARRIVING_LAND_DEPTH_SCALE;
    }
#endif
    out.position = clip;

#ifdef VERTEX_UVS_A
    out.uv = in.uv;
#endif
#ifdef VERTEX_UVS_B
    out.uv_b = in.uv_b;
#endif

#ifdef NORMAL_PREPASS_OR_DEFERRED_PREPASS
#ifdef VERTEX_NORMALS
    out.world_normal = mesh_functions::mesh_normal_local_to_world(in.normal, in.instance_index);
#endif
#ifdef VERTEX_TANGENTS
    out.world_tangent = mesh_functions::mesh_tangent_local_to_world(world_from_local, in.tangent, in.instance_index);
#endif
#endif

#ifdef VERTEX_COLORS
    out.color = in.color;
#endif

#ifdef MOTION_VECTOR_PREPASS
    let prev_model = mesh_functions::get_previous_world_from_local(in.instance_index);
    out.previous_world_position = mesh_functions::mesh_position_local_to_world(
        prev_model,
        vec4<f32>(in.position, 1.0),
    );
    out.previous_world_position.y -= drop;
#endif

#ifdef VERTEX_OUTPUT_INSTANCE_INDEX
    out.instance_index = in.instance_index;
#endif

#ifdef VISIBILITY_RANGE_DITHER
    out.visibility_range_dither = mesh_functions::get_visibility_range_dither_level(
        in.instance_index,
        world_from_local[3],
    );
#endif
    return out;
}
