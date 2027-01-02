//! Commands on placed things: using one, what stands in a trigger, where something is, and lists.

use super::{
    Effect, HostParts, NativeResult, PLAYER_REFERENCE, WorldState, bool_arg, class_for_record,
    form_arg, form_of, int_arg, log_once, native, proxy, runtime_of,
};
use crate::conditions::Fields;
use mlua::{Lua, Table, Value};
use std::collections::BTreeSet;

/// The room that a trigger fills, around its middle. It turns with its reference.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Room {
    /// Half of its size along its own axes, in game units.
    pub half: [f32; 3],
    pub is_ball: bool,
}

impl Room {
    /// Reads `XPRM` of a reference.
    pub fn read(data: &[u8]) -> Option<Self> {
        const KIND: usize = 28;
        let word = |at: usize| Some(*data.get(at..)?.first_chunk::<4>()?);
        let half = [0, 4, 8].map(|at| word(at).map(f32::from_le_bytes));
        let [Some(x), Some(y), Some(z)] = half else {
            return None;
        };
        let kind = u32::from_le_bytes(word(KIND)?);
        let is_real = [x, y, z].iter().all(|side| side.is_finite() && *side > 0.0);
        (is_real && matches!(kind, 1 | 2)).then_some(Self {
            half: [x, y, z],
            is_ball: kind == 2,
        })
    }

    /// Whether a place is inside, or no farther outside than `reach` to the sides and up. The place
    /// is in the axes of the room, in game units.
    pub fn holds(&self, place: [f32; 3], reach: [f32; 2]) -> bool {
        let [x, y, z] = place;
        let [side, up] = reach;
        if self.is_ball {
            let sides = x.hypot(y) - side;
            return sides.max(0.0).hypot((z.abs() - up).max(0.0)) <= self.half[0];
        }
        x.abs() <= self.half[0] + side
            && y.abs() <= self.half[1] + side
            && z.abs() <= self.half[2] + up
    }
}

/// Who owns a reference by its own record: an actor or a faction, and which of them it is.
pub(super) fn owner(fields: &Fields) -> Option<u32> {
    fields.link(b"XOWN")
}

/// What a list holds (`LNAM`), in order.
pub(super) fn list(fields: &Fields) -> Vec<u32> {
    let forms = fields.all(b"LNAM");
    let forms = forms.filter_map(|data| Some(u32::from_le_bytes(*data.first_chunk::<4>()?)));
    forms.collect()
}

/// Pleasant, cloudy, rainy or snowy, from 0 (Creation Kit wiki, GetClassification - Weather).
pub(super) fn weather_kind(fields: &Fields) -> Option<i32> {
    const KINDS: usize = 11;
    let kinds = *fields.find(b"DATA")?.get(KINDS)?;
    (0..4).find(|kind| kinds & (1 << kind) != 0)
}

impl WorldState {
    /// Who came into a trigger and who left it since the last call.
    pub fn stand_in(&mut self, trigger: u32, now: BTreeSet<u32>) -> (Vec<u32>, Vec<u32>) {
        let before = match now.is_empty() {
            true => self.inside.remove(&trigger),
            false => self.inside.insert(trigger, now.clone()),
        };
        // silent-ok: nobody was in it.
        let before = before.unwrap_or_default();
        (
            now.difference(&before).copied().collect(),
            before.difference(&now).copied().collect(),
        )
    }
}

/// A movement whose end a script waits for.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Awaited {
    pub is_over: bool,
    /// How long the thing has had no rules that could move it, or the movement has been over.
    pub seconds: f32,
}

impl WorldState {
    /// Whether the movement is over. Asking for the first time starts the wait.
    fn is_over(&mut self, reference: u32, word: String) -> bool {
        // Others can wait for the same one, so it stays until the next begins.
        self.awaited.entry((reference, word)).or_default().is_over
    }

    /// What was over belongs to the movement before.
    pub(super) fn movement_begins(&mut self, reference: u32) {
        let is_old = |it: &Awaited| it.is_over;
        self.awaited
            .retain(|(of, _), it| *of != reference || !is_old(it));
    }

    /// The reference is not there any more, and nobody stands in it.
    pub fn forget_place(&mut self, reference: u32) {
        self.places.remove(&reference);
        self.inside.remove(&reference);
    }
}

pub(super) fn bind(lua: &Lua, runtime: &Table, parts: &HostParts) -> mlua::Result<()> {
    let state = parts.world.clone();
    let is_over = lua.create_function(move |_, (target, word): (Table, Value)| {
        let word = super::string_arg(Some(&word));
        Ok(state.borrow_mut().is_over(form_of(&target)?, word))
    })?;
    runtime.set("movement_is_over", is_over)?;
    bind_use(lua, runtime, parts)?;
    bind_places(lua, runtime, parts)?;
    bind_lists(lua, runtime, parts)?;
    bind_surroundings(lua, runtime, parts)?;
    bind_sounds(lua, runtime, parts)
}

const OBJECT: &str = "ObjectReference";

fn bind_use(lua: &Lua, runtime: &Table, parts: &HostParts) -> mlua::Result<()> {
    // Creation Kit wiki, Activate - ObjectReference.
    let state = parts.world.clone();
    native(lua, runtime, OBJECT, "Activate", move |_, target, args| {
        let reference = form_of(target)?;
        let Some(activator) = form_arg(args.first()) else {
            return Ok(Value::Boolean(false));
        };
        // STAND-IN(#1321): what the game itself does with a used thing, such as opening it, is left
        // out. Only the scripts of the thing hear of it, in the next frame.
        let only_the_game = bool_arg(args.get(1), false);
        if !only_the_game {
            state.borrow_mut().used.push((reference, activator));
        }
        Ok(Value::Boolean(true))
    })?;
    let state = parts.world.clone();
    native(
        lua,
        runtime,
        OBJECT,
        "BlockActivation",
        move |_, target, args| {
            let reference = form_of(target)?;
            let mut world = state.borrow_mut();
            if bool_arg(args.first(), true) {
                world.blocked.insert(reference);
            } else {
                world.blocked.remove(&reference);
            }
            Ok(Value::Nil)
        },
    )?;
    let state = parts.world.clone();
    native(
        lua,
        runtime,
        OBJECT,
        "IsActivationBlocked",
        move |_, target, _| {
            let reference = form_of(target)?;
            Ok(Value::Boolean(state.borrow().blocked.contains(&reference)))
        },
    )?;
    // The ones that do not wait for the fade do the same here, where nothing fades.
    for (name, same) in [
        ("DisableNoWait", "objectreference::disable"),
        ("EnableNoWait", "objectreference::enable"),
        // STAND-IN(#1321): a deleted thing is only hidden, and a script could show it again.
        ("Delete", "objectreference::disable"),
    ] {
        let natives: Table = runtime.get("natives")?;
        let same: mlua::Function = natives.get(same)?;
        crate::papyrus_runtime::register_native(runtime, OBJECT, name, same)?;
    }
    // Who follows the player is not asked to do favours here at all.
    native(lua, runtime, OBJECT, "SetNoFavorAllowed", |_, _, _| {
        Ok(Value::Nil)
    })
}

fn bind_places(lua: &Lua, runtime: &Table, parts: &HostParts) -> mlua::Result<()> {
    let state = parts.world.clone();
    native(
        lua,
        runtime,
        OBJECT,
        "GetTriggerObjectCount",
        move |_, target, _| {
            let trigger = form_of(target)?;
            let world = state.borrow();
            // silent-ok: nobody stands in it.
            let count = world.inside.get(&trigger).map_or(0, BTreeSet::len);
            Ok(Value::Number(count as f64))
        },
    )?;
    let state = parts.world.clone();
    native(lua, runtime, OBJECT, "Is3DLoaded", move |_, target, _| {
        let reference = form_of(target)?;
        let is_here =
            reference == PLAYER_REFERENCE || state.borrow().places.contains_key(&reference);
        Ok(Value::Boolean(is_here))
    })?;
    let (state, forms) = (parts.world.clone(), parts.forms.clone());
    native(
        lua,
        runtime,
        OBJECT,
        "GetDistance",
        move |_, target, args| {
            let world = state.borrow();
            let place = |reference: u32| {
                if reference == PLAYER_REFERENCE {
                    return world.live.player.map(|player| player.position);
                }
                let here = world.places.get(&reference).copied().flatten();
                here.or_else(|| forms.place(reference))
            };
            let other = form_arg(args.first());
            let both = place(form_of(target)?).zip(other.and_then(place));
            // The game answers with the highest number for what has no distance.
            let distance = both.map_or(f32::MAX, |(one, other)| {
                let square = |at: usize| (one[at] - other[at]).powi(2);
                (square(0) + square(1) + square(2)).sqrt()
            });
            Ok(Value::Number(distance.into()))
        },
    )?;
    let forms = parts.forms.clone();
    native(
        lua,
        runtime,
        OBJECT,
        "GetParentCell",
        move |lua, target, _| named(lua, target, forms.cell(form_of(target)?), "Cell"),
    )?;
    let state = parts.world.clone();
    let forms = parts.forms.clone();
    // A cell is attached while something in it is there.
    native(lua, runtime, "Cell", "IsAttached", move |_, target, _| {
        let cell = form_of(target)?;
        let world = state.borrow();
        let is_here = |reference: &u32| forms.cell(*reference) == Some(cell);
        Ok(Value::Boolean(world.places.keys().any(is_here)))
    })?;
    for (name, kind) in [("GetActorOwner", "NPC_"), ("GetFactionOwner", "FACT")] {
        let forms = parts.forms.clone();
        native(lua, runtime, OBJECT, name, move |lua, target, _| {
            let owner = forms.owner(form_of(target)?);
            let owner = owner.filter(|owner| forms.record_type(*owner).as_deref() == Some(kind));
            named(lua, target, owner, class_for_record(kind))
        })?;
    }
    let (state, forms) = (parts.world.clone(), parts.forms.clone());
    native(lua, runtime, "Actor", "HasPerk", move |_, target, args| {
        let actor = form_of(target)?;
        let has = form_arg(args.first()).is_some_and(|perk| {
            let taken = actor == PLAYER_REFERENCE && state.borrow().perks.contains(perk);
            taken || forms.has_perk(actor, perk)
        });
        Ok(Value::Boolean(has))
    })?;
    let forms = parts.forms.clone();
    native(
        lua,
        runtime,
        OBJECT,
        "GetEditorLocation",
        move |lua, target, _| {
            let location = forms.placed_location(form_of(target)?);
            named(lua, target, location, "Location")
        },
    )?;
    let forms = parts.forms.clone();
    native(lua, runtime, "Actor", "GetRace", move |lua, target, _| {
        named(lua, target, forms.race(form_of(target)?), "Race")
    })
}

/// The weather, the links between things and where somebody is.
fn bind_surroundings(lua: &Lua, runtime: &Table, parts: &HostParts) -> mlua::Result<()> {
    let state = parts.world.clone();
    native(
        lua,
        runtime,
        "Weather",
        "GetCurrentWeather",
        move |lua, target, _| named(lua, target, state.borrow().live.weather, "Weather"),
    )?;
    let forms = parts.forms.clone();
    native(
        lua,
        runtime,
        "Weather",
        "GetClassification",
        move |_, target, _| {
            // The game answers with -1 for a weather without a kind.
            let kind = forms.weather_kind(form_of(target)?).unwrap_or(-1);
            Ok(Value::Number(kind.into()))
        },
    )?;
    let forms = parts.forms.clone();
    native(
        lua,
        runtime,
        OBJECT,
        "GetNthLinkedRef",
        move |lua, target, args| {
            let steps = int_arg(args.first()).unwrap_or(0); // silent-ok: no steps lead to the thing itself.
            let mut at = Some(form_of(target)?);
            let mut seen = BTreeSet::new();
            for _ in 0..steps {
                at = at
                    .filter(|at| seen.insert(*at))
                    .and_then(|at| forms.linked_ref(at, None));
                if at.is_none() {
                    break;
                }
            }
            let class = at.map_or(OBJECT, |at| super::reference_class(&*forms, at));
            named(lua, target, at, class)
        },
    )?;
    let (state, forms) = (parts.world.clone(), parts.forms.clone());
    native(
        lua,
        runtime,
        OBJECT,
        "GetCurrentLocation",
        move |lua, target, _| {
            let reference = form_of(target)?;
            // STAND-IN(#1321): somebody who travels counts as where they were placed.
            let location = match reference {
                PLAYER_REFERENCE => state.borrow().last_location.flatten(),
                _ => forms.placed_location(reference),
            };
            named(lua, target, location, "Location")
        },
    )
}

fn bind_lists(lua: &Lua, runtime: &Table, parts: &HostParts) -> mlua::Result<()> {
    let forms = parts.forms.clone();
    native(lua, runtime, "FormList", "GetSize", move |_, target, _| {
        Ok(Value::Number(forms.list(form_of(target)?).len() as f64))
    })?;
    let forms = parts.forms.clone();
    native(
        lua,
        runtime,
        "FormList",
        "GetAt",
        move |lua, target, args| {
            let list = forms.list(form_of(target)?);
            let at = int_arg(args.first()).and_then(|at| usize::try_from(at).ok()); // silent-ok: nothing is before the first.
            let form = at.and_then(|at| list.get(at).copied());
            let kind = form.and_then(|form| forms.record_type(form));
            // silent-ok: nothing is there, and then the class does not matter.
            named(
                lua,
                target,
                form,
                class_for_record(&kind.unwrap_or_default()),
            )
        },
    )?;
    let forms = parts.forms.clone();
    native(
        lua,
        runtime,
        "FormList",
        "HasForm",
        move |_, target, args| {
            let wanted = form_arg(args.first());
            let list = forms.list(form_of(target)?);
            Ok(Value::Boolean(
                wanted.is_some_and(|form| list.contains(&form)),
            ))
        },
    )
}

fn bind_sounds(lua: &Lua, runtime: &Table, parts: &HostParts) -> mlua::Result<()> {
    let state = parts.world.clone();
    native(lua, runtime, "Sound", "Play", move |_, target, args| {
        let sound = form_of(target)?;
        if let Some(at) = form_arg(args.first()) {
            let effect = Effect::Sound { sound, at };
            state.borrow_mut().effects.push(effect);
        }
        log_once(
            &runtime_of(target)?,
            "host::Play",
            "Sound.Play gives no number to stop the sound with",
        );
        // 0 is what the game answers for a sound that does not play.
        Ok(Value::Number(0.0))
    })?;
    native(lua, runtime, "Sound", "StopInstance", |_, _, _| {
        Ok(Value::Nil)
    })
}

/// A form as a script sees it, or nothing.
fn named(lua: &Lua, target: &Table, form: Option<u32>, class: &str) -> NativeResult {
    match form {
        Some(form) => proxy(lua, &runtime_of(target)?, form, class),
        None => Ok(Value::Nil),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_room_is_a_box_or_a_ball() {
        let mut data = [60.0f32, 20.0, 50.0].map(f32::to_le_bytes).concat();
        data.extend([0; 16]);
        data.extend(1u32.to_le_bytes());
        let room = Room::read(&data).unwrap();
        assert!(room.holds([59.0, 0.0, 0.0], [0.0; 2]));
        assert!(!room.holds([0.0, 30.0, 0.0], [0.0; 2]));
        assert!(room.holds([0.0, 30.0, 100.0], [15.0, 60.0]));
        data[28] = 2;
        let ball = Room::read(&data).unwrap();
        assert!(ball.holds([0.0, 59.0, 0.0], [0.0; 2]));
        assert!(!ball.holds([50.0, 50.0, 0.0], [0.0; 2]));
        // Others are the doors between rooms.
        data[28] = 3;
        assert_eq!(Room::read(&data), None);
        assert_eq!(Room::read(&data[..20]), None);
    }

    #[test]
    fn a_script_waits_until_its_movement_is_over() {
        let mut world = WorldState::default();
        assert!(!world.is_over(1, "done".into()));
        assert!(!world.is_over(1, "done".into()));
        world.awaited.values_mut().for_each(|it| it.is_over = true);
        // Everybody who waits hears it.
        assert!(world.is_over(1, "done".into()));
        assert!(world.is_over(1, "done".into()));
        world.movement_begins(1);
        // The next movement is waited for anew.
        assert!(!world.is_over(1, "done".into()));
    }

    #[test]
    fn a_trigger_tells_who_came_and_who_left() {
        let mut world = WorldState::default();
        assert_eq!(world.stand_in(1, [7, 8].into()), (vec![7, 8], vec![]));
        assert_eq!(world.stand_in(1, [8, 9].into()), (vec![9], vec![7]));
        assert_eq!(world.stand_in(1, [].into()), (vec![], vec![8, 9]));
        assert!(world.inside.is_empty());
    }
}
