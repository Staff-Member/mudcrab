//! Picking a lock: the mouse turns the pick, A or D the lock, and Escape leaves it.
//!
//! The lock, the blade and the pick are the game's own models, held before the camera as the
//! player's arms are. `lockpickingmenu.swf` shows the words.
//!
//! STAND-IN(#362): the scene behind is the world as it is.

use super::{
    Holders, LOCKPICK, Learns, Offence, PlayerMoved, SKELETON_KEY, Things, bag::BagInputSet,
};
use crate::{
    console::ConsoleState,
    held::scene,
    interface::LOCKPICKING,
    objectives::ObjectiveNotice,
    papyrus_host::{ItemsMoved, PLAYER_REFERENCE},
    physics::PlayerInput,
    retail_lighting::LightUnits,
    settings_ui::SettingsMenuState,
    sound::Hear,
    visual_profile::VisualProfile,
    vitals::PLAYER_BASE,
    world::components::StreamingCamera,
};
use bevy::{
    input::{InputSystems, mouse::AccumulatedMouseMotion},
    light::NotShadowCaster,
    prelude::*,
    world_serialization::{WorldAssetRoot, WorldInstanceReady},
};
use inventory_rules::{
    lock::{Hardness, Outcome, Pick, Picking},
    perk,
};
use std::{
    f32::consts::FRAC_PI_2,
    hash::{BuildHasher, Hasher, RandomState},
};
use ui::{Screen, ShowInterface};

const LOCK: &str = "meshes/interface/lockpicking/lockpickshiv01.glb";
const PICK: &str = "meshes/interface/lockpicking/lockpick01.glb";
/// The middle of the keyhole in the models, to the right and up, in their units.
const KEYHOLE: Vec2 = Vec2::new(14.5, 1.5);
/// The models are this much smaller, and this far before the camera, so that no wall is before them.
const SIZE: f32 = 0.1;
const AWAY: f32 = 22.0;
/// Degrees that the pick turns for a point of the mouse.
const TURN: f32 = 0.25;
/// Over the HUD and below the console.
const DEPTH: i32 = 3;
/// The place of this among the skills.
const LOCKPICKING_SKILL: usize = 8;
/// What a broken pick teaches: `fSkillUsageLockPickBroken`.
const FOR_A_PICK: f32 = 0.25;

/// What a lock teaches: `fSkillUsageLockPickVeryEasy` to `fSkillUsageLockPickVeryHard`.
fn for_a_lock(level: u8) -> f32 {
    match Hardness::of(level) {
        Some(Hardness::Novice) | None => 2.0,
        Some(Hardness::Apprentice) => 3.0,
        Some(Hardness::Adept) => 5.0,
        Some(Hardness::Expert) => 8.0,
        Some(Hardness::Master) => 13.0,
    }
}

/// The sounds by their records.
mod sounds {
    pub const ENTER: u32 = 0xC1910;
    pub const MOVE: u32 = 0xC1911;
    pub const STOP: u32 = 0xC1912;
    pub const BREAK: u32 = 0xC1916;
    pub const OPEN: u32 = 0xC1917;
    pub const TURN: u32 = 0xC1919;
}

/// The lock that the player is about to pick.
#[derive(Resource, Debug, Default)]
pub struct Picks {
    /// A lock that was just used, with its level.
    wants: Option<(u32, u8)>,
    open: Option<Open>,
    /// The key that closed it must not do anything else, so the input goes back a frame later.
    closing: bool,
    /// What was behind the lock opens by itself, as if the player had used it once more.
    enters: bool,
    /// That key has to come up again.
    entered: bool,
    /// The pick in use, with its wear.
    pick: Pick,
}

#[derive(Debug)]
struct Open {
    reference: u32,
    level: u8,
    picking: Picking,
    last: Outcome,
    /// Whoever saw the player turn the lock knows it already.
    is_told: bool,
    /// Degrees since the pick was heard last.
    moved: f32,
}

impl Picks {
    /// The player uses a lock. Answers whether they can try to pick it.
    pub(super) fn begin(&mut self, reference: u32, level: u8) -> bool {
        let can = Hardness::of(level).is_some();
        if can {
            self.wants = Some((reference, level));
        }
        can
    }

    /// Turns the lock as far as it goes.
    #[cfg(test)]
    pub(super) fn solve(&mut self) {
        let open = self.open.as_mut().expect("a lock is being picked");
        open.picking.angle = open.picking.right_angle();
        open.picking.turned = 1.0;
    }

    /// Whether the keys are for the lock. They still are in the frame after it was left.
    pub fn has_keys(&self) -> bool {
        self.is_open() || self.closing
    }

    /// Leaves the lock as it is.
    pub(super) fn stop(&mut self) {
        self.wants = None;
        self.closing |= self.open.take().is_some();
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }
}

/// Everything that hangs before the camera.
#[derive(Component)]
struct Shown;

/// The pick, which turns around the keyhole.
#[derive(Component)]
struct Needle;

/// A part of the lock that turns with the blade, as it is at rest.
#[derive(Component)]
struct Tumbler {
    rest: Transform,
    around: Vec3,
}

pub struct PicksPlugin;

impl Plugin for PicksPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Picks>()
            .add_observer(find_tumbler)
            .add_systems(
                PreUpdate,
                work.after(InputSystems)
                    .in_set(BagInputSet)
                    .run_if(resource_exists::<Things>),
            )
            .add_systems(Update, hold)
            .add_systems(
                PostUpdate,
                draw.run_if(resource_exists::<Things>)
                    .run_if(resource_changed::<Picks>)
                    .before(ShowInterface),
            );
    }
}

/// What the player does with the lock in this frame.
#[allow(clippy::too_many_arguments)]
fn work(
    time: Res<Time<Real>>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mouse: Option<Res<AccumulatedMouseMotion>>,
    (console, menu): (Option<Res<ConsoleState>>, Option<Res<SettingsMenuState>>),
    mut picks: ResMut<Picks>,
    (things, mut holders): (Res<Things>, ResMut<Holders>),
    mut input: PlayerInput,
    (mut hear, mut moved): (MessageWriter<Hear>, MessageWriter<PlayerMoved>),
    (mut learns, mut offences): (MessageWriter<Learns>, MessageWriter<Offence>),
    mut notices: MessageWriter<ObjectiveNotice>,
) {
    if picks.entered {
        picks.entered = false;
        keys.release(KeyCode::KeyE);
    }
    let idle = picks.wants.is_none() && picks.open.is_none() && !picks.closing;
    if idle
        || console.is_some_and(|console| console.has_keys())
        || menu.is_some_and(|menu| menu.blocks_gameplay())
    {
        return;
    }
    let picks = &mut *picks;
    if std::mem::take(&mut picks.closing) {
        input.give_back();
        if std::mem::take(&mut picks.enters) {
            // It can still be down from the first time, and then it would not count as pressed.
            keys.release(KeyCode::KeyE);
            keys.press(KeyCode::KeyE);
            picks.entered = true;
        }
    }
    if let Some((reference, level)) = picks.wants.take()
        && let Some(hardness) = Hardness::of(level)
    {
        // silent-ok: a player without a record has no practice.
        let skill = things.fight_skills(PLAYER_BASE);
        let skill = skill.map_or(0.0, |(skills, _)| skills[LOCKPICKING_SKILL]);
        let luck = RandomState::new().build_hasher().finish() >> 48;
        let luck = f32::from(u16::try_from(luck).unwrap_or(0)) / f32::from(u16::MAX);
        let wider = things.with_perks(perk::LOCK_ZONE, 1.0, |question| {
            (question.function == perk::LOCK_LEVEL).then_some(f32::from(level))
        });
        let mut picking = Picking::new(hardness, skill, luck, picks.pick).widened(wider);
        picking.lasts_forever = holders.player.count(SKELETON_KEY) > 0;
        picks.open = Some(Open {
            reference,
            level,
            picking,
            last: Outcome::Rests,
            is_told: false,
            moved: 0.0,
        });
        input.take();
        hear.write(Hear::near(sounds::ENTER));
        return;
    }
    let Some(open) = &mut picks.open else {
        return;
    };
    let leaves = [KeyCode::Escape, KeyCode::Tab];
    if keys.any_just_pressed(leaves) {
        // The settings must not open with the same key.
        for key in leaves {
            keys.clear_just_pressed(key);
        }
        (picks.open, picks.closing) = (None, true);
        return;
    }
    let before = open.picking.angle;
    let across = mouse.map_or(0.0, |mouse| mouse.delta.x);
    open.picking.move_pick(across * TURN);
    open.moved += (open.picking.angle - before).abs();
    if open.moved > 12.0 {
        open.moved = 0.0;
        hear.write(Hear::near(sounds::MOVE));
    }
    let turns = keys.any_pressed([KeyCode::KeyA, KeyCode::KeyD]);
    let outcome = open.picking.pass(time.delta_secs(), turns);
    picks.pick = open.picking.pick;
    if outcome != Outcome::Rests && !std::mem::replace(&mut open.is_told, true) {
        offences.write_batch(things.breaks_in(&holders, open.reference));
    }
    if outcome != open.last {
        let sound = match outcome {
            Outcome::Rests => None,
            Outcome::Turns => Some(sounds::TURN),
            Outcome::Strains => Some(sounds::STOP),
            Outcome::Breaks => Some(sounds::BREAK),
            Outcome::Opens => Some(sounds::OPEN),
        };
        hear.write_batch(sound.map(Hear::near));
        open.last = outcome;
    }
    match outcome {
        Outcome::Breaks => {
            learns.write(Learns::Use(LOCKPICKING_SKILL, FOR_A_PICK));
            holders.player.remove(LOCKPICK, 1);
            let gone = ItemsMoved::between(Some(PLAYER_REFERENCE), None, LOCKPICK, 1);
            moved.write(PlayerMoved(gone));
            if holders.player.count(LOCKPICK) == 0 {
                notices.write(ObjectiveNotice::words(
                    things.word("sOutOfLockpicks").to_owned(),
                ));
                (picks.open, picks.closing) = (None, true);
            }
        }
        Outcome::Opens => {
            holders.unlocked.insert(open.reference);
            learns.write(Learns::Use(LOCKPICKING_SKILL, for_a_lock(open.level)));
            debug!("the player picks the lock of {:08X}", open.reference);
            (picks.open, picks.closing, picks.enters) = (None, true, true);
        }
        Outcome::Rests | Outcome::Turns | Outcome::Strains => {}
    }
}

/// How the pick and the lock turn, seen from the player.
fn needle(angle: f32) -> Quat {
    Quat::from_rotation_z((90.0 - angle).to_radians())
}

/// Turns a part around the keyhole. The axis goes away from the player, as in the models.
fn turned(tumbler: &Tumbler, turned: f32) -> Transform {
    let turn = Quat::from_rotation_y(turned * FRAC_PI_2);
    let around = Transform::from_translation(tumbler.around)
        * Transform::from_rotation(turn)
        * Transform::from_translation(-tumbler.around);
    around * tumbler.rest
}

/// How far the pick shakes while it suffers, in degrees.
fn shaking(seconds: f32) -> f32 {
    (seconds * 71.0).sin() * 1.2 + (seconds * 113.0).sin() * 0.8
}

/// The camera that shows the world.
type Eye = (With<StreamingCamera>, With<Camera3d>);

/// Shows the models while a lock is being picked, and moves them.
#[allow(clippy::too_many_arguments)]
fn hold(
    mut commands: Commands,
    time: Res<Time<Real>>,
    server: Option<Res<AssetServer>>,
    picks: Res<Picks>,
    (cameras, profile): (Query<Entity, Eye>, Option<Res<VisualProfile>>),
    shown: Query<Entity, With<Shown>>,
    mut needles: Query<&mut Transform, (With<Needle>, Without<Tumbler>)>,
    mut tumblers: Query<(&Tumbler, &mut Transform), Without<Needle>>,
) {
    let Some(open) = &picks.open else {
        for entity in &shown {
            commands.entity(entity).despawn();
        }
        return;
    };
    if shown.is_empty() {
        let (Some(server), Ok(camera)) = (server, cameras.single()) else {
            return;
        };
        let units = profile.map_or(LightUnits::Mudcrab, |profile| LightUnits::of(*profile));
        let model = |model| {
            let to_middle = (-KEYHOLE * SIZE).extend(0.0);
            (
                WorldAssetRoot(scene(&server, model)),
                Transform::from_translation(to_middle).with_scale(Vec3::splat(SIZE)),
            )
        };
        commands.spawn((
            Name::new("Lock"),
            Shown,
            Transform::from_xyz(0.0, 0.0, -AWAY),
            Visibility::default(),
            ChildOf(camera),
            children![
                model(LOCK),
                (
                    Needle,
                    Transform::from_rotation(needle(open.picking.angle)),
                    Visibility::default(),
                    children![model(PICK)],
                ),
                // Most locks are in the dark.
                (
                    PointLight {
                        intensity: units.point_intensity(1.0),
                        range: 4.0 * AWAY,
                        ..default()
                    },
                    // It fades as the lamps of the game do. Otherwise it is far too bright so near.
                    bevy::pbr::RetailPointFalloff,
                    Transform::from_xyz(-6.0, 9.0, 16.0),
                ),
            ],
        ));
        return;
    }
    let shakes = match open.last {
        Outcome::Strains => shaking(time.elapsed_secs_wrapped()),
        _ => 0.0,
    };
    for mut place in &mut needles {
        let angle = open.picking.angle + shakes;
        place.set_if_neq(Transform::from_rotation(needle(angle)));
    }
    for (tumbler, mut place) in &mut tumblers {
        let part = open.picking.turned + shakes / 90.0;
        place.set_if_neq(turned(tumbler, part));
    }
}

/// Finds the parts that turn as soon as the model is there.
fn find_tumbler(
    ready: On<WorldInstanceReady>,
    mut commands: Commands,
    shown: Query<(), With<Shown>>,
    parents: Query<&ChildOf>,
    children: Query<&Children>,
    parts: Query<(&Name, &Transform)>,
) {
    if !(parents.iter_ancestors(ready.entity)).any(|above| shown.contains(above)) {
        return;
    }
    for entity in children.iter_descendants(ready.entity) {
        commands.entity(entity).insert(NotShadowCaster);
        let Ok((name, rest)) = parts.get(entity) else {
            continue;
        };
        let around = match name.as_str() {
            // It lies in the lock, which is turned by a half, with its own middle in the keyhole.
            "LockPickLockTumble" => rest.translation,
            "Shiv" => Vec3::new(KEYHOLE.x, 0.0, KEYHOLE.y),
            _ => continue,
        };
        commands.entity(entity).insert(Tumbler {
            rest: *rest,
            around,
        });
    }
}

/// Runs when something about the lock has changed.
fn draw(
    picks: Res<Picks>,
    (things, holders): (Res<Things>, Res<Holders>),
    screen: Option<ResMut<Screen>>,
    mut said: Local<Option<(u8, u32)>>,
) {
    const BAR: &str = "LockpickingMenu_mc.BottomBar_mc";
    let Some(mut screen) = screen else { return };
    let Some(open) = &picks.open else {
        if said.take().is_some() {
            screen.close(LOCKPICKING);
        }
        return;
    };
    let now = (open.level, holders.player.count(LOCKPICK));
    if *said == Some(now) {
        return;
    }
    if said.is_none() {
        let Some(layer) = screen.open(LOCKPICKING, DEPTH) else {
            warn_once!("the words beside a lock are not shown: the game has no {LOCKPICKING}");
            return;
        };
        layer.set_visible("DebugDisplay_mc", false);
        layer.set_visible("LockpickingMenu_mc.DebugDisplay_mc", false);
        for (button, words) in [
            ("RotatePickButton", "Mouse  Pick"),
            ("RotateLockButton", "A/D  Lock"),
            ("ExitButton", "Tab  Exit"),
        ] {
            let button = format!("{BAR}.ButtonRect_mc.{button}");
            layer.set_visible(&format!("{button}.border"), false);
            layer.say(&format!("{button}.textField"), words);
        }
    }
    let Some(layer) = screen.layer_mut(LOCKPICKING) else {
        return;
    };
    // silent-ok: a player without a record has no practice.
    let skill = things.fight_skills(PLAYER_BASE);
    let skill = skill.map_or(0.0, |(skills, _)| skills[LOCKPICKING_SKILL]);
    let level = things.word(super::level_name(open.level));
    for (field, words) in [
        ("LockLevelText", format!("Lock Level: {level}")),
        ("NumLockpicksText", format!("Lockpicks Left: {}", now.1)),
        ("SkillLevelLabel", "Lockpicking".to_owned()),
        ("SkillLevelCurrent", format!("{skill:.0}")),
        ("SkillLevelNext", format!("{:.0}", skill + 1.0)),
    ] {
        layer.say(&format!("{BAR}.InfoRect_mc.{field}"), &words);
    }
    *said = Some(now);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_blade_turns_around_the_keyhole() {
        let tumbler = Tumbler {
            rest: Transform::from_xyz(14.5, -3.0, -8.5),
            around: Vec3::new(14.5, 0.0, 1.5),
        };
        assert_eq!(turned(&tumbler, 0.0).translation, tumbler.rest.translation);
        // What hangs below the keyhole goes to its left, as a clock does.
        let way = turned(&tumbler, 1.0).translation - Vec3::new(4.5, -3.0, 1.5);
        assert!(way.length() < 1e-4, "{way}");
    }

    #[test]
    fn the_pick_goes_from_the_left_to_the_right() {
        let tip = |angle| (needle(angle) * Vec3::Y * 10.0).round();
        assert_eq!(tip(0.0), Vec3::new(-10.0, 0.0, 0.0));
        assert_eq!(tip(90.0), Vec3::new(0.0, 10.0, 0.0));
        assert_eq!(tip(180.0), Vec3::new(10.0, 0.0, 0.0));
    }
}
