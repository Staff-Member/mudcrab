//! Blows: the player draws a weapon and strikes, and whoever is struck strikes back.
//!
//! The game's own animation graphs decide when a blow lands: they send `HitFrame` in the middle of
//! it. The player has the graph of the first person.
//!
//! STAND-IN(#1321): whoever fights does it until one of both is dead or far away. Nobody flees, and
//! only the player shoots, blocks and strikes with power.

mod arrest;
mod cast;
mod chase;
mod crime;
mod shoot;
pub mod sneak;
mod watch;

use crate::{
    actor_behavior::{Behaving, Lives, OwnArms},
    actor_drive::ActorDrive,
    actors::Actor,
    conditions::RuntimeConditions,
    door_crossing::DoorCrossing,
    papyrus_host::PLAYER_REFERENCE,
    physics::{PlayerBody, PlayerInput, WalkState},
    routines::{Hunts, RoutineSet},
    streaming::PendingAssetProfile,
    sun::HourPasses,
    things::{Holders, Justice, Offence, PlayerMoved, Things},
    vitals::{PLAYER_BASE, Vital, Vitals},
    world::components::{FormId, StreamingCamera},
};
use bevy::prelude::*;
use bevy_rapier3d::prelude::*;
use combat_rules::{
    hit::{
        Blow, Difficulty, Guard, Harm, Striker, Target, block_cost, fall, power_cost, stagger,
        strike,
    },
    style::{self, TURN},
    weapon::{Attack, Hold, Weapon},
};
use std::f32::consts::{PI, TAU};

/// Whoever is further away than this is no longer fought.
const LOST: f32 = 4096.0;
/// How wide somebody is, in units from the middle, where nothing says it.
const WIDTH: f32 = 20.0;
/// How far to each side a blow goes that has no data, in degrees.
const USUAL_WIDTH: f32 = 35.0;
/// The place of blocking among the skills.
const BLOCK: usize = 3;
/// Seconds after which a blow is over that the animation never ends.
const STRIKES: f32 = 3.0;
/// Seconds that somebody blocks who raised the guard before any blow came.
///
/// STAND-IN(#1321): the game takes the length from the style. How is unverified.
const GUARDS: [f32; 2] = [4.0, 8.0];
/// Seconds from the end of reeling to the next blow.
///
/// STAND-IN(#1321): that people draw again after a hit is unverified. Nothing else that is known
/// brings them back into the fight.
const AFTER_REELING: f32 = 0.6;
/// Seconds that somebody takes to fall.
const FALLS: f32 = 1.3;

/// `fPlayerDeathReloadTime`, in seconds.
const UNTIL_RELOAD: f32 = 5.0;
/// Seconds that the last saved game has to come back.
const PATIENCE: f32 = 10.0;

/// What the player has in the hands.
#[derive(Resource, Debug, Default)]
pub struct Hands {
    pub drawn: bool,
    /// The weapon that the animations know of.
    holds: Option<u32>,
    /// Seconds since the button went down for a blow that has not begun.
    waits: Option<f32>,
    /// The blow with power that was the last one. `None` after a usual one.
    power: Option<Attack>,
    /// The stamina that the blow costs as soon as the weapon swings.
    owes: f32,
    /// A blow has begun, and has not landed yet.
    swings: bool,
    blocks: bool,
    /// The spell that is being cast.
    cast: Option<cast::Cast>,
    /// Seconds since the bow is being drawn.
    draws: Option<f32>,
    /// How far it was drawn for the last shot, from 0 to 1.
    drew: f32,
    /// Whether an arrow is on the string.
    nocked: bool,
}

impl Hands {
    /// Whether an arrow is on the string of the drawn bow.
    pub fn has_arrow(&self) -> bool {
        self.nocked
    }
}

/// Seconds that the button is down before a blow has power.
///
/// STAND-IN(#1321): `fInitialPowerAttackDelay` is not read, and its value is unverified.
const UNTIL_POWER: f32 = 0.3;

/// Whom the player fights, for the display.
#[derive(Resource, Debug, Default, PartialEq)]
pub struct Foe {
    /// The reference.
    who: Option<u32>,
    name: String,
}

impl Foe {
    /// Whether the player fights somebody.
    pub fn is_there(&self) -> bool {
        self.who.is_some()
    }

    /// The name and the part of the health that is left.
    pub fn shown(&self, vitals: &Vitals) -> Option<(&str, f32)> {
        // Whoever is whole again is no longer among the hurt.
        let health = vitals.of(self.who?, Vital::Health);
        Some((&self.name, health.map_or(1.0, |pool| pool.part())))
    }
}

/// Seconds after the last blow in which the health of a foe is shown.
const SHOWN: f32 = 10.0;

/// Somebody who fights.
#[derive(Component, Debug)]
pub struct Fighter {
    foe: Entity,
    weapon: Option<u32>,
    attack: Option<Attack>,
    /// What they can block with.
    guard: Option<Guard>,
    /// Seconds for which they still block.
    guards: f32,
    /// Seconds until the next decision.
    waits: f32,
    /// Seconds since their last blow began.
    since: f32,
    /// They let the guard down for a blow.
    strikes: bool,
    /// Seconds since somebody struck them.
    calm: f32,
    flees: bool,
    /// Where they go instead of to the other one, in the coordinates of the game, while they flee or
    /// search.
    goes: Option<[f32; 3]>,
    /// Seconds until they choose another place.
    until: f32,
    /// The other one is lost.
    gives_up: bool,
}

/// Somebody who falls, with the seconds until they lie.
#[derive(Component)]
struct Falls(f32);

/// Lies dead. The body stays as it fell.
#[derive(Component)]
pub struct Dead;

/// A blow that reached somebody.
#[derive(Message, Debug, Clone, Copy)]
struct Struck {
    who: Entity,
    by: Entity,
    health: f32,
    /// What a guard kept away.
    blocked: Option<f32>,
    /// How much it lets the other one reel, from 0 to 1.
    stagger: f32,
}

/// Somebody who reels, with the seconds until they stand firm again at the latest. Another blow
/// does not let them reel anew.
#[derive(Component)]
struct Reels(f32);

/// `fStaggerMaxDuration`.
const REELS: f32 = 3.0;

/// The rules that move the player's own arms.
type ArmRules<'w, 's> = Query<'w, 's, &'static mut Behaving, With<OwnArms>>;

type View<'w, 's> = Query<'w, 's, &'static GlobalTransform, With<StreamingCamera>>;

pub struct FightPlugin;

impl Plugin for FightPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Hands>()
            .init_resource::<Foe>()
            .init_resource::<sneak::Sneaking>()
            .init_resource::<sneak::PlayerPosture>()
            .add_message::<Struck>()
            .add_message::<cast::SpellHits>()
            .add_message::<Offence>()
            .init_resource::<RuntimeConditions>()
            .init_resource::<arrest::Led>()
            .init_resource::<arrest::Resisted>()
            .add_message::<Justice>()
            .add_message::<HourPasses>()
            .add_message::<PlayerMoved>()
            .add_systems(
                Update,
                (
                    sneak::crouch,
                    (use_hands, sneak::pace, pay).chain(),
                    hit_the_ground,
                    (
                        shoot::loose,
                        cast::cast,
                        shoot::fly,
                        cast::arrive,
                        player_strikes,
                        others_strike,
                    )
                        .chain(),
                    (watch::watch, sneak::look_out).chain(),
                    name_foe,
                    hold_off,
                    (
                        (crime::forget, crime::strike).chain(),
                        crime::kill,
                        crime::intrude,
                        crime::judge,
                        arrest::carry_out,
                        arrest::escape,
                        arrest::come,
                        arrest::lead,
                        crime::publish,
                    )
                        .chain(),
                    (stand_firm, suffer, chase::chase, fight).chain(),
                    fall_down,
                    lie,
                    end,
                )
                    .chain()
                    .before(RoutineSet)
                    .run_if(resource_exists::<Things>),
            );
    }
}

/// Numbers that look thrown, the same in each run.
fn dice(seed: &mut u32) -> f32 {
    *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    (*seed >> 8) as f32 / (1u32 << 24) as f32
}

/// The number that the animations have for the thing in a hand.
fn hand_type(hold: Option<Hold>) -> f32 {
    f32::from(hold.map_or(0, |hold| hold as u8))
}

/// R draws and puts away, and the left button strikes.
fn use_hands(
    (keys, buttons): (
        Res<ButtonInput<KeyCode>>,
        Option<Res<ButtonInput<MouseButton>>>,
    ),
    (time, input): (Res<Time<Virtual>>, PlayerInput),
    (things, holders): (Res<Things>, Res<Holders>),
    view: View,
    vitals: Res<Vitals>,
    mut hands: ResMut<Hands>,
    mut arms: ArmRules,
) {
    let (Ok(mut arms), Some(buttons)) = (arms.single_mut(), buttons) else {
        return;
    };
    if time.is_paused() || !input.moves_player() {
        // A spell that is not on its way goes out when a menu takes the keys.
        if hands.cast.is_some_and(|cast| cast.released.is_none()) {
            hands.cast = None;
            arms.send("CastStop");
        }
        return;
    }
    let strikes = buttons.just_pressed(MouseButton::Left);
    let turns = keys.just_pressed(KeyCode::KeyR) || (strikes && !hands.drawn);
    let weapon = things.held_weapon(&holders);
    let spell = things.ready_spell(&holders).map(|(form, _)| form);
    let form = weapon.map(|(form, _)| form).or(spell);
    let weapon = weapon.map(|(_, weapon)| weapon);
    let changes = hands.drawn && form != hands.holds;
    if turns {
        hands.drawn = !hands.drawn;
    }
    if turns || changes {
        (hands.holds, hands.waits, hands.blocks) = (form, None, false);
        (hands.draws, hands.nocked) = (None, false);
        (hands.owes, hands.swings) = (0.0, false);
        hands.cast = None;
        let kind = match spell {
            Some(_) => cast::SPELL,
            None => hand_type(weapon.map(|it| it.hold)),
        };
        arms.set("iRightHandType", kind);
        arms.set("iRightHandEquipped", 1.0);
        debug!(
            "the player's hands are drawn: {}, with {form:x?}",
            hands.drawn
        );
        arms.send(if hands.drawn { "WeapEquip" } else { "Unequip" });
        return;
    }
    if !hands.drawn {
        return;
    }
    let presses = (strikes, buttons.pressed(MouseButton::Left));
    let mine = (&*holders, &*vitals);
    let seconds = time.delta_secs();
    if cast::use_spell(&mut hands, &mut arms, &things, mine, presses, seconds) {
        return;
    }
    let hold = weapon.map(|weapon| weapon.hold);
    let has_arrow = hold.is_some_and(|hold| things.arrow_for(&holders, hold).is_some());
    if shoot::use_bow(
        &mut hands,
        &mut arms,
        (shoot::is_bow(hold), has_arrow),
        (strikes, buttons.pressed(MouseButton::Left)),
        time.delta_secs(),
    ) {
        return;
    }
    let blocks = buttons.pressed(MouseButton::Right) && things.guard(&holders).is_some();
    if blocks != hands.blocks {
        hands.blocks = blocks;
        arms.send(if blocks { "blockStart" } else { "blockStop" });
    }
    if blocks {
        // STAND-IN(#1321): a blow with the shield or the handle is missing.
        hands.waits = None;
        return;
    }
    if strikes {
        hands.waits = Some(0.0);
    }
    let Some(waits) = &mut hands.waits else {
        return;
    };
    *waits += time.delta_secs();
    let is_long = *waits >= UNTIL_POWER;
    if !is_long && buttons.pressed(MouseButton::Left) {
        return;
    }
    hands.waits = None;
    let stamina = vitals.of(PLAYER_REFERENCE, Vital::Stamina);
    let is_strong = stamina.is_none_or(|stamina| !stamina.is_empty());
    let attack = (is_long && is_strong).then(|| {
        let view = view.single().map_or(Quat::IDENTITY, |view| view.rotation());
        let event = power_event(view.inverse() * input.wish(), weapon.is_none());
        things.attack_called(PLAYER_BASE, event).cloned()
    });
    (hands.power, hands.owes, hands.swings) = (attack.flatten(), 0.0, true);
    let Some(attack) = &hands.power else {
        arms.send("attackStart");
        return;
    };
    arms.send(&attack.event);
    // silent-ok: bare hands count as the weight 1.
    let weight = weapon.map_or(1.0, |weapon| weapon.weight);
    hands.owes = power_cost(weight, attack.stamina_mult, things.fight_settings());
}

/// Takes the stamina for a blow when the weapon swings, whether or not it meets somebody.
fn pay(
    arms: Query<&Behaving, With<OwnArms>>,
    things: Res<Things>,
    mut vitals: ResMut<Vitals>,
    mut hands: ResMut<Hands>,
) {
    if !hands.swings && hands.owes <= 0.0 {
        return;
    }
    let has = |words: [&str; 2]| (arms.iter()).any(|arms| words.iter().any(|word| arms.has(word)));
    if hands.owes > 0.0 && has(["weaponSwing", "HitFrame"]) {
        vitals.pay(&things, std::mem::take(&mut hands.owes));
    }
    if has(["HitFrame", "attackStop"]) {
        hands.swings = false;
    }
}

/// The blow with power for the way that the player goes, seen from the player.
fn power_event(way: Vec3, is_bare: bool) -> &'static str {
    let (right, ahead) = (way.x, -way.z);
    match () {
        // Bare hands have no other one.
        () if is_bare => "attackPowerStartForwardH2HRightHand",
        () if way.length() < 0.1 => "attackPowerStartInPlace",
        () if ahead.abs() >= right.abs() && ahead > 0.0 => "attackPowerStartForward",
        () if ahead.abs() >= right.abs() => "attackPowerStartBackward",
        () if right > 0.0 => "attackPowerStartRight",
        () => "attackPowerStartLeft",
    }
}

/// Takes health for a fall, counted from where the player lost the ground.
///
/// STAND-IN(#1321): water does not soften a fall yet.
fn hit_the_ground(
    players: Query<(&Transform, &WalkState), With<PlayerBody>>,
    crossing: Option<Res<DoorCrossing>>,
    things: Res<Things>,
    mut vitals: ResMut<Vitals>,
    mut falls: Local<bool>,
) {
    let Ok((place, state)) = players.single() else {
        return;
    };
    // Whoever is set down somewhere else did not fall there.
    if crossing.is_some_and(|crossing| crossing.is_active()) {
        *falls = false;
        return;
    }
    if std::mem::replace(&mut *falls, state.airborne) && !state.airborne {
        let height = state.fall_start_height - place.translation.y;
        let harm = fall(height, things.fight_settings());
        if harm > 0.0 {
            debug!("the player falls {height:.0} units and loses {harm:.1}");
            let player = (PLAYER_REFERENCE, PLAYER_BASE);
            vitals.take(&things, player, Vital::Health, harm);
        }
    }
}

/// Whether a blow reaches somebody: `to` is the flat way, and `ahead` where the blow goes.
fn reaches(to: Vec3, ahead: Vec3, reach: f32, width: f32) -> bool {
    let (to, ahead) = (to.with_y(0.0), ahead.with_y(0.0));
    to.length() - WIDTH <= reach && to.angle_between(ahead) <= width * PI / 180.0
}

/// How far up or down a blow reaches from the feet of whoever strikes, to the feet or the middle of
/// the other one.
const HEIGHTS: std::ops::Range<f32> = -130.0..300.0;
/// From how far above the feet a blow comes, and where it goes.
const CHEST: f32 = 90.0;

/// How far somebody is from where a blow goes, in parts of a half turn.
fn aside(to: Vec3, ahead: Vec3) -> f32 {
    to.with_y(0.0).angle_between(ahead.with_y(0.0)) / PI
}

/// From where a blow comes for somebody, as a part of a full turn to the right.
fn side(at: &GlobalTransform, from: Vec3) -> f32 {
    let to = from - at.translation();
    let right = to.dot(at.right().as_vec3());
    (right.atan2(to.dot(at.forward().as_vec3())) / TAU).rem_euclid(1.0)
}

type Standing = (With<Lives>, Without<Falls>, Without<PendingAssetProfile>);

fn player_strikes(
    arms: Query<&Behaving, With<OwnArms>>,
    (camera, hands): (View, Res<Hands>),
    (player, physics): (Query<Entity, With<PlayerBody>>, ReadRapierContext),
    others: Query<(Entity, &GlobalTransform, &Actor, Option<&Fighter>), Standing>,
    (things, holders, mut ambush): (Res<Things>, Res<Holders>, sneak::Ambush),
    mut struck: MessageWriter<Struck>,
    mut seed: Local<u32>,
) {
    let hits = arms.iter().any(|arms| arms.has("HitFrame"));
    let (true, Ok(view), Ok(player)) = (hits, camera.single(), player.single()) else {
        return;
    };
    let settings = things.fight_settings();
    let weapon = things.held_weapon(&holders).map(|(form, weapon)| Weapon {
        damage: weapon.damage * things.players_blow(Some(form)),
        ..weapon
    });
    let Some((_, unarmed)) = things.fight_skills(PLAYER_BASE) else {
        debug!("the player cannot strike: the strength is not known");
        return;
    };
    let (from, ahead) = (view.translation(), view.forward().as_vec3());
    let reach = match &weapon {
        Some(weapon) => weapon.reach * settings.reach,
        None => unarmed.reach,
    };
    let solid = physics.single().ok(); // silent-ok: without solid things nothing is between.
    let near = others.iter().filter_map(|(entity, place, actor, fighter)| {
        let to = place.translation() - from;
        // From the knees to over the head.
        let is_level = (-250.0..120.0).contains(&to.y);
        (is_level && reaches(to, ahead, reach, USUAL_WIDTH)).then_some((
            entity,
            to,
            (actor, place, fighter),
        ))
    });
    let faced = near.min_by(|a, b| aside(a.1, ahead).total_cmp(&aside(b.1, ahead)));
    let Some((who, to, (actor, place, fighter))) = faced else {
        return;
    };
    let middle = to + Vec3::Y * 70.0;
    if let (Some(solid), Ok(way)) = (solid, Dir3::new(middle)) {
        let filter = QueryFilter::default().exclude_rigid_body(player);
        let hit = solid.cast_ray(from, *way, middle.length() - WIDTH, true, filter);
        if hit.is_some() {
            return;
        }
    }
    let base = actor.base_form_id;
    let is_sneak = ambush.surprises(&things, (who, place, base));
    let luck = (dice(&mut seed), is_sneak);
    // STAND-IN(#1321): from how far to the side a blow can be blocked is unverified.
    let sees = place.forward().dot(to) < 0.0;
    let guard = fighter.filter(|fighter| sees && fighter.guards > 0.0);
    let guard = guard.and_then(|fighter| fighter.guard);
    let Some(harm) = strike_other(&things, (base, guard), weapon, hands.power.as_ref(), luck)
    else {
        return;
    };
    ambush.tell(&things, &harm);
    // silent-ok: no record describes a usual blow, and it lets nobody reel.
    let offset = hands.power.as_ref().map_or(0.0, |power| power.stagger);
    struck.write(Struck {
        who,
        by: player,
        health: harm.health,
        blocked: harm.blocked,
        stagger: reeling(&things, weapon.as_ref(), offset, base),
    });
}

/// How much a blow lets somebody reel. Nobody does whose mass is not known.
fn reeling(things: &Things, weapon: Option<&Weapon>, offset: f32, base: u32) -> f32 {
    things.mass(base).map_or(0.0, |mass| {
        let other = (mass, base == PLAYER_BASE);
        stagger(weapon, offset, other, things.fight_settings())
    })
}

/// What a blow or a shot of the player does to somebody. `None` if nobody knows how strong they are.
fn strike_other(
    things: &Things,
    (base, guard): (u32, Option<Guard>),
    weapon: Option<Weapon>,
    power: Option<&Attack>,
    (dice, is_sneak): (f32, bool),
) -> Option<Harm> {
    let settings = things.fight_settings();
    let (skills, unarmed) = things.fight_skills(PLAYER_BASE)?;
    let skill =
        |number: Option<usize>| number.and_then(|number| skills.get(number.checked_sub(6)?));
    let striker = Striker {
        is_player: true,
        // silent-ok: bare hands have no skill.
        skill: skill(weapon.and_then(|weapon| weapon.skill))
            .copied()
            .unwrap_or(0.0),
        unarmed: unarmed.damage,
        critical: 0.0,
    };
    let blow = Blow {
        weapon,
        mult: power.map_or(1.0, |power| power.damage_mult),
        is_power: power.is_some(),
        is_sneak,
        dice,
    };
    let other = things.fight_skills(base);
    // silent-ok: animals have no armour.
    let (armor, pieces) = other.map_or((0.0, 0), |(skills, _)| things.own_armor(base, &skills));
    // silent-ok: as for the armour.
    let practice = other.map_or(0.0, |(skills, _)| skills[BLOCK]);
    Some(strike(
        &striker,
        &blow,
        &Target {
            armor,
            pieces,
            guard: guard.map(|guard| (guard, practice)),
            ..default()
        },
        Difficulty::default(),
        settings,
    ))
}

fn others_strike(
    fighters: Query<(Entity, &Actor, &Fighter, &Behaving, &GlobalTransform), Standing>,
    places: Query<(&GlobalTransform, Has<PlayerBody>)>,
    (physics, parents): (ReadRapierContext, Query<&ChildOf>),
    (things, holders): (Res<Things>, Res<Holders>),
    (hands, view): (Res<Hands>, View),
    mut struck: MessageWriter<Struck>,
    mut seed: Local<u32>,
) {
    for (by, actor, fighter, behaving, at) in &fighters {
        let (true, Ok((to, is_player))) = (behaving.has("HitFrame"), places.get(fighter.foe))
        else {
            continue;
        };
        let settings = things.fight_settings();
        let Some((skills, unarmed)) = things.fight_skills(actor.base_form_id) else {
            debug!(
                "{:08X} cannot strike: its strength is not known",
                actor.base_form_id
            );
            continue;
        };
        let weapon = fighter.weapon.and_then(|form| things.weapon(form)).copied();
        let reach = weapon.map_or(unarmed.reach, |weapon| weapon.reach * settings.reach);
        let attack = fighter.attack.as_ref();
        let width = attack.map_or(USUAL_WIDTH, |attack| attack.width.max(1.0));
        let to = to.translation() - at.translation();
        if !HEIGHTS.contains(&to.y) || !reaches(to, at.forward().as_vec3(), reach + WIDTH, width) {
            continue;
        }
        // No blow goes through a wall or a floor. The place of the player is that of the middle.
        let from = at.translation() + Vec3::Y * CHEST;
        let way = if is_player { to } else { to + Vec3::Y * CHEST } - Vec3::Y * CHEST;
        let is_between = |thing: Entity| {
            let mut of = std::iter::once(thing).chain(parents.iter_ancestors(thing));
            !of.any(|of| of == by || of == fighter.foe)
        };
        let filter = QueryFilter::default()
            .exclude_sensors()
            .predicate(&is_between);
        // silent-ok: without solid things nothing is between.
        if let (Ok(solid), Ok(ahead)) = (physics.single(), Dir3::new(way))
            && solid
                .cast_ray(from, *ahead, way.length(), true, filter)
                .is_some()
        {
            continue;
        }
        let skill = weapon.and_then(|weapon| skills.get(weapon.skill?.checked_sub(6)?));
        let striker = Striker {
            is_player: false,
            skill: skill.copied().unwrap_or(0.0), // silent-ok: bare hands have no skill.
            unarmed: unarmed.damage,
            critical: 0.0,
        };
        let blow = Blow {
            weapon,
            mult: attack.map_or(1.0, |attack| attack.damage_mult),
            is_power: attack.is_some_and(|attack| attack.is_power),
            is_sneak: false,
            dice: dice(&mut seed),
        };
        // silent-ok: nobody but the player is struck by others yet.
        let own = is_player
            .then(|| things.fight_skills(PLAYER_BASE))
            .flatten();
        let (armor, pieces) = own.map_or((0.0, 0), |(skills, _)| {
            things.armor(holders.worn.forms(), &skills, true)
        });
        // STAND-IN(#1321): from how far to the side a blow can be blocked is unverified.
        let sees = view.single().is_ok_and(|view| view.forward().dot(to) < 0.0);
        let guard = (is_player && hands.blocks && sees)
            .then(|| things.guard(&holders))
            .flatten();
        let target = Target {
            is_player,
            armor,
            pieces,
            guard: guard.zip(own.map(|(skills, _)| skills[BLOCK])),
            ..default()
        };
        let harm = strike(&striker, &blow, &target, Difficulty::default(), settings);
        struck.write(Struck {
            who: fighter.foe,
            by,
            health: harm.health,
            blocked: harm.blocked,
            // STAND-IN(#1321): the player does not reel yet.
            stagger: 0.0,
        });
    }
}

/// Keeps the name of whom the player struck last. It goes some time later, or with the dead.
fn name_foe(
    mut blows: MessageReader<Struck>,
    people: Query<(&Actor, &FormId)>,
    players: Query<(), With<PlayerBody>>,
    (time, things, vitals): (Res<Time>, Res<Things>, Res<Vitals>),
    mut foe: ResMut<Foe>,
    mut left: Local<f32>,
) {
    for blow in blows.read() {
        let other = if players.contains(blow.by) {
            blow.who
        } else if players.contains(blow.who) {
            blow.by
        } else {
            continue;
        };
        if let Ok((actor, id)) = people.get(other) {
            *left = SHOWN;
            foe.set_if_neq(Foe {
                who: Some(id.0),
                name: things.person_name(actor.base_form_id),
            });
        }
    }
    *left -= time.delta_secs();
    let dead = foe.who.and_then(|who| vitals.of(who, Vital::Health));
    if foe.who.is_some() && (*left <= 0.0 || dead.is_some_and(|health| health.is_empty())) {
        foe.set_if_neq(Foe::default());
    }
}

type Sufferers<'w, 's> = Query<
    'w,
    's,
    (
        &'static Actor,
        &'static FormId,
        Option<&'static mut Behaving>,
        Option<&'static mut Fighter>,
        Has<Reels>,
    ),
    (Without<Dead>, Without<Falls>),
>;

/// Lets the arms of the player shake behind the guard, and takes the stamina for it.
fn hold_off(
    mut blows: MessageReader<Struck>,
    players: Query<(), With<PlayerBody>>,
    mut arms: ArmRules,
    things: Res<Things>,
    mut vitals: ResMut<Vitals>,
) {
    for blow in blows.read().filter(|blow| players.contains(blow.who)) {
        let Some(blocked) = blow.blocked else {
            continue;
        };
        let cost = block_cost(blocked, things.fight_settings());
        let player = (PLAYER_REFERENCE, PLAYER_BASE);
        vitals.take(&things, player, Vital::Stamina, cost);
        for mut arms in &mut arms {
            arms.send("blockHitStart");
        }
    }
}

/// Lets somebody fight against `foe`.
fn take_up(things: &Things, base: u32, foe: Entity) -> (Fighter, Hunts) {
    let weapon = things.own_weapon(base);
    let reach = weapon.and_then(|form| things.weapon(form));
    let reach = reach.map_or(100.0, |it| it.reach * things.fight_settings().reach);
    let fighter = Fighter {
        foe,
        weapon,
        attack: None,
        guard: things.own_guard(base, weapon),
        guards: 0.0,
        waits: -1.0,
        since: 0.0,
        strikes: false,
        // Nobody has struck them yet.
        calm: f32::INFINITY,
        flees: false,
        goes: None,
        gives_up: false,
        until: 0.0,
    };
    (fighter, Hunts::new(foe, reach * 0.8 + WIDTH))
}

/// Ends the reeling when the animation says so.
fn stand_firm(
    mut commands: Commands,
    time: Res<Time>,
    mut reeling: Query<(Entity, &mut Reels, Option<&Behaving>)>,
) {
    for (entity, mut reels, behaving) in &mut reeling {
        reels.0 -= time.delta_secs();
        if reels.0 <= 0.0 || behaving.is_some_and(|behaving| behaving.has("staggerStop")) {
            commands.entity(entity).remove::<Reels>();
        }
    }
}

/// Takes the health away, and lets whoever is struck answer.
fn suffer(
    mut commands: Commands,
    mut blows: MessageReader<Struck>,
    mut sufferers: Sufferers,
    players: Query<(), With<PlayerBody>>,
    places: Query<&GlobalTransform>,
    things: Res<Things>,
    mut vitals: ResMut<Vitals>,
) {
    for blow in blows.read() {
        if players.contains(blow.who) {
            let player = (PLAYER_REFERENCE, PLAYER_BASE);
            let left = vitals.take(&things, player, Vital::Health, blow.health);
            debug!("the player loses {:.1} and has {left:?}", blow.health);
            continue;
        }
        let Ok((actor, id, behaving, mut fights, reels)) = sufferers.get_mut(blow.who) else {
            continue;
        };
        let who = (id.0, actor.base_form_id);
        let Some(left) = vitals.take(&things, who, Vital::Health, blow.health) else {
            debug!("{:08X} cannot be hurt: its strength is not known", id.0);
            continue;
        };
        debug!("{:08X} loses {:.1} and has {left:.1}", id.0, blow.health);
        let mut sufferer = commands.entity(blow.who);
        let (may_die, is_essential) = things.may_die(actor.base_form_id);
        let by_player = players.contains(blow.by);
        if left <= 0.0 && (may_die || by_player) && !is_essential {
            sufferer.insert(Falls(FALLS)).remove::<(Fighter, Hunts)>();
            if let Some(mut behaving) = behaving {
                for event in ["DeathAnim", "deathStart"] {
                    behaving.send(event);
                }
            }
            continue;
        }
        if left <= 0.0 {
            // STAND-IN(#1321): they should kneel for a while. Here they only give up.
            vitals.heal(id.0);
            sufferer.remove::<(Fighter, Hunts)>();
            continue;
        }
        if blow.stagger > 0.0 && !reels {
            if let (Some(mut behaving), Ok([at, by])) =
                (behaving, places.get_many([blow.who, blow.by]))
            {
                behaving.send("blockStop");
                behaving.set("staggerDirection", side(at, by.translation()));
                behaving.set("staggerMagnitude", blow.stagger);
                behaving.send("staggerStart");
            }
            sufferer.insert(Reels(REELS));
            if let Some(fighter) = &mut fights {
                fighter.guards = 0.0;
            }
        } else if let Some(blocked) = blow.blocked {
            let cost = block_cost(blocked, things.fight_settings());
            vitals.take(&things, who, Vital::Stamina, cost);
            if let Some(mut behaving) = behaving {
                behaving.send("blockHitStart");
            }
        }
        if let Some(mut fighter) = fights {
            fighter.calm = 0.0;
        } else {
            let (fighter, hunts) = take_up(&things, actor.base_form_id, blow.by);
            sufferer.insert((
                Fighter {
                    calm: 0.0,
                    ..fighter
                },
                hunts,
            ));
        }
    }
}

type Fighting<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Actor,
        &'static FormId,
        &'static mut Fighter,
        &'static mut Hunts,
        &'static mut Behaving,
        &'static GlobalTransform,
    ),
    Standing,
>;

/// Everybody who fights draws, comes near and strikes.
fn fight(
    mut commands: Commands,
    time: Res<Time>,
    mut fighters: Fighting,
    places: Query<(&GlobalTransform, Has<PlayerBody>)>,
    (things, hands): (Res<Things>, Res<Hands>),
    mut vitals: ResMut<Vitals>,
    mut seed: Local<u32>,
) {
    let seconds = time.delta_secs();
    for (entity, actor, id, mut fighter, mut hunts, mut behaving, at) in &mut fighters {
        // The player is given up when nobody notices them any more.
        let gone = places.get(fighter.foe).map_or(true, |(foe, is_player)| {
            !is_player && foe.translation().distance(at.translation()) > LOST
        });
        if gone || fighter.gives_up || vitals.player_is_dead() {
            behaving.send("Unequip");
            commands.entity(entity).remove::<(Fighter, Hunts)>();
            continue;
        }
        if hunts.goes != fighter.goes {
            hunts.goes = fighter.goes;
            hunts.stays &= fighter.goes.is_none();
        }
        fighter.since += seconds;
        let guarded = fighter.guards > 0.0;
        fighter.guards -= seconds;
        if fighter.flees || hunts.goes.is_some() {
            fighter.guards = 0.0;
        }
        if guarded && fighter.guards <= 0.0 {
            behaving.send("blockStop");
        }
        if fighter.flees {
            continue;
        }
        // The first time: the weapon comes out.
        if fighter.waits < 0.0 {
            let hold = fighter.weapon.and_then(|form| things.weapon(form));
            behaving.set("iRightHandType", hand_type(hold.map(|weapon| weapon.hold)));
            behaving.set("iRightHandEquipped", 1.0);
            behaving.send("WeapEquip");
            fighter.waits = 1.5;
            continue;
        }
        // Whoever reels does not end the blow, and stands as in peace afterwards. Drawing in the
        // frame of the hit has no effect either.
        if behaving.has("staggerStop") {
            hunts.stays = false;
            behaving.send("WeapEquip");
            fighter.waits = fighter.waits.max(AFTER_REELING);
        }
        if hunts.stays && (behaving.has("attackStop") || fighter.since > STRIKES) {
            hunts.stays = false;
            fighter.waits = TURN;
        }
        fighter.waits = (fighter.waits - seconds).max(0.0);
        // Nobody strikes at a place where somebody was.
        if hunts.goes.is_some() {
            continue;
        }
        let Ok((foe, is_player)) = places.get(fighter.foe) else {
            continue;
        };
        let to = foe.translation() - at.translation();
        let is_near = reaches(to, at.forward().as_vec3(), hunts.near, USUAL_WIDTH);
        if fighter.waits > 0.0 || hunts.stays || !is_near {
            continue;
        }
        fighter.waits = TURN;
        let Some(style) = things.style(actor.base_form_id) else {
            continue;
        };
        let settings = things.fight_settings();
        let sees = style::Foe {
            swings: is_player && hands.swings,
            blocks: is_player && hands.blocks,
            reels: false,
        };
        *seed ^= id.0;
        let is_up = fighter.guards > 0.0;
        let strikes = style.strikes(fighter.since, is_up, sees, settings);
        if !fighter.strikes && dice(&mut seed) >= strikes {
            let has_shield = match fighter.guard {
                Some(Guard::Shield(_)) => true,
                Some(Guard::Weapon(_)) => false,
                None => continue,
            };
            let blocks = match sees.swings {
                true => style.parries(settings),
                false => style.guards(has_shield, settings),
            };
            if !is_up && dice(&mut seed) < blocks {
                let more = dice(&mut seed);
                fighter.guards = match sees.swings {
                    true => 1.0 + more,
                    false => GUARDS[0] + (GUARDS[1] - GUARDS[0]) * more,
                };
                debug!("{:08X} blocks for {:.1} s", id.0, fighter.guards);
                behaving.send("blockStart");
            }
            continue;
        }
        // The guard goes down first, and the blow comes with the next decision.
        if is_up {
            (fighter.guards, fighter.strikes) = (0.0, true);
            behaving.send("blockStop");
            continue;
        }
        let hold = fighter.weapon.and_then(|form| things.weapon(form)).copied();
        let who = (id.0, actor.base_form_id);
        let stamina = vitals.of(id.0, Vital::Stamina);
        let is_tired = stamina.is_some_and(|stamina| stamina.is_empty());
        let weight = |attack: &Attack| match attack.is_power && is_tired {
            true => 0.0,
            false => style.weight(attack, sees),
        };
        let kind = hold.map(|weapon| weapon.hold);
        let attack = things.attack(actor.race_id, kind, weight, dice(&mut seed));
        let attack = attack.cloned();
        let event = attack
            .as_ref()
            .map_or("attackStart", |attack| &attack.event);
        debug!("{:08X} strikes: {event}", id.0);
        behaving.send(event);
        if let Some(attack) = attack.as_ref().filter(|attack| attack.is_power) {
            // silent-ok: bare hands count as the weight 1.
            let weight = hold.map_or(1.0, |weapon| weapon.weight);
            let cost = power_cost(weight, attack.stamina_mult, settings);
            vitals.take(&things, who, Vital::Stamina, cost);
        }
        (fighter.attack, fighter.since, fighter.strikes) = (attack, 0.0, false);
        hunts.stays = true;
    }
}

/// The dead lie as they fell, and can be searched.
fn fall_down(
    mut commands: Commands,
    time: Res<Time>,
    mut falling: Query<(Entity, &Actor, &FormId, &mut Falls, Option<&mut ActorDrive>)>,
    mut things: ResMut<Things>,
) {
    for (entity, actor, id, mut falls, drive) in &mut falling {
        if let Some(mut drive) = drive
            && drive.speed != 0.0
        {
            drive.speed = 0.0;
        }
        falls.0 -= time.delta_secs();
        if falls.0 <= 0.0 {
            let who = (id.0, actor.base_form_id);
            let things = things.bypass_change_detection();
            things.lay_down(&mut commands, entity, who);
            commands
                .entity(entity)
                .remove::<(Falls, Lives)>()
                .insert(Dead);
        }
    }
}

type Fresh = (Added<Behaving>, With<Lives>, Without<Falls>);

/// Somebody who was killed before lies dead again when their cell comes back.
fn lie(
    mut commands: Commands,
    mut fresh: Query<(Entity, &FormId, &mut Behaving), Fresh>,
    vitals: Res<Vitals>,
) {
    for (entity, id, mut behaving) in &mut fresh {
        let health = vitals.of(id.0, Vital::Health);
        if !health.is_some_and(|health| health.is_empty()) {
            continue;
        }
        for event in ["DeathAnim", "deathStart"] {
            behaving.send(event);
        }
        commands.entity(entity).insert(Falls(FALLS));
    }
}

/// The last saved game begins again some seconds after the player's death.
///
/// STAND-IN(#1321): the player can still walk in this time. The game goes to its main menu if
/// nothing was ever saved; here the player lives on.
fn end(mut commands: Commands, time: Res<Time>, vitals: Res<Vitals>, mut passed: Local<f32>) {
    if !vitals.player_is_dead() {
        *passed = 0.0;
        return;
    }
    let before = *passed;
    *passed += time.delta_secs();
    let is_past = |moment| before < moment && *passed >= moment;
    if is_past(UNTIL_RELOAD) {
        commands.queue(|world: &mut World| {
            if !crate::saving::load_newest(world) {
                live_on(world);
            }
        });
    } else if is_past(UNTIL_RELOAD + PATIENCE) {
        // The game could not be loaded.
        commands.queue(live_on);
    }
}

fn live_on(world: &mut World) {
    // A game that is still to be loaded would take away what comes now.
    crate::saving::forget_load(world);
    world.resource_mut::<Vitals>().heal(PLAYER_REFERENCE);
}

#[cfg(test)]
mod tests;
