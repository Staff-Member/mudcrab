//! Footsteps, and what else an animation lets be heard.
//!
//! The clips of the game say when a foot comes down. What that sounds like follows from the shoe
//! (`ARMA` to `FSTS`), the gait, and the ground (`IPDS`).
//!
//! STAND-IN(#891): the converted data does not hold what objects are made of. Floors of buildings
//! are wood and all else but land is stone. The player has no body whose clips could tell a step, so
//! they step by the way they go.

use super::{Hear, ambience::Library};
use crate::{
    actor_behavior::Behaving,
    actor_drive::{ActorGait, Gait},
    actors::{Actor, ActorOutfit},
    capture_frame::absolute_creation_position,
    config::EngineConfig,
    physics::{GROUP_WORLD, MoveMode, MovementTuning, PlayerBody, WalkState},
    streaming::{ActiveSpace, RenderOrigin, TerrainCollider},
    world::components::StreamingCamera,
};
use bevy::{ecs::system::SystemParam, prelude::*};
use bevy_rapier3d::prelude::{CollisionGroups, Group, QueryFilter, ReadRapierContext};
use color_eyre::eyre::Result;
use game_files::plugin::{Record, fields};
use std::collections::HashMap;

/// Nobody hears a step from farther away.
const FAR: f32 = 4000.0;
/// The biped slot of the feet.
const FEET: u32 = 1 << 7;
/// The race that all people share.
const PEOPLE: u32 = 0x19;
const BARE: &str = "fstbarefootfootstepset";
const SHOES: &str = "defaultfootstepset";
/// How far the player goes with each step, at a walk and faster.
const STRIDE: (f32, f32) = (62.0, 118.0);

/// How an actor goes, in the order of the lists of a set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    Walk,
    Run,
}

/// What the records say about steps.
#[derive(Debug, Default)]
pub(super) struct Steps {
    /// Of every set its steps by the way one goes: the word in the clip, and the impacts.
    sets: HashMap<u32, [Vec<u32>; 5]>,
    steps: HashMap<u32, (String, u32)>,
    impacts: HashMap<u32, HashMap<u32, u32>>,
    /// The sounds of an impact, the second for the player alone.
    sounds: HashMap<u32, [Option<u32>; 2]>,
    /// The set of a piece of clothing, and of a race that wears none.
    shoes: HashMap<u32, u32>,
    races: HashMap<u32, u32>,
    /// Records by their names in lowercase.
    names: HashMap<String, u32>,
}

impl Steps {
    pub const KINDS: [[u8; 4]; 6] = [*b"FSTS", *b"FSTP", *b"IPDS", *b"IPCT", *b"ARMA", *b"MATT"];

    pub fn read(&mut self, id: u32, record: &Record<'_>) -> Result<()> {
        let word = |data: &[u8], at: usize| {
            let bytes = data.get(at..)?.first_chunk()?;
            Some(u32::from_le_bytes(*bytes))
        };
        let text = |data: &[u8]| {
            let data = data.strip_suffix(&[0]).unwrap_or(data);
            String::from_utf8_lossy(data).to_lowercase()
        };
        let body = record.body()?;
        let (mut counts, mut race, mut set) = ([0; 5], None, None);
        let (mut links, mut tag) = (Vec::new(), String::new());
        let mut sounds = [None; 2];
        let mut impacts = HashMap::new();
        for field in fields(&body) {
            let (kind, data) = field?;
            let link = |at| {
                word(data, at)
                    .filter(|id| *id != 0)
                    .map(|id| record.form(id))
            };
            match (&record.kind, &kind) {
                (b"FSTS" | b"MATT", b"EDID") => {
                    self.names.insert(text(data), id);
                }
                (b"FSTS", b"XCNT") => {
                    counts = [0, 1, 2, 3, 4].map(|at| word(data, at * 4).unwrap_or(0));
                }
                (b"FSTS", b"DATA") => {
                    links = (0..data.len() / 4).filter_map(|at| link(at * 4)).collect();
                }
                (b"FSTP", b"DATA") => links.extend(link(0)),
                (b"FSTP", b"ANAM") => tag = text(data),
                (b"IPDS", b"PNAM") => impacts.extend(link(0).zip(link(4))),
                (b"IPCT", b"SNAM") => sounds[0] = link(0),
                (b"IPCT", b"NAM1") => sounds[1] = link(0),
                (b"ARMA", b"RNAM") => race = link(0),
                (b"ARMA", b"SNDD") => set = link(0),
                _ => {}
            }
        }
        match &record.kind {
            b"FSTS" => {
                // The counts go from walking to swimming, the steps the other way around.
                let mut links = links.into_iter();
                let mut lists: [Vec<u32>; 5] = Default::default();
                for (list, count) in lists.iter_mut().zip(counts).rev() {
                    list.extend(links.by_ref().take(count as usize));
                }
                self.sets.insert(id, lists);
            }
            b"FSTP" => {
                self.steps
                    .extend(links.first().map(|impacts| (id, (tag, *impacts))));
            }
            b"IPDS" => {
                self.impacts.insert(id, impacts);
            }
            b"IPCT" => {
                self.sounds.insert(id, sounds);
            }
            b"ARMA" => {
                if let Some(set) = set {
                    self.shoes.insert(id, set);
                    if let Some(race) = race.filter(|race| *race != PEOPLE) {
                        self.races.entry(race).or_insert(set);
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// The set of somebody: of their shoes, of their kind, or of bare feet.
    fn set_of(&self, race: u32, outfit: Option<&ActorOutfit>) -> Option<u32> {
        let worn = outfit.into_iter().flat_map(|outfit| outfit.worn());
        let mut shoes = worn.filter(|part| part.biped_mask & FEET != 0);
        shoes
            .find_map(|part| self.shoes.get(&part.armature_id))
            .or_else(|| self.races.get(&race))
            .or_else(|| self.names.get(BARE))
            .copied()
    }

    /// The sounds of a step on a ground.
    fn sounds(&self, set: u32, way: Way, tag: &str, ground: u32) -> Option<[Option<u32>; 2]> {
        let list = &self.sets.get(&set)?[way as usize];
        let mut steps = list.iter().filter_map(|step| self.steps.get(step));
        let (_, impacts) = steps.find(|(known, _)| known.eq_ignore_ascii_case(tag))?;
        let impacts = self.impacts.get(impacts)?;
        let impact = impacts.get(&ground)?;
        self.sounds.get(impact).copied()
    }
}

/// Tells what is under somebody.
#[derive(SystemParam)]
pub(super) struct Ground<'w, 's> {
    physics: ReadRapierContext<'w, 's>,
    land: Query<'w, 's, (), With<TerrainCollider>>,
    space: Option<Res<'w, ActiveSpace>>,
    origin: Option<Res<'w, RenderOrigin>>,
    config: Option<Res<'w, EngineConfig>>,
}

impl Ground<'_, '_> {
    /// The material (`MATT`) below the feet.
    fn under(&self, library: &Library, feet: Vec3) -> Option<u32> {
        let filter = QueryFilter::default().groups(CollisionGroups::new(Group::ALL, GROUP_WORLD));
        // silent-ok: a world that starts or ends has no solid things, and no steps.
        let hit = self.physics.single().ok().and_then(|physics| {
            physics.cast_ray(feet + Vec3::Y * 40.0, Vec3::NEG_Y, 120.0, true, filter)
        });
        let space = self.space.as_deref();
        let inside = space.is_some_and(|space| space.interior_cell().is_some());
        let name = match hit {
            Some((ground, _)) if self.land.contains(ground) => {
                if let (Some(space), Some(origin), Some(config)) =
                    (space, &self.origin, &self.config)
                {
                    let world = space.exterior_worldspace(config.worldspace_id());
                    let at = absolute_creation_position(feet, origin.0);
                    if let Some(material) = library.land.material(world, at) {
                        return Some(material);
                    }
                }
                "materialdirt"
            }
            _ if inside => "materialwood",
            _ => "materialstone",
        };
        library.steps.names.get(name).copied()
    }
}

type Heard = (
    &'static Behaving,
    &'static Actor,
    Option<&'static ActorOutfit>,
    Option<&'static ActorGait>,
    &'static GlobalTransform,
);

/// Lets the moments of the actors' clips be heard.
pub(super) fn listen_to_actors(
    library: Res<Library>,
    ground: Ground,
    ears: Query<&GlobalTransform, With<StreamingCamera>>,
    // The steps of the player are heard on their own.
    actors: Query<Heard, Without<crate::held::body::OwnBody>>,
    mut hear: MessageWriter<Hear>,
) {
    let Ok(ears) = ears.single().map(GlobalTransform::translation) else {
        return;
    };
    for (behaving, actor, outfit, gait, place) in &actors {
        if behaving.moments().is_empty() {
            continue;
        }
        let at = place.translation();
        if at.distance_squared(ears) > FAR * FAR {
            continue;
        }
        let way = match gait {
            Some(ActorGait(Gait::Run)) => Way::Run,
            _ => Way::Walk,
        };
        for moment in behaving.moments() {
            let sound = if let Some(name) = strip(moment, "SoundPlay.") {
                library.sounds.named(name)
            } else {
                let set = library.steps.set_of(actor.race_id, outfit);
                set.and_then(|set| {
                    let ground = ground.under(&library, at)?;
                    library.steps.sounds(set, way, moment, ground)?[0]
                })
            };
            if let Some(sound) = sound {
                hear.write(Hear {
                    sound,
                    at: Some(at),
                    loudness: 1.0,
                });
            }
        }
    }
}

fn strip<'a>(text: &'a str, start: &str) -> Option<&'a str> {
    let (head, rest) = text.split_at_checked(start.len())?;
    head.eq_ignore_ascii_case(start).then_some(rest)
}

/// How far the player went since the last step.
#[derive(Debug, Default)]
pub(super) struct Going {
    before: Option<Vec3>,
    way: f32,
    left: bool,
    aloft: bool,
}

/// Lets the player's own steps be heard.
pub(super) fn listen_to_player(
    library: Res<Library>,
    ground: Ground,
    mode: Option<Res<MoveMode>>,
    tuning: Option<Res<MovementTuning>>,
    player: Query<(&Transform, &WalkState), With<PlayerBody>>,
    mut going: Local<Going>,
    mut hear: MessageWriter<Hear>,
) {
    let (Some(mode), Some(tuning), Ok((place, walk))) = (mode, tuning, player.single()) else {
        return;
    };
    let at = place.translation;
    let before = going.before.replace(at);
    if *mode != MoveMode::Walk {
        *going = Going::default();
        return;
    }
    let Some(before) = before else {
        return;
    };
    let speed = walk.horizontal_velocity.length();
    let runs = tuning.is_run(speed);
    let tag = if walk.airborne != going.aloft {
        going.aloft = walk.airborne;
        if walk.airborne && !walk.jump_active() {
            return;
        }
        if walk.airborne { "JumpUp" } else { "JumpDown" }
    } else if walk.airborne {
        return;
    } else {
        let gone = (at - before) * Vec3::new(1.0, 0.0, 1.0);
        going.way += gone.length();
        // Somebody who stands still starts with a whole step, and a door is no step.
        if speed < 5.0 || gone.length() > 200.0 {
            going.way = 0.0;
        }
        let stride = if runs { STRIDE.1 } else { STRIDE.0 };
        if going.way < stride {
            return;
        }
        going.way -= stride;
        going.left = !going.left;
        if going.left { "FootLeft" } else { "FootRight" }
    };
    let Some(ground) = ground.under(&library, at - Vec3::Y * 60.0) else {
        return;
    };
    let way = if runs { Way::Run } else { Way::Walk };
    let steps = &library.steps;
    let set = steps.names.get(SHOES);
    let sounds = set.and_then(|set| steps.sounds(*set, way, tag, ground));
    if let Some([all, own]) = sounds
        && let Some(sound) = own.or(all)
    {
        hear.write(Hear {
            sound,
            at: None,
            loudness: 1.0,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::actor_outfits::OutfitPart;

    fn steps() -> Steps {
        let mut steps = Steps::default();
        for (name, id) in [
            (BARE, 1),
            (SHOES, 2),
            ("materialdirt", 30),
            ("materialstone", 31),
        ] {
            steps.names.insert(name.to_owned(), id);
        }
        steps
            .sets
            .insert(1, [vec![10], vec![11], vec![], vec![], vec![]]);
        steps.steps.insert(10, ("footleft".to_owned(), 20));
        steps.steps.insert(11, ("footleft".to_owned(), 21));
        steps
            .impacts
            .insert(20, HashMap::from([(30, 40), (31, 41)]));
        steps.impacts.insert(21, HashMap::from([(30, 42)]));
        steps.sounds.insert(40, [Some(50), Some(51)]);
        steps.sounds.insert(41, [Some(52), None]);
        steps.sounds.insert(42, [Some(53), None]);
        steps
    }

    #[test]
    fn a_step_sounds_by_its_ground_and_way() {
        let steps = steps();
        let sound = |way, tag, ground| steps.sounds(1, way, tag, ground);
        assert_eq!(sound(Way::Walk, "FootLeft", 30), Some([Some(50), Some(51)]));
        assert_eq!(sound(Way::Walk, "FootLeft", 31), Some([Some(52), None]));
        assert_eq!(sound(Way::Run, "FootLeft", 30), Some([Some(53), None]));
        assert_eq!(sound(Way::Run, "FootLeft", 31), None);
        assert_eq!(sound(Way::Walk, "FootRight", 30), None);
    }

    #[test]
    fn shoes_come_before_the_race_and_bare_feet() {
        let mut steps = steps();
        steps.shoes.insert(7, 70);
        steps.races.insert(8, 80);
        let wears = |mask| {
            let part = OutfitPart {
                armo_id: 6,
                armature_id: 7,
                biped_mask: mask,
                armature_race_id: None,
                scene: String::new(),
            };
            ActorOutfit::new(vec![part], Vec::new())
        };
        assert_eq!(steps.set_of(8, Some(&wears(FEET))), Some(70));
        assert_eq!(steps.set_of(8, Some(&wears(4))), Some(80));
        assert_eq!(steps.set_of(9, None), Some(1));
    }

    #[test]
    fn a_sound_is_named_in_a_moment() {
        assert_eq!(
            strip("SoundPlay.NPCWolfBark", "SoundPlay."),
            Some("NPCWolfBark")
        );
        assert_eq!(strip("FootLeft", "SoundPlay."), None);
    }
}
