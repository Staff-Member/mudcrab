//! Blend placed objects in when they are complete instead of switching whole cells on.
//!
//! A converted model is instantiated before its textures have arrived, and the depth prepass can
//! draw a mesh before the pipeline of its material exists. Rocks therefore showed up white or as
//! holes, and whole blocks of objects appeared at once. A mesh below a [`FadesIn`] reference is
//! held back until its model is loaded and the render world confirms its material is drawn
//! ([`crate::swap_bridge`]), and then fills in over [`FADE_TIME`].
//!
//! The pattern is the one Bevy draws for a [`VisibilityRange`]. A mesh only has a range while it
//! waits or fades, so a finished object costs nothing extra.

use crate::{
    nif_depth::NifDepthMaterial,
    nif_material::{EffectPaletteDepthMaterial, EffectPaletteMaterial},
    render::WaterMaterial,
    skin_material::{SkyrimSkinDepthMaterial, SkyrimSkinMaterial},
    streaming::{
        LoadingPhase, PendingAssetProfile, TerrainSurfaceReady, far_ground::FarGroundPart,
        lod_object_material::ObjectMaterial,
    },
    swap_bridge::{SwapDrawn, SwapPrepared, SwapSurface, SwapWaiting, await_drawn},
};
use bevy::{
    camera::visibility::{VisibilityRange, VisibilitySystems},
    ecs::entity::EntityHashSet,
    prelude::*,
};
use std::time::Duration;

pub(crate) const FADE_TIME: Duration = Duration::from_millis(400);

/// A loaded mesh no view draws by now is out of sight, and needs no fade.
const OUT_OF_SIGHT_AFTER: Duration = Duration::from_millis(500);

/// A loaded mesh is shown by now, whatever the render world says.
const LONGEST_HOLD: Duration = Duration::from_secs(2);

/// The number of steps Bevy's pattern has between hidden and solid.
const STEPS: u8 = 16;

/// The length of one step in the ranges below: far beyond any distance in a world, so that the
/// distance to the camera does not change the step.
const STEP_LENGTH: f32 = 1.0e9;

/// The length of a range. A little over [`STEPS`] steps, so that a fully left out mesh is still in
/// range: it has to be submitted for its pipeline to be made. Rounding gives the same steps.
const RANGE_LENGTH: f32 = 16.4 * STEP_LENGTH;

/// A placed reference whose meshes blend in. It counts as [`Arriving`] from birth: its distant
/// version may look at it before [`hold_new_meshes`] does, and would leave one frame too early.
#[derive(Component)]
#[require(Arriving)]
pub(crate) struct FadesIn;

/// A reference with a mesh that is not solid yet. Its distant version has to stay.
#[derive(Component, Default)]
pub(crate) struct Arriving;

/// An entity that blends out with every mesh below it, and is then despawned. Whatever replaces it
/// has to be solid by now.
#[derive(Component, Default)]
pub(crate) struct Leaving {
    fading_for: Duration,
}

/// A mesh that takes the place of a [`Leaving`] one that lies where it lies. Both change in step
/// and share out the pixels: each is drawn exactly where the other is left out.
#[derive(Component, Default)]
pub(crate) struct Replacing {
    fading_for: Duration,
}

/// What a [`Replacing`] mesh starts with: nothing of it is drawn yet.
pub(crate) fn replacing() -> impl Bundle {
    (Replacing::default(), rest_range_of(STEPS))
}

/// Draws nothing of a mesh, but submits it, so that the pipelines of blending meshes get made.
pub(crate) fn drawn_by_no_pixel() -> VisibilityRange {
    range_of(STEPS)
}

/// Near ground that is held back or is blending in over the distant ground below it. It waits for
/// its own [`SwapWaiting`], which its cell manages.
#[derive(Component, Default)]
pub(crate) struct GroundArriving {
    held_for: Duration,
    fading_for: Option<Duration>,
}

/// What near ground starts with: nothing of it is drawn yet.
pub(crate) fn ground_arriving() -> impl Bundle {
    (GroundArriving::default(), range_of(STEPS))
}

/// A mesh that is held back or is blending in.
#[derive(Component)]
struct Fading {
    reference: Entity,
    /// How long it has been complete in the main world.
    held_for: Duration,
    /// How long it has been blending in, once it does.
    fading_for: Option<Duration>,
    /// The steps still missing.
    missing: u8,
}

pub(crate) struct FadeInPlugin;

impl Plugin for FadeInPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PostUpdate,
            (
                hold_new_meshes,
                advance_fades,
                finish_arrivals,
                advance_departures,
                advance_replacements,
                advance_ground,
            )
                .chain()
                .before(VisibilitySystems::VisibilityPropagate),
        );
    }
}

/// The range that draws a mesh with `missing` of the pattern's steps left out, at any distance.
fn range_of(missing: u8) -> VisibilityRange {
    let start = -f32::from(missing) * STEP_LENGTH;
    VisibilityRange {
        start_margin: 0.0..0.0,
        end_margin: start..start + RANGE_LENGTH,
        use_aabb: false,
    }
}

/// Like [`range_of`], but the pattern leaves out the other pixels first: a mesh with this range and
/// one with `range_of(STEPS - missing)` never share a pixel, and together cover all of them.
fn rest_range_of(missing: u8) -> VisibilityRange {
    let start = -f32::from(STEPS - missing) * STEP_LENGTH;
    VisibilityRange {
        start_margin: start..start + RANGE_LENGTH,
        end_margin: f32::MAX..f32::MAX,
        use_aabb: false,
    }
}

fn missing_after(fading_for: Duration) -> u8 {
    let share = fading_for.as_secs_f32() / FADE_TIME.as_secs_f32();
    (f32::from(STEPS) * (1.0 - share)).ceil().max(0.0) as u8
}

fn hold_new_meshes(
    mut commands: Commands,
    added: Query<Entity, Added<Mesh3d>>,
    references: Query<(), With<FadesIn>>,
    parents: Query<&ChildOf>,
) {
    for mesh in &added {
        let Some(reference) = std::iter::once(mesh)
            .chain(parents.iter_ancestors(mesh))
            .find(|entity| references.contains(*entity))
        else {
            continue;
        };
        commands.entity(mesh).try_insert((
            Fading {
                reference,
                held_for: Duration::ZERO,
                fading_for: None,
                missing: STEPS,
            },
            range_of(STEPS),
        ));
        commands.entity(reference).try_insert(Arriving);
    }
}

/// Ends the arrival of a reference once none of its meshes is held back or blending in.
fn finish_arrivals(
    mut commands: Commands,
    arriving: Query<(Entity, Option<Ref<Visibility>>, Ref<Arriving>)>,
    fading: Query<(Entity, &Fading, &InheritedVisibility)>,
    loading_models: Query<(), With<PendingAssetProfile>>,
) {
    if arriving.is_empty() {
        return;
    }
    // A part the model keeps hidden never blends in, and does not hold up the rest.
    let unfinished: EntityHashSet = fading
        .iter()
        .filter(|(mesh, fade, visible)| {
            visible.get() || *mesh == fade.reference || loading_models.contains(fade.reference)
        })
        .map(|(_, fade, _)| fade.reference)
        .collect();
    for (reference, visibility, arrival) in &arriving {
        // Just switched on: its meshes do not know yet that they are visible.
        if arrival.is_changed() || visibility.is_some_and(|visibility| visibility.is_changed()) {
            continue;
        }
        if !unfinished.contains(&reference) {
            commands.entity(reference).try_remove::<Arriving>();
        }
    }
}

/// The materials that the model loader puts in place of the standard one.
type NifMaterials = (
    Option<&'static MeshMaterial3d<NifDepthMaterial>>,
    Option<&'static MeshMaterial3d<EffectPaletteMaterial>>,
    Option<&'static MeshMaterial3d<EffectPaletteDepthMaterial>>,
    Option<&'static MeshMaterial3d<SkyrimSkinMaterial>>,
    Option<&'static MeshMaterial3d<SkyrimSkinDepthMaterial>>,
);

type HeldMesh = (
    Entity,
    &'static mut Fading,
    &'static InheritedVisibility,
    &'static ViewVisibility,
    Option<&'static MeshMaterial3d<StandardMaterial>>,
    Option<&'static MeshMaterial3d<ObjectMaterial>>,
    Option<&'static MeshMaterial3d<WaterMaterial>>,
    NifMaterials,
    Has<SwapDrawn>,
);

fn advance_fades(
    mut commands: Commands,
    // The game clock can be frozen, and an object must not stay hidden then.
    time: Res<Time<Real>>,
    loading: Option<Res<LoadingPhase>>,
    mut meshes: Query<HeldMesh>,
    loading_models: Query<(), With<PendingAssetProfile>>,
) {
    // Behind a loading screen there is nothing to blend into.
    let at_once = loading.is_some_and(|loading| loading.is_active());
    for (mesh, mut fade, visible, seen, standard, distant, water, nif, drawn) in &mut meshes {
        let (depth, palette, palette_depth, skin, skin_depth) = nif;
        let material = standard
            .map(|material| material.id().untyped())
            .or_else(|| distant.map(|material| material.id().untyped()))
            .or_else(|| water.map(|material| material.id().untyped()))
            .or_else(|| depth.map(|material| material.id().untyped()))
            .or_else(|| palette.map(|material| material.id().untyped()))
            .or_else(|| palette_depth.map(|material| material.id().untyped()))
            .or_else(|| skin.map(|material| material.id().untyped()))
            .or_else(|| skin_depth.map(|material| material.id().untyped()));
        if loading_models.contains(fade.reference) || !(visible.get() || at_once) {
            continue;
        }
        let mut done = at_once;
        if let Some(fading_for) = &mut fade.fading_for {
            *fading_for += time.delta();
            let missing = missing_after(*fading_for);
            done |= missing == 0;
            if !done && missing != fade.missing {
                fade.missing = missing;
                commands.entity(mesh).try_insert(range_of(missing));
            }
        } else if !done {
            if fade.held_for.is_zero()
                && let Some(material) = material
            {
                commands.entity(mesh).try_insert(await_drawn(material));
            }
            fade.held_for += time.delta().max(Duration::from_nanos(1));
            if drawn || material.is_none() || fade.held_for > LONGEST_HOLD {
                fade.fading_for = Some(Duration::ZERO);
            } else {
                done = fade.held_for > OUT_OF_SIGHT_AFTER && !seen.get();
            }
        }
        if done {
            commands
                .entity(mesh)
                .try_remove::<(Fading, VisibilityRange, SwapWaiting, SwapSurface, SwapDrawn)>();
        }
    }
}

fn advance_departures(
    mut commands: Commands,
    time: Res<Time<Real>>,
    loading: Option<Res<LoadingPhase>>,
    mut leaving: Query<(Entity, &mut Leaving)>,
    children: Query<&Children>,
    mut meshes: Query<&mut Mesh3d>,
) {
    let at_once = loading.is_some_and(|loading| loading.is_active());
    for (root, mut departure) in &mut leaving {
        let before = missing_after(departure.fading_for);
        departure.fading_for += time.delta();
        let left = missing_after(departure.fading_for);
        if at_once || left == 0 {
            commands.entity(root).try_despawn();
        } else if left != before {
            for mesh in std::iter::once(root).chain(children.iter_descendants(root)) {
                // silent-ok: a node without a mesh has nothing to blend out.
                let Ok(mut drawn) = meshes.get_mut(mesh) else {
                    continue;
                };
                // The pipeline of a mesh is chosen once. Without this, one that never had a range
                // keeps a pipeline that cannot leave out pixels, and stays solid until it is gone.
                if before == STEPS {
                    drawn.set_changed();
                }
                commands
                    .entity(mesh)
                    .try_remove::<Fading>()
                    .try_insert(range_of(STEPS - left));
            }
        }
    }
}

fn advance_replacements(
    mut commands: Commands,
    time: Res<Time<Real>>,
    loading: Option<Res<LoadingPhase>>,
    mut replacing: Query<(Entity, &mut Replacing)>,
) {
    let at_once = loading.is_some_and(|loading| loading.is_active());
    for (mesh, mut replacement) in &mut replacing {
        let before = missing_after(replacement.fading_for);
        replacement.fading_for += time.delta();
        let missing = missing_after(replacement.fading_for);
        if at_once || missing == 0 {
            commands
                .entity(mesh)
                .try_remove::<(Replacing, VisibilityRange)>();
        } else if missing != before {
            commands.entity(mesh).try_insert(rest_range_of(missing));
        }
    }
}

type HeldGround = (
    Entity,
    &'static mut GroundArriving,
    &'static ViewVisibility,
    Has<SwapWaiting>,
    Has<SwapPrepared>,
);

type GroundSurface = Or<(With<TerrainSurfaceReady>, With<FarGroundPart>)>;

fn advance_ground(
    mut commands: Commands,
    time: Res<Time<Real>>,
    loading: Option<Res<LoadingPhase>>,
    mut ground: Query<HeldGround, GroundSurface>,
) {
    let at_once = loading.is_some_and(|loading| loading.is_active());
    for (mesh, mut arrival, seen, waiting, prepared) in &mut ground {
        let mut done = at_once;
        if let Some(fading_for) = &mut arrival.fading_for {
            let before = missing_after(*fading_for);
            *fading_for += time.delta();
            let missing = missing_after(*fading_for);
            done |= missing == 0;
            if !done && missing != before {
                commands.entity(mesh).try_insert(range_of(missing));
            }
        } else {
            arrival.held_for += time.delta();
            if !waiting || arrival.held_for > LONGEST_HOLD {
                arrival.fading_for = Some(Duration::ZERO);
            } else {
                done |= prepared && arrival.held_for > OUT_OF_SIGHT_AFTER && !seen.get();
            }
        }
        if done {
            commands
                .entity(mesh)
                .try_remove::<(GroundArriving, VisibilityRange)>();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::time::TimeUpdateStrategy;

    fn app(step: Duration) -> App {
        let mut app = App::new();
        app.add_plugins((bevy::time::TimePlugin, FadeInPlugin))
            .insert_resource(TimeUpdateStrategy::ManualDuration(step));
        app
    }

    fn shown_mesh(app: &mut App, reference: Entity) -> Entity {
        app.world_mut()
            .spawn((
                Mesh3d::default(),
                InheritedVisibility::VISIBLE,
                ViewVisibility::default(),
                ChildOf(reference),
            ))
            .id()
    }

    /// The step the shader computes for a distance.
    fn drawn_missing(missing: u8, distance: f32) -> i32 {
        let end = range_of(missing).end_margin;
        ((distance - end.start) / (end.end - end.start) * 16.0).round() as i32
    }

    #[test]
    fn a_model_told_to_arrive_waits_until_its_hidden_meshes_have_blended_in() {
        let mut app = app(Duration::from_millis(50));
        let model = app.world_mut().spawn(FadesIn).id();
        let mesh = shown_mesh(&mut app, model);
        app.world_mut()
            .entity_mut(mesh)
            .insert(InheritedVisibility::HIDDEN);
        for _ in 0..3 {
            app.update();
        }
        assert!(
            app.world().get::<Arriving>(model).is_none(),
            "a hidden mesh holds up nothing"
        );
        // What `large_references.rs` does when it shows the models of a cell.
        app.world_mut().entity_mut(model).insert(Arriving);
        app.update();
        assert!(app.world().get::<Arriving>(model).is_some());
        app.world_mut()
            .entity_mut(mesh)
            .insert(InheritedVisibility::VISIBLE);
        app.update();
        assert!(app.world().get::<Arriving>(model).is_some());
        assert!(app.world().get::<VisibilityRange>(mesh).is_some());
        for _ in 0..60 {
            app.update();
        }
        assert!(app.world().get::<Arriving>(model).is_none());
        assert!(app.world().get::<VisibilityRange>(mesh).is_none());
    }

    #[test]
    fn a_step_looks_the_same_at_every_distance() {
        for missing in 0..=STEPS {
            for distance in [0.0, 500.0, 300_000.0] {
                assert_eq!(drawn_missing(missing, distance), i32::from(missing));
                assert!(range_of(missing).is_visible_at_all(distance));
            }
        }
    }

    /// Whether the shader draws a pixel with this threshold of the pattern (0 to 15).
    fn draws(range: &VisibilityRange, distance: f32, threshold: i32) -> bool {
        let (offset, margin) = if distance >= range.end_margin.start {
            (0, &range.end_margin)
        } else {
            (-16, &range.start_margin)
        };
        let level = ((distance - margin.start) / (margin.end - margin.start) * 16.0).round();
        let level = offset + (level as i32).clamp(0, 16);
        match level {
            0 => true,
            -16 | 16 => false,
            1.. => level + threshold < 16,
            _ => 1 + level + threshold > 0,
        }
    }

    #[test]
    fn a_replacement_and_what_it_replaces_share_out_every_pixel() {
        for step in 0..=STEPS {
            let (old, new) = (range_of(step), rest_range_of(STEPS - step));
            for distance in [0.0, 500.0, 300_000.0] {
                assert!(new.is_visible_at_all(distance));
                for threshold in 0..16 {
                    assert_ne!(
                        draws(&old, distance, threshold),
                        draws(&new, distance, threshold),
                        "step {step}, threshold {threshold}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_replacement_ends_when_the_old_mesh_is_gone() {
        let mut app = app(FADE_TIME / 4);
        let old = app.world_mut().spawn(Leaving::default()).id();
        let new = app.world_mut().spawn(replacing()).id();
        for _ in 0..8 {
            app.update();
            assert_eq!(
                app.world().get_entity(old).is_ok(),
                app.world().get::<VisibilityRange>(new).is_some()
            );
        }
        assert!(app.world().get_entity(old).is_err());
        assert!(app.world().get::<Replacing>(new).is_none());
    }

    #[test]
    fn a_mesh_fills_in_and_then_has_no_range() {
        let mut app = app(FADE_TIME / 4);
        let reference = app.world_mut().spawn(FadesIn).id();
        let mesh = shown_mesh(&mut app, reference);
        let mut seen = Vec::new();
        for _ in 0..8 {
            app.update();
            seen.push(app.world().get::<Fading>(mesh).map(|fade| fade.missing));
        }
        assert!(seen[0].is_some());
        assert!(
            seen.windows(2)
                .all(|pair| pair[1].unwrap_or(0) <= pair[0].unwrap_or(0))
        );
        assert_eq!(seen.last(), Some(&None));
        assert!(app.world().get::<VisibilityRange>(mesh).is_none());
    }

    fn ground(app: &mut App) -> Entity {
        app.world_mut()
            .spawn((
                ground_arriving(),
                TerrainSurfaceReady,
                ViewVisibility::default(),
                SwapWaiting,
            ))
            .id()
    }

    #[test]
    fn near_ground_blends_in_once_it_is_drawn() {
        let mut app = app(FADE_TIME / 4);
        let near = ground(&mut app);
        for _ in 0..4 {
            app.update();
        }
        let steps = |app: &App| {
            let range = app.world().get::<VisibilityRange>(near)?;
            Some((-range.end_margin.start / STEP_LENGTH).round() as u8)
        };
        assert_eq!(steps(&app), Some(STEPS), "nothing of it is drawn yet");
        app.world_mut().entity_mut(near).remove::<SwapWaiting>();
        app.update();
        app.update();
        assert_eq!(steps(&app), Some(STEPS * 3 / 4));
        for _ in 0..3 {
            app.update();
        }
        assert_eq!(steps(&app), None);
        assert!(app.world().get::<GroundArriving>(near).is_none());
    }

    #[test]
    fn near_ground_out_of_sight_needs_no_blend() {
        let mut app = app(OUT_OF_SIGHT_AFTER);
        let near = ground(&mut app);
        app.world_mut().entity_mut(near).insert(SwapPrepared {
            stand_in: None,
            since: 0,
        });
        for _ in 0..3 {
            app.update();
        }
        assert!(app.world().get::<GroundArriving>(near).is_none());
    }

    #[test]
    fn a_hidden_mesh_that_fades_in_itself_keeps_arriving() {
        let mut app = app(FADE_TIME);
        let water = app
            .world_mut()
            .spawn((
                FadesIn,
                Mesh3d::default(),
                Visibility::Hidden,
                InheritedVisibility::HIDDEN,
                ViewVisibility::default(),
            ))
            .id();
        for _ in 0..4 {
            app.update();
        }
        assert!(app.world().get::<Arriving>(water).is_some());
    }

    #[test]
    fn a_mesh_waits_for_its_textures() {
        let mut app = app(FADE_TIME);
        let reference = app
            .world_mut()
            .spawn((FadesIn, PendingAssetProfile::test_actor()))
            .id();
        let mesh = shown_mesh(&mut app, reference);
        for _ in 0..5 {
            app.update();
        }
        assert_eq!(app.world().get::<Fading>(mesh).unwrap().missing, STEPS);
        assert!(app.world().get::<Arriving>(reference).is_some());
        app.world_mut()
            .entity_mut(reference)
            .remove::<PendingAssetProfile>();
        for _ in 0..4 {
            app.update();
        }
        assert!(app.world().get::<Arriving>(reference).is_none());
        assert!(app.world().get::<VisibilityRange>(mesh).is_none());
    }

    #[test]
    fn a_mesh_waits_until_its_material_is_drawn() {
        let mut app = app(FADE_TIME / 8);
        let reference = app.world_mut().spawn(FadesIn).id();
        let mesh = shown_mesh(&mut app, reference);
        app.world_mut()
            .entity_mut(mesh)
            .insert(MeshMaterial3d::<StandardMaterial>::default());
        // Shorter than `OUT_OF_SIGHT_AFTER`.
        for _ in 0..6 {
            app.update();
        }
        assert!(app.world().get::<SwapWaiting>(mesh).is_some());
        assert_eq!(app.world().get::<Fading>(mesh).unwrap().missing, STEPS);
        app.world_mut().entity_mut(mesh).insert(SwapDrawn);
        for _ in 0..12 {
            app.update();
        }
        assert!(app.world().get::<VisibilityRange>(mesh).is_none());
        assert!(app.world().get::<SwapWaiting>(mesh).is_none());
    }

    #[test]
    fn a_hidden_part_does_not_hold_up_its_reference() {
        let mut app = app(FADE_TIME);
        let reference = app.world_mut().spawn(FadesIn).id();
        shown_mesh(&mut app, reference);
        let hidden = shown_mesh(&mut app, reference);
        app.world_mut()
            .entity_mut(hidden)
            .insert(InheritedVisibility::HIDDEN);
        for _ in 0..4 {
            app.update();
        }
        assert!(app.world().get::<Fading>(hidden).is_some());
        assert!(app.world().get::<Arriving>(reference).is_none());
    }

    #[test]
    fn a_leaving_entity_blends_out_and_is_gone() {
        let mut app = app(FADE_TIME / 4);
        let root = app.world_mut().spawn_empty().id();
        let mesh = shown_mesh(&mut app, root);
        app.update();
        app.world_mut().entity_mut(root).insert(Leaving::default());
        let mut missing = Vec::new();
        for _ in 0..6 {
            app.update();
            if let Some(range) = app.world().get::<VisibilityRange>(mesh) {
                missing.push((-range.end_margin.start / STEP_LENGTH).round() as u8);
            }
        }
        assert!(!missing.is_empty());
        assert!(missing.is_sorted() && missing.iter().all(|step| (1..STEPS).contains(step)));
        assert!(app.world().get_entity(root).is_err());
        assert!(app.world().get_entity(mesh).is_err());
    }

    #[test]
    fn a_reference_that_was_just_switched_on_keeps_arriving() {
        let mut app = app(FADE_TIME / 4);
        let reference = app.world_mut().spawn((FadesIn, Visibility::Hidden)).id();
        let mesh = shown_mesh(&mut app, reference);
        app.world_mut()
            .entity_mut(mesh)
            .insert(InheritedVisibility::HIDDEN);
        for _ in 0..3 {
            app.update();
        }
        assert!(app.world().get::<Arriving>(reference).is_none());
        app.world_mut()
            .entity_mut(reference)
            .insert((Visibility::Inherited, Arriving));
        app.update();
        assert!(app.world().get::<Arriving>(reference).is_some());
        app.world_mut()
            .entity_mut(mesh)
            .insert(InheritedVisibility::VISIBLE);
        app.update();
        assert!(app.world().get::<Arriving>(reference).is_some());
        for _ in 0..8 {
            app.update();
        }
        assert!(app.world().get::<Arriving>(reference).is_none());
    }

    #[test]
    fn other_meshes_are_left_alone() {
        let mut app = app(FADE_TIME);
        let other = app.world_mut().spawn_empty().id();
        let mesh = shown_mesh(&mut app, other);
        app.update();
        assert!(app.world().get::<VisibilityRange>(mesh).is_none());
    }
}
