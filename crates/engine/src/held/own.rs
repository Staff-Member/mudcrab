//! The player's own arms, as the player sees them.
//!
//! The model of the arms has the whole skeleton, and the rules of the first person move it. They
//! are so that the bone of the camera is where the camera is.
//!
//! STAND-IN(#1321): they are the bare arms of a man of the north, whoever plays and whatever is
//! worn. They are drawn with the view of the world and can reach into a wall.

use super::{HAND, HeldModel, bones, hand, scene, under_a_bone};
use crate::{
    actor_animation::ANIMATION_ROOT_NODE,
    actor_behavior::{Behaving, OwnArms},
    actor_head::{AttachmentLoad, RehostedSkins, attachment_load, rehost_scene_skins},
    actor_skin_tone::ActorSkinTone,
    fight::{Hands, sneak::PlayerPosture},
    physics::{EYES_ABOVE_FEET, behind::Behind},
    things::{Holders, Things},
    vitals::PLAYER_BASE,
    world::components::StreamingCamera,
};
use bevy::{
    camera::visibility::NoFrustumCulling,
    light::NotShadowCaster,
    mesh::skinning::SkinnedMesh,
    prelude::*,
    transform::TransformSystems,
    world_serialization::{WorldAsset, WorldAssetRoot, WorldInstanceReady},
};
use std::collections::{HashMap, HashSet};

const ARMS: &str = "meshes/actors/character/character assets/1stpersonmalebody_1.glb";
const HANDS: &str = "meshes/actors/character/character assets/1stpersonmalehands_1.glb";
const CAMERA_BONE: &str = "camera1st [cam1]";

/// The models, kept so that they are there at once after the camera is made anew.
#[derive(Resource)]
struct Models([Handle<WorldAsset>; 2]);

/// The model of the arms.
#[derive(Component, Default)]
struct Arms {
    bones: HashMap<String, Entity>,
    camera: Option<Entity>,
    weapon: Option<(u32, Entity)>,
    hands: Option<Entity>,
    /// The arrow on the string.
    arrow: Option<Entity>,
}

/// The model of the hands, which is bound to the bones of the arms.
#[derive(Component)]
struct HandsOf(Entity);

pub(super) fn build(app: &mut App) {
    app.init_resource::<PlayerPosture>()
        .add_observer(bind_arms)
        .add_observer(bind_hands)
        .add_systems(
            Update,
            (raise, show, hold, nock)
                .chain()
                .run_if(resource_exists::<Things>)
                .run_if(resource_exists::<Hands>),
        )
        .add_systems(
            PostUpdate,
            follow_camera.before(TransformSystems::Propagate),
        );
}

/// Puts the arms before the camera. They are unseen until they are drawn, but the eyes are where
/// their bone of the camera is.
fn raise(
    mut commands: Commands,
    server: Res<AssetServer>,
    things: Res<Things>,
    models: Option<Res<Models>>,
    arms: Query<(), With<Arms>>,
    rules: Query<(), With<OwnArms>>,
    cameras: Query<Entity, (With<StreamingCamera>, With<Camera3d>)>,
) {
    // The bones are bound to the rules as soon as the model is there, so the rules come first.
    if !arms.is_empty() || rules.is_empty() {
        return;
    }
    let Some(models) = models else {
        let models = [ARMS, HANDS].map(|model| scene(&server, model));
        commands.insert_resource(Models(models));
        return;
    };
    let Ok(camera) = cameras.single() else {
        return;
    };
    match attachment_load(&server, &models.0[0]) {
        AttachmentLoad::Ready => {}
        AttachmentLoad::Loading => return,
        AttachmentLoad::Failed(error) => {
            warn_once!("the player's arms are not shown: {error}");
            return;
        }
    }
    debug!("the player's arms are made");
    let mut made = commands.spawn((
        Name::new("Own arms"),
        Arms::default(),
        Visibility::Hidden,
        Transform::default(),
        WorldAssetRoot(models.0[0].clone()),
        ChildOf(camera),
    ));
    if let Some(skin) = players_skin(&things) {
        made.insert(skin);
    }
}

/// The color that the hands and the arms take, as those of other people.
fn players_skin(things: &Things) -> Option<ActorSkinTone> {
    ActorSkinTone::new(things.skin(PLAYER_BASE)?)
}

fn bind_arms(
    ready: On<WorldInstanceReady>,
    mut commands: Commands,
    mut arms: Query<&mut Arms>,
    mut rules: Query<&mut Behaving, With<OwnArms>>,
    names: Query<&Name>,
    children: Query<&Children>,
    skinned: Query<(), With<SkinnedMesh>>,
) {
    let (Ok(mut arms), Ok(mut rules)) = (arms.get_mut(ready.entity), rules.single_mut()) else {
        return;
    };
    let Some(mut bones) = bones(ready.entity, &names, &children) else {
        warn!("the player's arms are not shown: their model has no skeleton");
        return;
    };
    add_bones(&mut commands, &mut bones, rules.bones_of_rules());
    arms.camera = bones.get(CAMERA_BONE).copied();
    debug!("the player's arms have {} bones", bones.len());
    rules.take_bones(&bones);
    arms.bones = bones;
    for mesh in children.iter_descendants(ready.entity) {
        if skinned.contains(mesh) {
            // The box of the model is that of the pose in which it was made.
            commands
                .entity(mesh)
                .insert((NotShadowCaster, NoFrustumCulling));
        }
    }
}

/// Adds the bones that only the animations have: the one of the camera, and those between the feet
/// and the hips that lift the hips to their height. What belongs to them is hung below them.
fn add_bones<'a>(
    commands: &mut Commands,
    bones: &mut HashMap<String, Entity>,
    of_rules: impl Iterator<Item = (&'a str, Option<&'a str>)>,
) {
    let root = bones.get(&ANIMATION_ROOT_NODE.to_lowercase()).copied();
    let mut added = HashSet::new();
    for (name, above) in of_rules {
        let above = above.and_then(|above| bones.get(&above.to_lowercase()));
        let Some(above) = above.copied().or(root) else {
            continue;
        };
        match bones.get(&name.to_lowercase()) {
            Some(bone) if added.contains(&above) => {
                commands.entity(*bone).insert(ChildOf(above));
            }
            Some(_) => {}
            None => {
                let bone = (Name::new(name.to_owned()), Transform::default());
                let bone = commands.spawn((bone, ChildOf(above))).id();
                added.insert(bone);
                bones.insert(name.to_lowercase(), bone);
            }
        }
    }
}

/// The arms are seen from the moment in which they come up until they are down again.
fn show(
    mut commands: Commands,
    server: Res<AssetServer>,
    (hands, things, behind): (Res<Hands>, Res<Things>, Option<Res<Behind>>),
    models: Option<Res<Models>>,
    rules: Query<&Behaving, With<OwnArms>>,
    mut arms: Query<(Entity, &mut Arms, &mut Visibility)>,
) {
    let (Some(models), Ok(rules)) = (models, rules.single()) else {
        return;
    };
    for (entity, mut arms, mut seen) in &mut arms {
        if arms.camera.is_none() {
            continue;
        }
        if behind.as_ref().is_some_and(|behind| behind.is_on()) {
            seen.set_if_neq(Visibility::Hidden);
        } else if hands.drawn {
            seen.set_if_neq(Visibility::Inherited);
        } else if rules.has("Unequip_Out") || rules.has("Unequip_OutMoving") {
            seen.set_if_neq(Visibility::Hidden);
        }
        if arms.hands.is_none()
            && let AttachmentLoad::Ready = attachment_load(&server, &models.0[1])
        {
            let hands = (HandsOf(entity), WorldAssetRoot(models.0[1].clone()));
            let mut hands = commands.spawn((hands, Transform::default(), ChildOf(entity)));
            if let Some(skin) = players_skin(&things) {
                hands.insert(skin);
            }
            arms.hands = Some(hands.id());
        }
    }
}

fn bind_hands(
    ready: On<WorldInstanceReady>,
    mut commands: Commands,
    hands: Query<&HandsOf>,
    arms: Query<&Arms>,
    names: Query<&Name>,
    children: Query<&Children>,
    skinned: Query<&SkinnedMesh>,
) {
    let Ok(arms) = hands.get(ready.entity).and_then(|hands| arms.get(hands.0)) else {
        return;
    };
    let own = arms.bones.values();
    // silent-ok: a bone without a name binds nothing.
    let own = own.filter_map(|bone| Some((names.get(*bone).ok()?.as_str().to_owned(), *bone)));
    let own: HashMap<String, Entity> = own.collect();
    match rehost_scene_skins(ready.entity, &own, &names, &children, &skinned) {
        RehostedSkins::Ready(meshes) => {
            for (mesh, skin) in meshes {
                commands
                    .entity(mesh)
                    .insert((skin, NotShadowCaster, NoFrustumCulling));
            }
        }
        RehostedSkins::Skinless | RehostedSkins::Unresolved { .. } => {
            warn!("the player's hands are not shown: they do not fit the arms");
            commands.entity(ready.entity).despawn();
        }
    }
}

/// Puts the weapon that the player strikes with into the hand.
fn hold(
    mut commands: Commands,
    server: Res<AssetServer>,
    (things, holders): (Res<Things>, Res<Holders>),
    mut arms: Query<&mut Arms>,
) {
    for mut arms in &mut arms {
        let weapon = things.held_weapon(&holders);
        let bone = weapon.map_or(HAND, |(_, weapon)| hand(weapon.hold));
        let weapon = weapon.map(|(form, _)| form);
        let Some(hand) = arms.bones.get(bone).copied() else {
            continue;
        };
        if weapon == arms.weapon.map(|(form, _)| form) {
            continue;
        }
        if let Some((_, model)) = arms.weapon.take() {
            commands.entity(model).despawn();
        }
        let Some((form, model)) = weapon.and_then(|form| Some((form, things.own_model(form)?)))
        else {
            continue;
        };
        let model = WorldAssetRoot(scene(&server, model));
        let held = HeldModel {
            is_own: true,
            ..default()
        };
        let model = (model, held, under_a_bone(), ChildOf(hand));
        arms.weapon = Some((form, commands.spawn(model).id()));
    }
}

/// Shows the arrow between the moments in which the hand takes it and lets it go.
fn nock(
    mut commands: Commands,
    server: Res<AssetServer>,
    hands: Res<Hands>,
    (things, holders): (Res<Things>, Res<Holders>),
    mut arms: Query<&mut Arms>,
) {
    for mut arms in &mut arms {
        match arms.arrow {
            Some(arrow) if !hands.has_arrow() => {
                commands.entity(arrow).despawn();
                arms.arrow = None;
            }
            None if hands.has_arrow() => {
                let bow = things.held_weapon(&holders);
                let arrow = bow.and_then(|(_, bow)| things.arrow_for(&holders, bow.hold));
                let model = arrow.and_then(|(_, arrow)| things.flight(arrow.projectile));
                let (Some((_, model)), Some(hand)) = (model, arms.bones.get(HAND).copied()) else {
                    continue;
                };
                let model = WorldAssetRoot(scene(&server, model));
                let held = HeldModel {
                    is_own: true,
                    ..default()
                };
                let arrow = (held, model, under_a_bone(), ChildOf(hand));
                arms.arrow = Some(commands.spawn(arrow).id());
            }
            _ => {}
        }
    }
}

/// Moves the arms so that the bone of the camera is where the camera is.
fn follow_camera(
    mut posture: ResMut<PlayerPosture>,
    mut arms: Query<(Entity, &Arms, &mut Transform)>,
    parents: Query<&ChildOf>,
    places: Query<&Transform, Without<Arms>>,
) {
    for (entity, arms, mut place) in &mut arms {
        let Some(camera) = arms.camera else { continue };
        let above = parents.iter_ancestors(camera);
        let above = above.take_while(|above| *above != entity);
        let at = std::iter::once(camera)
            .chain(above)
            .filter_map(|bone| places.get(bone).ok()) // silent-ok: it does not move it.
            .fold(Vec3::ZERO, |below, above| above.transform_point(below));
        place.set_if_neq(Transform::from_translation(-at));
        // Before the first pose the bones are anywhere.
        posture.bend((at.y - EYES_ABOVE_FEET).clamp(-90.0, 30.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hips_hang_on_the_bones_that_only_the_animations_have() {
        let mut world = World::new();
        let root = world.spawn_empty().id();
        let hips = world.spawn(ChildOf(root)).id();
        let back = world.spawn(ChildOf(hips)).id();
        let mut bones = HashMap::from([
            (ANIMATION_ROOT_NODE.to_lowercase(), root),
            ("hips".to_owned(), hips),
            ("back".to_owned(), back),
        ]);
        let of_rules = [
            (ANIMATION_ROOT_NODE, None),
            ("Look", Some(ANIMATION_ROOT_NODE)),
            ("Turn", Some("Look")),
            ("Hips", Some("Turn")),
            ("Back", Some("Hips")),
            ("Camera1st [Cam1]", Some(ANIMATION_ROOT_NODE)),
        ];
        add_bones(&mut world.commands(), &mut bones, of_rules.into_iter());
        world.flush();
        let above = |bone: &str| world.get::<ChildOf>(bones[bone]).unwrap().parent();
        assert_eq!(above("hips"), bones["turn"]);
        assert_eq!(above("turn"), bones["look"]);
        assert_eq!(above("look"), root);
        assert_eq!(above("back"), hips);
        assert_eq!(above(CAMERA_BONE), root);
    }

    #[test]
    fn the_bone_of_the_camera_comes_to_the_camera() {
        let mut app = App::new();
        app.init_resource::<PlayerPosture>()
            .add_systems(Update, follow_camera);
        let world = app.world_mut();
        let arms = world.spawn((Arms::default(), Transform::default())).id();
        let whole = Transform::from_rotation(Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2));
        let whole = world.spawn((whole, ChildOf(arms))).id();
        let high = Transform::from_xyz(0.0, 5.0, 120.0);
        let camera = world.spawn((high, ChildOf(whole))).id();
        world.get_mut::<Arms>(arms).unwrap().camera = Some(camera);
        app.update();
        let at = app.world().get::<Transform>(arms).unwrap().translation;
        assert!(at.distance(Vec3::new(0.0, -120.0, 5.0)) < 1e-3, "{at}");
        let eyes = app.world().resource::<PlayerPosture>().eyes();
        assert!((eyes + 0.5).abs() < 1e-3, "{eyes}");
    }
}
