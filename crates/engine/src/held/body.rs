//! The player's own body, which they see in third person.
//!
//! It is made like everybody else's, from the record of the player, but nothing in the world meets
//! or addresses it: it has no reference and no solid parts.
//!
//! It does what the arms of the first person are told, so it draws, strikes, blocks, casts and sneaks.
//!
//! STAND-IN(#1321): it does not jump, swim or go sideways yet, and shows neither an arrow on the
//! string nor a shield. Armour shows only if somebody else in the game wears the same piece, since the
//! list of worn models comes from them. In first person the player has no shadow.

use super::{Carries, Fetches, HeldModel, bones, hand, rest, scene};
use crate::{
    actor_animation::ActorClips,
    actor_behavior::{ActorsMove, Behaving, Moves, OwnArms, let_live},
    actor_body_weight::give_weight,
    actor_drive::{ActorDrive, Steps},
    actors::ActorOutfit,
    fight::{Hands, sneak::Sneaking},
    physics::{
        PlayerBody, WalkState,
        behind::{Behind, CameraGoesBack},
    },
    render::PLACED_OBJECT_RENDER_LAYERS,
    things::{Holders, Things},
    vitals::PLAYER_BASE,
    world::actor_catalog::ActorCatalog,
};
use bevy::{
    app::Propagate, prelude::*, transform::TransformSystems, world_serialization::WorldAssetRoot,
};

/// `WindhelmPitFan3`, a Nord without a beard, scars or war paint.
const FACE: u32 = 0x5_58F1;

/// The body of the player.
#[derive(Component)]
pub struct OwnBody;

/// What the body wears, so that it is made anew when that changes.
#[derive(Component, PartialEq)]
struct Wears(Vec<u32>);

/// The weapon that the body has.
#[derive(Component, Default)]
struct Holds(Option<u32>);

pub(super) fn build(app: &mut App) {
    app.add_systems(
        Update,
        (dress, carry.run_if(resource_exists::<Things>))
            .chain()
            .run_if(resource_exists::<Behind>)
            .run_if(resource_exists::<Holders>)
            .run_if(resource_exists::<ActorCatalog>),
    )
    .add_systems(Update, follow.before(ActorsMove))
    .add_systems(
        PostUpdate,
        stand
            .after(CameraGoesBack)
            .before(TransformSystems::Propagate)
            .run_if(resource_exists::<Behind>),
    );
}

/// Makes the body the first time that it is seen, and again in other clothes.
fn dress(
    mut commands: Commands,
    server: Res<AssetServer>,
    (behind, holders, catalog): (Res<Behind>, Res<Holders>, Res<ActorCatalog>),
    bodies: Query<(Entity, &Wears), With<OwnBody>>,
    mut is_missing: Local<bool>,
) {
    if !behind.is_on() || *is_missing {
        return;
    }
    let mut worn: Vec<_> = holders.worn.forms().collect();
    worn.sort_unstable();
    let worn = Wears(worn);
    let old = bodies.single().ok(); // silent-ok: the first time there is none.
    if old.is_some_and(|(_, wears)| *wears == worn) {
        return;
    }
    let plan = catalog
        .get(PLAYER_BASE)
        .map(|model| catalog.spawn_plan(model));
    let Some(Ok(plan)) = plan else {
        warn!("the player has no body to show");
        *is_missing = true;
        return;
    };
    if let Some((old, _)) = old {
        commands.entity(old).despawn();
    }
    // silent-ok: the record of the player names no clothes, so then there is only the skin.
    let skin = plan.outfit.map(|outfit| outfit.skin).unwrap_or_default();
    let parts = worn
        .0
        .iter()
        .flat_map(|form| catalog.parts_of(*form, &plan.actor));
    let outfit = ActorOutfit::new(parts.collect(), skin);
    let scene = server.load(GltfAssetLabel::Scene(0).from_asset(plan.scene_path));
    let mut body = commands.spawn((
        Name::new("Own body"),
        OwnBody,
        (worn, Holds::default()),
        plan.actor,
        outfit,
        WorldAssetRoot(scene),
        Transform::default(),
        Visibility::Hidden,
        Propagate(PLACED_OBJECT_RENDER_LAYERS),
        ActorClips::load(&server, plan.actor.sex),
        ActorDrive::default(),
    ));
    let_live(&mut body);
    if !plan.parts.is_empty() {
        body.insert(plan.parts);
    }
    // STAND-IN(#1321): the game has no ready face for the player, who makes one at the start. Until
    // that can be done here, this is the face of somebody of the same race with the same skin.
    let face = catalog.get(FACE).and_then(|model| {
        let face = catalog.spawn_plan(model).ok()?; // silent-ok: then the player keeps the own one.
        let is_alike = (face.actor.race_id, face.actor.sex) == (plan.actor.race_id, plan.actor.sex);
        face.head.filter(|_| is_alike)
    });
    if let Some(head) = face.or(plan.head) {
        body.insert(head);
    }
    give_weight(&mut body, plan.weight);
    if let Some(tone) = plan.skin_tone {
        body.insert(tone);
    }
    if let Some(textures) = plan.skin_textures {
        body.insert(textures);
    }
}

/// The body does what the arms of the first person are told. One that is new catches up first: it
/// draws what is drawn, and crouches and blocks if the player does.
fn follow(
    (hands, sneaking): (Option<Res<Hands>>, Option<Res<Sneaking>>),
    mut arms: Query<Moves, (With<OwnArms>, Without<OwnBody>)>,
    mut bodies: Query<Moves, With<OwnBody>>,
) {
    let Ok(mut arms) = arms.single_mut() else {
        return;
    };
    let Some(told) = arms.told() else {
        return;
    };
    // Also without a body, or they would pile up.
    let orders = std::mem::take(&mut told.orders);
    for mut body in &mut bodies {
        if !body.is_new() {
            orders.iter().for_each(|order| body.obey(order));
            continue;
        }
        for (variable, value) in &told.values {
            body.set(variable, *value);
        }
        if hands.as_ref().is_some_and(|hands| hands.drawn) {
            body.send("WeapEquip");
        }
        if sneaking.as_ref().is_some_and(|sneaking| sneaking.is_on) {
            body.send("SneakStart");
        }
        if hands.as_ref().is_some_and(|hands| hands.blocks) {
            body.send("blockStart");
        }
    }
}

/// The player's own body, once it moves by the rules of the animations.
type Living = (With<OwnBody>, With<Behaving>);

/// Gives the body the weapon that the player uses.
///
/// STAND-IN(#1321): one that is changed while it is drawn is in the hand only from the moment in
/// which the animation takes it.
fn carry(
    mut commands: Commands,
    server: Res<AssetServer>,
    (things, holders): (Res<Things>, Res<Holders>),
    mut bodies: Query<(Entity, &mut Holds, Option<&Carries>), Living>,
    models: Query<&HeldModel>,
    names: Query<&Name>,
    children: Query<&Children>,
) {
    for (entity, mut holds, carries) in &mut bodies {
        let weapon = things.held_weapon(&holders);
        let form = weapon.map(|(form, _)| form);
        if holds.0 == form {
            continue;
        }
        holds.0 = form;
        if let Some(carries) = carries {
            // While the weapon is in the hand, its scabbard hangs at the body by itself.
            // silent-ok: a model that is not there yet has no scabbard.
            let model = models.get(carries.weapon).ok();
            if let Some(scabbard) = model.and_then(|model| model.scabbard.as_ref()) {
                commands.entity(scabbard.entity).try_despawn();
            }
            commands.entity(carries.weapon).try_despawn();
        }
        let mut body = commands.entity(entity);
        body.remove::<(Carries, Fetches)>();
        let Some((weapon, model)) = weapon.and_then(|(form, it)| Some((it, things.model(form)?)))
        else {
            continue;
        };
        let Some(bones) = bones(entity, &names, &children) else {
            continue;
        };
        if let (Some(rest), Some(hand)) =
            (bones.get(rest(weapon.hold)), bones.get(hand(weapon.hold)))
        {
            body.insert(Fetches {
                model: scene(&server, model),
                rest: *rest,
                hand: *hand,
                is_drawn: false,
            });
        }
    }
}

/// The one who is moved by the keys, and not the body that is seen.
type Mover = (With<PlayerBody>, Without<OwnBody>);

/// The body is where the player is, and is only seen from behind.
fn stand(
    behind: Res<Behind>,
    players: Query<(&Transform, &WalkState), Mover>,
    mut bodies: Query<(&mut Transform, &mut Visibility, Steps), With<OwnBody>>,
) {
    let (Ok((player, walk)), Ok((mut place, mut seen, mut steps))) =
        (players.single(), bodies.single_mut())
    else {
        return;
    };
    // Right before a wall the camera is inside the body.
    let shows = behind.feet().filter(|_| behind.sees_body());
    seen.set_if_neq(match shows {
        Some(_) => Visibility::Inherited,
        None => Visibility::Hidden,
    });
    let Some(feet) = shows else {
        return;
    };
    let (yaw, ..) = player.rotation.to_euler(EulerRot::YXZ);
    *place = Transform::from_translation(feet).with_rotation(Quat::from_rotation_y(yaw));
    steps.walk(walk.speed());
}
