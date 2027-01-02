//! Sneaking: the player crouches, and whoever does not notice them is struck harder.
//!
//! STAND-IN(#1321): the skill does not grow yet.

use super::{ArmRules, Fighter, Standing, watch::Around};
use crate::{
    actor_behavior::{Behaving, OwnArms},
    actors::Actor,
    objectives::ObjectiveNotice,
    physics::{CursorCapture, MoveMode, PlayerBody, Speeds, SprintLatch, Swimming, WalkState},
    things::{Holders, Things},
    vitals::PLAYER_BASE,
};
use bevy::{ecs::system::SystemParam, prelude::*};
use combat_rules::hit::Harm;
use combat_rules::notice::{Sought, notice, players_sneak, range};

/// Seconds between two looks at who notices the player.
const LOOK: f32 = 0.25;
/// The place of sneaking among the skills.
pub(super) const SNEAK: usize = 9;

/// What the animations say about the player's body.
#[derive(Resource, Debug, Default, PartialEq)]
pub struct PlayerPosture {
    speeds: Option<Speeds>,
    eyes: f32,
}

impl PlayerPosture {
    /// The speeds of what the player does. `None` for the usual ones of the race.
    pub fn speeds(&self) -> Option<Speeds> {
        self.speeds
    }

    /// How far the eyes are above where they rest.
    pub fn eyes(&self) -> f32 {
        self.eyes
    }

    pub fn bend(&mut self, eyes: f32) {
        self.eyes = eyes;
    }
}

/// Whether the player sneaks, and how well they are hidden.
#[derive(Resource, Debug, Default, PartialEq)]
pub struct Sneaking {
    pub is_on: bool,
    /// How clearly somebody notices the player. Above zero they are seen.
    notice: f32,
    /// Somebody fights the player.
    is_hunted: bool,
}

impl Sneaking {
    /// How far the eye of the display is open, and the setting with the word below it. `None`
    /// while the player stands upright.
    ///
    /// STAND-IN(#1321): from which value on the eye begins to open is unverified.
    pub fn shown(&self) -> Option<(f32, &'static str)> {
        const BEGINS: f32 = -15.0;
        self.is_on.then(|| match self.notice {
            clear if clear > 0.0 && self.is_hunted => (1.0, "sSneakDanger"),
            clear if clear > 0.0 => (1.0, "sSneakDetected"),
            _ if self.is_hunted => (1.0 - self.notice.max(BEGINS) / BEGINS, "sSneakCaution"),
            _ => (1.0 - self.notice.max(BEGINS) / BEGINS, "sSneakHidden"),
        })
    }
}

/// What others can notice of the player, wherever they stand.
pub(super) fn what_shows(
    around: &Around,
    (things, holders): (&Things, &Holders),
    walk: &WalkState,
    sneaks: bool,
) -> Sought {
    let settings = things.fight_settings();
    let is_outside = around.is_outside();
    let speed = walk.speed();
    let worn = holders.worn.forms().map(|form| things.weight_of(form));
    let skill = || {
        let skills = things.fight_skills(PLAYER_BASE);
        // silent-ok: a player without a record has no practice.
        players_sneak(skills.map_or(0.0, |(skills, _)| skills[SNEAK]), settings)
    };
    Sought {
        is_outside,
        light: around.light(is_outside),
        is_moving: speed > 1.0,
        // Halfway between walking and running.
        is_running: speed > 200.0,
        weight: worn.sum(),
        sneaks: sneaks.then(skill),
        ..default()
    }
}

/// How clearly the one at `place` notices the player at `at`, of whom `shows` can be noticed.
pub(super) fn notices(
    around: &Around,
    things: &Things,
    (place, base, in_fight): (&GlobalTransform, u32, bool),
    (player, at): (Entity, Vec3),
    shows: &Sought,
) -> f32 {
    /// The height of the eyes, where the model of somebody does not say it.
    const EYES: f32 = 110.0;
    let way = at - place.translation();
    let eyes = place.translation() + Vec3::Y * EYES;
    let sought = Sought {
        distance: way.length(),
        angle: place.forward().angle_between(way).to_degrees(),
        is_clear: around.is_clear(eyes, at, player),
        ..*shows
    };
    // silent-ok: animals without skills see as well as anybody without practice.
    let perception = things
        .fight_skills(base)
        .map_or(15.0, |(skills, _)| skills[SNEAK]);
    notice(perception, in_fight, &sought, things.fight_settings())
}

/// What a blow needs to know about whoever it meets, and the message about one from hiding.
#[derive(SystemParam)]
pub(super) struct Ambush<'w, 's> {
    around: Around<'w, 's>,
    holders: Res<'w, Holders>,
    sneaking: Res<'w, Sneaking>,
    players:
        Query<'w, 's, (Entity, &'static GlobalTransform, &'static WalkState), With<PlayerBody>>,
    fighters: Query<'w, 's, (), With<Fighter>>,
    messages: MessageWriter<'w, ObjectiveNotice>,
}

impl Ambush<'_, '_> {
    /// Whether somebody with this record does not notice the player.
    pub(super) fn surprises(
        &self,
        things: &Things,
        (who, place, base): (Entity, &GlobalTransform, u32),
    ) -> bool {
        let Ok((player, at, walk)) = self.players.single() else {
            return false;
        };
        let shows = what_shows(
            &self.around,
            (things, &self.holders),
            walk,
            self.sneaking.is_on,
        );
        let who = (place, base, self.fighters.contains(who));
        notices(
            &self.around,
            things,
            who,
            (player, at.translation()),
            &shows,
        ) <= 0.0
    }

    pub(super) fn tell(&mut self, things: &Things, harm: &Harm) {
        if let Some(times) = harm.sneak {
            let [before, after] = ["sSuccessfulSneakAttackMain", "sSuccessfulSneakAttackEnd"]
                .map(|it| things.word(it).trim());
            let words = format!("{before} {times:.1}{after}");
            self.messages.write(ObjectiveNotice::words(words));
        }
    }
}

/// Ctrl crouches and stands up. A sprint stands up too.
pub(super) fn crouch(
    time: Res<Time<Virtual>>,
    keys: Res<ButtonInput<KeyCode>>,
    (capture, mode): (Res<CursorCapture>, Res<MoveMode>),
    sprint: Option<Res<SprintLatch>>,
    mut sneaking: ResMut<Sneaking>,
    mut arms: ArmRules,
) {
    if time.is_paused() || *capture != CursorCapture::Captured || *mode != MoveMode::Walk {
        return;
    }
    let pressed = keys.any_just_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]);
    let sprints = sneaking.is_on && sprint.is_some_and(|sprint| sprint.0);
    if !pressed && !sprints {
        return;
    }
    sneaking.is_on = !sneaking.is_on;
    for mut arms in &mut arms {
        arms.set("iIsInSneak", f32::from(u8::from(sneaking.is_on)));
        arms.set("IsSneaking", f32::from(u8::from(sneaking.is_on)));
        arms.send(if sneaking.is_on {
            "SneakStart"
        } else {
            "SneakStop"
        });
    }
}

/// The state whose speeds count. The rules of the first person have no number for sneaking, and
/// strikes, blocks and drawn bows have speeds of their own.
fn state_of(state: Option<&str>, sneaks: bool) -> Option<&str> {
    const PLAIN: [&str; 5] = ["NPCDefault", "NPC1HM", "NPC2HM", "NPCBow", "NPCMagic"];
    let is_plain = state.is_none_or(|state| PLAIN.contains(&state));
    if sneaks && is_plain {
        Some("NPCSneaking")
    } else {
        state
    }
}

/// The speeds of the player are those of what the animations do: sneaking, striking, blocking or
/// drawing a bow.
pub(super) fn pace(
    arms: Query<&Behaving, With<OwnArms>>,
    (things, sneaking, swimming): (Res<Things>, Res<Sneaking>, Option<Res<Swimming>>),
    mut posture: ResMut<PlayerPosture>,
) {
    // silent-ok: until the animations are read the player goes as usual.
    let state = arms.single().ok().and_then(|arms| arms.state());
    let swims = swimming.is_some_and(|swimming| swimming.is_on());
    let state = match swims {
        true => Some("NPCSwimming"),
        false => state_of(state, sneaking.is_on),
    };
    let speeds = state.and_then(|state| things.speeds_of(state));
    if posture.speeds != speeds {
        debug!("the player moves as in {state:?}");
        posture.speeds = speeds;
    }
}

/// Finds who notices the player best, while they sneak.
pub(super) fn look_out(
    (time, things, holders): (Res<Time>, Res<Things>, Res<Holders>),
    around: Around,
    players: Query<(Entity, &GlobalTransform, &WalkState), With<PlayerBody>>,
    others: Query<(&Actor, &GlobalTransform, Has<Fighter>), Standing>,
    mut sneaking: ResMut<Sneaking>,
    mut waits: Local<f32>,
) {
    *waits -= time.delta_secs();
    let (true, true, Ok((player, at, walk))) = (sneaking.is_on, *waits <= 0.0, players.single())
    else {
        return;
    };
    *waits = LOOK;
    let shows = what_shows(&around, (&things, &holders), walk, true);
    let farthest = range(shows.is_outside, things.fight_settings());
    let at = at.translation();
    let near = others
        .iter()
        .filter(|(_, place, _)| place.translation().distance(at) < farthest);
    let (mut most, mut is_hunted) = (f32::NEG_INFINITY, false);
    for (actor, place, fights) in near {
        let who = (place, actor.base_form_id, fights);
        most = most.max(notices(&around, &things, who, (player, at), &shows));
        is_hunted |= fights;
    }
    sneaking.set_if_neq(Sneaking {
        is_on: true,
        notice: most,
        is_hunted,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sneaking_is_slow_unless_something_else_is() {
        assert_eq!(state_of(Some("NPC1HM"), false), Some("NPC1HM"));
        assert_eq!(state_of(Some("NPC1HM"), true), Some("NPCSneaking"));
        assert_eq!(state_of(None, true), Some("NPCSneaking"));
        assert_eq!(state_of(Some("NPCBowDrawn"), true), Some("NPCBowDrawn"));
    }

    #[test]
    fn the_eye_opens_with_the_notice() {
        let eye = |notice, is_hunted| {
            let sneaking = Sneaking {
                is_on: true,
                notice,
                is_hunted,
            };
            sneaking.shown().unwrap()
        };
        assert_eq!(Sneaking::default().shown(), None);
        assert_eq!(eye(f32::NEG_INFINITY, false), (0.0, "sSneakHidden"));
        assert_eq!(eye(-7.5, false), (0.5, "sSneakHidden"));
        assert_eq!(eye(-7.5, true), (0.5, "sSneakCaution"));
        assert_eq!(eye(2.0, false), (1.0, "sSneakDetected"));
        assert_eq!(eye(2.0, true), (1.0, "sSneakDanger"));
    }
}
