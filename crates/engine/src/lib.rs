pub mod actor_animation;
pub mod actor_behavior;
pub mod actor_bodies;
pub mod actor_body_weight;
pub mod actor_drive;
pub mod actor_head;
pub mod actor_outfit;
pub mod actor_rest_pose;
pub mod actor_skin_tone;
pub mod actors;
#[cfg(test)]
mod ambient_pixel_tests;
pub mod app;
mod background_window;
#[cfg(test)]
mod bevy_source;
pub mod billboard;
pub mod bug_report;
pub mod capture_frame;
pub mod cell_commands;
pub mod clouds;
pub mod color_pipeline;
pub mod conditions;
pub mod config;
pub mod console;
mod console_selection;
pub mod conversation;
pub mod coordinates;
pub mod dialogue;
pub mod dialogue_memory;
pub mod door_crossing;
pub mod doors;
pub mod emittance;
pub mod exit_reason;
pub mod extensions;
mod fade_in;
pub mod fight;
pub mod fingerprint;
pub mod focus_pause;
pub mod frame_budget;
pub mod frame_sequence;
pub mod game_textures;
pub mod grass;
pub mod grass_render;
pub mod grass_tuning;
pub mod hdr_probe;
pub mod held;
pub mod hud;
pub mod indirect_metrics;
pub mod interface;
pub mod journal;
pub mod late_commands;
pub mod light_dynamics;
pub mod lights;
pub mod line_scripts;
mod live_console;
pub mod live_control;
pub mod loading;
pub mod main_menu;
mod matched_route;
pub mod mesh_preparation_retry;
pub mod messages;
pub mod metrics;
#[cfg(test)]
mod movement_speed_guard_tests;
pub mod movement_speeds;
pub mod moving;
pub mod nif_depth;
pub mod nif_material;
pub mod object_materials;
pub mod objectives;
pub mod open_file_limit;
pub mod output_scale;
pub mod pacing;
pub mod papyrus_host;
pub mod papyrus_plugin;
pub mod papyrus_runtime;
pub mod particles;
pub mod physics;
pub mod places;
#[cfg(test)]
mod post_process_order;
pub mod precipitation;
pub mod prepass_vertex_alpha;
pub mod profiling;
pub mod quests;
pub mod raw_texel;
pub mod render;
mod render_teardown;
pub mod render_timing;
mod renderer_init;
pub mod retail_fog;
pub mod retail_hdr;
pub mod retail_hdr_chain;
#[cfg(test)]
mod retail_hdr_gpu_tests;
mod retail_hdr_render;
mod retail_image_space;
pub mod retail_lighting;
#[cfg(test)]
mod retail_lighting_gpu_tests;
pub mod room_culling;
pub mod route;
pub mod routines;
pub mod saving;
mod scene_evidence;
pub mod schedule_timing;
pub mod settings;
pub mod settings_ui;
#[cfg(test)]
mod shader_validation;
pub mod shots;
pub mod skin_material;
pub mod sky;
pub mod sky_bodies;
pub mod skyrim_ini;
pub mod sound;
pub mod startup_cover;
pub mod streaming;
mod streaming_gpu_metrics;
mod streaming_preparation;
mod streaming_trace;
pub mod sun;
pub mod sun_shadow_fade;
mod sun_shadow_grid;
pub mod swap_bridge;
pub mod swing_doors;
mod terrain_lod_noise;
pub mod terrain_merge;
#[cfg(test)]
mod terrain_normal;
pub mod terrain_upload;
#[cfg(test)]
mod test_support;
pub mod texture_binding;
pub mod texture_fallback;
#[cfg(test)]
mod texture_init_gpu_tests;
pub mod things;
pub mod tone_mapping;
mod underwater;
mod underwater_pass;
pub mod undrawn_views;
#[cfg(test)]
mod vendored_bevy_patches;
#[cfg(test)]
mod vendored_morph_shader;
#[cfg(test)]
mod vendored_shadow_shader;
pub mod visibility_optimization;
pub mod visual_profile;
pub mod vitals;
pub mod waiting;
mod water_depth;
pub mod weather;
pub mod weather_sky;
pub mod world;
pub mod world_map;

pub use app::run;

/// The tables of a small test world.
#[cfg(test)]
pub(crate) fn test_tables(connection: &rusqlite::Connection) -> world_data::tables::WorldTables {
    world_tables::export::in_memory(connection).expect("pack the test world")
}

mod mesh_residency_audit;

#[doc(hidden)]
pub mod collision_measure;

#[doc(hidden)]
pub mod perf_span;

#[cfg(feature = "collision-measure")]
mod scene_placement_probe;
