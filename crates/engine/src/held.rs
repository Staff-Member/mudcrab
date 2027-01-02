//! Weapons on people: at the hip or on the back, and in the hand once they are drawn.
//!
//! The skeleton has a bone for each of these places, and the animation rules say `weaponDraw` in
//! the moment in which the hand takes the weapon. The scabbard stays where it is.

pub mod body;
mod own;

use crate::{
    actor_animation::animation_targets,
    actor_behavior::{Behaving, Lives},
    actor_head::{AttachmentLoad, attachment_load},
    actors::Actor,
    streaming::PendingAssetProfile,
    things::Things,
};
use bevy::{
    gltf::GltfAssetLabel,
    prelude::*,
    world_serialization::{WorldAsset, WorldAssetRoot, WorldInstanceReady},
};
use combat_rules::weapon::Hold;
use std::{collections::HashMap, f32::consts::FRAC_PI_2};

const HAND: &str = "weapon";

/// The bone that carries a drawn weapon. A bow is in the left hand.
fn hand(hold: Hold) -> &'static str {
    match hold {
        Hold::Bow => "shield",
        _ => HAND,
    }
}

/// The bone that carries a weapon which is not drawn. The names of bones are in small letters here.
fn rest(hold: Hold) -> &'static str {
    match hold {
        Hold::Dagger => "weapondagger",
        Hold::Axe => "weaponaxe",
        Hold::Mace => "weaponmace",
        Hold::GreatSword | Hold::GreatAxe => "weaponback",
        Hold::Bow | Hold::Crossbow => "weaponbow",
        Hold::Hands | Hold::Sword | Hold::Staff => "weaponsword",
    }
}

/// Everything in a body by its name in small letters.
fn bones(
    body: Entity,
    names: &Query<&Name>,
    children: &Query<&Children>,
) -> Option<HashMap<String, Entity>> {
    // silent-ok: the animations report a body without a skeleton.
    let targets = animation_targets(body, names, children).ok()?;
    let mut bones = HashMap::new();
    for target in targets {
        if let Ok(name) = names.get(target.entity) {
            bones.entry(name.to_lowercase()).or_insert(target.entity);
        }
    }
    Some(bones)
}

/// A model is turned into the axes of the engine as a whole. Below a bone that is already done.
fn under_a_bone() -> Transform {
    Transform::from_rotation(Quat::from_rotation_x(FRAC_PI_2))
}

pub fn scene(server: &AssetServer, model: &str) -> Handle<WorldAsset> {
    server.load(GltfAssetLabel::Scene(0).from_asset(model.to_owned()))
}

/// Somebody whose weapon has been looked for.
#[derive(Component)]
struct Armed;

/// A weapon whose model is being read.
#[derive(Component)]
struct Fetches {
    model: Handle<WorldAsset>,
    rest: Entity,
    hand: Entity,
    /// The animation has drawn it while it was being read.
    is_drawn: bool,
}

/// The weapon of somebody.
#[derive(Component)]
struct Carries {
    weapon: Entity,
    rest: Entity,
    hand: Entity,
    /// It came into the hand at once, so its scabbard still has to go to the bone of rest.
    is_late: bool,
}

/// The model of a weapon, below one of two bones.
#[derive(Component, Default)]
struct HeldModel {
    scabbard: Option<Scabbard>,
    /// Is only seen drawn, so its scabbard never is.
    is_own: bool,
}

struct Scabbard {
    entity: Entity,
    parent: Entity,
    place: Transform,
    /// Its place below the bone at which the weapon rests.
    at_rest: Transform,
}

pub struct HeldPlugin;

impl Plugin for HeldPlugin {
    fn build(&self, app: &mut App) {
        app.add_observer(|ready: On<WorldInstanceReady>, mut commands: Commands| {
            commands.run_system_cached_with(prepare, ready.entity);
        })
        .add_systems(
            Update,
            (arm, fetch, pass_over)
                .chain()
                .run_if(resource_exists::<Things>),
        );
        own::build(app);
        body::build(app);
    }
}

type Unarmed = (
    With<Behaving>,
    With<Lives>,
    Without<Armed>,
    Without<PendingAssetProfile>,
    Without<body::OwnBody>,
);

/// Gives everybody the weapon that they fight with.
fn arm(
    mut commands: Commands,
    server: Res<AssetServer>,
    things: Res<Things>,
    people: Query<(Entity, &Actor), Unarmed>,
    names: Query<&Name>,
    children: Query<&Children>,
) {
    for (entity, actor) in &people {
        let mut person = commands.entity(entity);
        person.insert(Armed);
        let weapon = things.own_weapon(actor.base_form_id);
        let known = weapon.and_then(|form| Some((things.weapon(form)?, things.model(form)?)));
        let Some((weapon, model)) = known else {
            continue;
        };
        let Some(bones) = bones(entity, &names, &children) else {
            continue;
        };
        // Animals have neither of them.
        if let (Some(rest), Some(hand)) =
            (bones.get(rest(weapon.hold)), bones.get(hand(weapon.hold)))
        {
            person.insert(Fetches {
                model: scene(&server, model),
                rest: *rest,
                hand: *hand,
                is_drawn: false,
            });
        }
    }
}

fn fetch(mut commands: Commands, server: Res<AssetServer>, fetching: Query<(Entity, &Fetches)>) {
    for (entity, fetches) in &fetching {
        match attachment_load(&server, &fetches.model) {
            AttachmentLoad::Loading => continue,
            AttachmentLoad::Ready => {
                let weapon = commands.spawn((
                    Name::new("Weapon in use"),
                    HeldModel::default(),
                    WorldAssetRoot(fetches.model.clone()),
                    under_a_bone(),
                    ChildOf(match fetches.is_drawn {
                        true => fetches.hand,
                        false => fetches.rest,
                    }),
                ));
                let carries = Carries {
                    weapon: weapon.id(),
                    rest: fetches.rest,
                    hand: fetches.hand,
                    is_late: fetches.is_drawn,
                };
                commands.entity(entity).insert(carries);
            }
            AttachmentLoad::Failed(error) => warn!("a weapon is not shown: {error}"),
        }
        commands.entity(entity).remove::<Fetches>();
    }
}

/// Hides the blood of a model that has come, and finds its scabbard. The one of the player's own
/// weapon is hidden too.
fn prepare(
    In(whole): In<Entity>,
    mut commands: Commands,
    mut models: Query<(&mut HeldModel, &Transform)>,
    names: Query<&Name>,
    parents: Query<&ChildOf>,
    children: Query<&Children>,
    places: Query<&Transform, Without<HeldModel>>,
) {
    let Ok((mut model, root)) = models.get_mut(whole) else {
        return;
    };
    for entity in children.iter_descendants(whole) {
        let Ok(name) = names.get(entity) else {
            continue;
        };
        let is_scabbard = name.eq_ignore_ascii_case("Scb");
        // The trail of an arrow is for its flight.
        let is_trail = name.eq_ignore_ascii_case("TracerRoot");
        if name.starts_with("Blood") || ((is_scabbard || is_trail) && model.is_own) {
            commands.entity(entity).insert(Visibility::Hidden);
        } else if is_scabbard
            && let (Ok(place), Ok(parent)) = (places.get(entity), parents.get(entity))
        {
            let above = parents.iter_ancestors(entity);
            let above = above.take_while(|above| *above != whole);
            let at_rest = above
                .filter_map(|above| places.get(above).ok()) // silent-ok: it does not move it.
                .fold(*place, |below, above| *above * below);
            model.scabbard = Some(Scabbard {
                entity,
                parent: parent.parent(),
                place: *place,
                at_rest: *root * at_rest,
            });
        }
    }
}

/// Takes the weapon into the hand and puts it back.
fn pass_over(
    mut commands: Commands,
    mut people: Query<(&Behaving, &mut Carries)>,
    mut waiting: Query<(&Behaving, &mut Fetches)>,
    models: Query<&HeldModel>,
) {
    let draws = |behaving: &Behaving| {
        let draws = behaving.has("weaponDraw");
        (draws != behaving.has("weaponSheathe")).then_some(draws)
    };
    for (behaving, mut fetches) in &mut waiting {
        if let Some(draws) = draws(behaving) {
            fetches.is_drawn = draws;
        }
    }
    for (behaving, mut carries) in &mut people {
        // silent-ok: a model that is not there yet has no scabbard.
        let model = models.get(carries.weapon).ok();
        let has_scabbard = model.is_some_and(|model| model.scabbard.is_some());
        let catches_up = (carries.is_late && has_scabbard).then_some(true);
        if let Some(draws) = draws(behaving).or(catches_up) {
            pass(&mut commands, &carries, model, draws);
            carries.is_late &= draws && !has_scabbard;
        }
    }
}

fn pass(commands: &mut Commands, carries: &Carries, model: Option<&HeldModel>, draws: bool) {
    let bone = if draws { carries.hand } else { carries.rest };
    commands.entity(carries.weapon).insert(ChildOf(bone));
    // A model without a scabbard goes as a whole.
    if let Some(scabbard) = model.and_then(|model| model.scabbard.as_ref()) {
        let stays = if draws {
            (ChildOf(carries.rest), scabbard.at_rest)
        } else {
            (ChildOf(scabbard.parent), scabbard.place)
        };
        commands.entity(scabbard.entity).insert(stays);
    }
}

#[cfg(test)]
mod tests;
