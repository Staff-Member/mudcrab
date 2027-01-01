//! Things that lie in the world or in a container, and who has them.
//!
//! E takes a thing that the player looks at, and opens a container. What was taken stays away, and
//! what a container holds stays as it was left, until the game ends: saving comes later.
//!
//! STAND-IN(#563): a taken book cannot be read yet, a locked container stays shut, the bodies of the
//! dead cannot be searched, and nobody minds a theft. Plants are not picked.

mod bag;

pub use bag::BagPlugin;

use crate::{
    config::EngineConfig,
    conversation::ConversationStartSet,
    door_crossing::{DoorTarget, no_door_crossing, ray_hits_door},
    papyrus_host::{ItemsMoved, PLAYER_REFERENCE},
    papyrus_plugin::ScriptDisabled,
    physics::{GROUP_WORLD, PlayerInput},
    sound::Hear,
    swing_doors::SwingTarget,
    world::components::{ExpectedModelBounds, FormId, StreamingCamera},
};
use bevy::prelude::*;
use bevy_rapier3d::prelude::{
    Collider, ColliderDisabled, CollisionGroups, Group, QueryFilter, ReadRapierContext,
};
use color_eyre::eyre::{Result, eyre};
use crossbeam_channel::{Receiver, TryRecvError, bounded};
use inventory_rules::{container::Container, inventory::Inventory, item::Item};
use shared::{leveled::LeveledList, records::ArchivedRecordData};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};
use world_data::tables::WorldTables;

/// How far the player reaches.
const REACH: f32 = 180.0;
/// How far the middle of a thing in reach can be.
const NEAR: f32 = 600.0;
/// What a thing lies on may reach this far into its box.
const SLACK: f32 = 12.0;
/// STAND-IN(#597): nobody has a level yet, so lists give what they give a beginner.
const PLAYER_LEVEL: u16 = 1;
/// The record of the player.
const PLAYER: u32 = 0x7;

/// A thing or a container in its place.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Lies {
    base: u32,
    /// How many of a thing lie there as one.
    count: u32,
    owner: Option<u32>,
    locked: bool,
}

/// All things and containers of the game.
#[derive(Resource, Debug, Default)]
pub struct Things {
    items: HashMap<u32, Item>,
    containers: HashMap<u32, Container>,
    lists: HashMap<u32, LeveledList>,
    /// By their references.
    placed: HashMap<u32, Lies>,
    /// What the player has at the start.
    start: Inventory,
}

#[derive(Resource)]
struct Reading(Receiver<Result<Things>>);

/// Who holds what, apart from containers that nobody opened yet.
#[derive(Resource, Debug, Default)]
pub struct Holders {
    pub player: Inventory,
    /// By the references of the containers.
    containers: HashMap<u32, Inventory>,
    /// The references of things that are no longer where they were.
    taken: HashSet<u32>,
}

/// What the player took or put away, for the scripts.
#[derive(Message, Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerMoved(pub ItemsMoved);

/// What a script gave or took.
#[derive(Message, Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScriptMoved(pub ItemsMoved);

/// What the player can take or open.
#[derive(Component, Debug)]
struct Usable;

/// The usable thing that the player looks at, and what E does with it.
#[derive(Resource, Debug, Default, PartialEq)]
pub struct ThingTarget(Option<Looked>);

#[derive(Debug, Clone, PartialEq)]
struct Looked {
    entity: Entity,
    reference: u32,
    action: &'static str,
    name: String,
}

impl ThingTarget {
    /// The two lines of the prompt.
    pub fn prompt(&self) -> Option<[&str; 2]> {
        let looked = self.0.as_ref()?;
        Some([looked.action, &looked.name])
    }
}

/// Register after the plugins that fill [`DoorTarget`] and [`SwingTarget`].
pub struct ThingsPlugin;

impl Plugin for ThingsPlugin {
    fn build(&self, app: &mut App) {
        let config = app.world().resource::<EngineConfig>();
        if !config.loads_world() {
            return;
        }
        let database = config.assets_dir().join("skyrim_world.db");
        let (answer, reading) = bounded(1);
        let started = std::thread::Builder::new()
            .name("things".into())
            .spawn(move || answer.send(Things::open(&database)));
        if let Err(error) = started {
            warn!("nothing can be taken: {error}");
            return;
        }
        app.insert_resource(Reading(reading))
            .init_resource::<ThingTarget>()
            .init_resource::<Holders>()
            .add_message::<PlayerMoved>()
            .add_message::<ScriptMoved>()
            .add_plugins(BagPlugin)
            .add_systems(
                Update,
                (
                    receive.run_if(resource_exists::<Reading>),
                    (
                        begin.run_if(resource_added::<Things>),
                        follow_scripts,
                        mark,
                        keep_taken_away,
                        look,
                        use_thing
                            .run_if(no_door_crossing)
                            .after(ConversationStartSet),
                    )
                        .chain()
                        .run_if(resource_exists::<Things>),
                )
                    .chain(),
            );
    }
}

fn fields(record: &ArchivedRecordData) -> impl Iterator<Item = (&[u8], &[u8])> {
    let fields = record.subrecords.iter();
    fields.map(|field| (field.tag.as_slice(), field.data.as_slice()))
}

fn number(record: &ArchivedRecordData, tag: &[u8; 4]) -> Option<u32> {
    let (_, data) = fields(record).find(|(found, _)| found == tag)?;
    data.first_chunk().copied().map(u32::from_le_bytes)
}

impl Things {
    fn open(database: &Path) -> Result<Self> {
        Self::read(&*world_data::tables::open(database)?)
    }

    fn read(tables: &WorldTables) -> Result<Self> {
        let mut things = Self::default();
        let records = tables.table("records")?;
        let each = |kind: &str, keep: &mut dyn FnMut(u32, &ArchivedRecordData)| -> Result<()> {
            for row in records.rows_where("record_type", kind)? {
                let id: u32 = row.get("form_id")?;
                match decode(row.get("data")?) {
                    Ok(record) => keep(id, &record),
                    Err(error) => warn!("{kind} {id:08X} is left out: {error}"),
                }
            }
            Ok(())
        };
        for kind in [
            "WEAP", "AMMO", "ARMO", "ALCH", "SCRL", "INGR", "BOOK", "KEYM", "SLGM", "LIGH", "MISC",
            "APPA",
        ] {
            each(kind, &mut |id, record| {
                if let Some(item) = Item::read(kind.as_bytes(), fields(record)) {
                    things.items.insert(id, item);
                }
            })?;
        }
        each("CONT", &mut |id, record| {
            things
                .containers
                .insert(id, Container::read(fields(record)));
        })?;
        let mut globals = HashMap::new();
        each("GLOB", &mut |id, record| {
            globals.extend(number(record, b"FLTV").map(|value| (id, f32::from_bits(value))));
        })?;
        each("LVLI", &mut |id, record| {
            let list = LeveledList::read(fields(record), |id| globals.get(&id).copied());
            things.lists.insert(id, list);
        })?;
        // silent-ok: a world without the record of the player gives nothing.
        if let Some(row) = records.first("form_id", PLAYER)? {
            let player = Container::read(fields(&decode(row.get("data")?)?));
            let lists = |id| things.lists.get(&id).cloned();
            things.start = player.fill(PLAYER, PLAYER_LEVEL, None, lists);
        }
        things.read_places(tables)?;
        Ok(things)
    }

    fn read_places(&mut self, tables: &WorldTables) -> Result<()> {
        // A cell names the owner of all that lies in it.
        let mut owned_cells = HashMap::new();
        let has_owner = |data: &[u8]| data.windows(4).any(|tag| tag == b"XOWN");
        for (id, data) in tables.table("cells")?.read("id, data", |row| {
            Ok((row.get::<u32>(0)?, row.get::<Option<&[u8]>>(1)?))
        })? {
            if let Some(data) = data.filter(|data| has_owner(data))
                && let Some(owner) = number(&decode(data)?, b"XOWN")
            {
                owned_cells.insert(id, owner);
            }
        }
        let details = tables.table("reference_details")?;
        let placed = tables.table("references")?;
        for (id, base, cell, data) in placed.read("id, base_form_id, cell_id, data", |row| {
            Ok((
                row.get::<u32>(0)?,
                row.get::<Option<u32>>(1)?,
                row.get::<Option<u32>>(2)?,
                row.get::<Option<&[u8]>>(3)?,
            ))
        })? {
            let known =
                |base: &u32| self.items.contains_key(base) || self.containers.contains_key(base);
            let Some(base) = base.filter(known) else {
                continue;
            };
            let (mut owner, mut locked) = (None, false);
            if let Some(row) = details.first("reference_id", id)? {
                owner = row.get::<Option<u32>>("owner_id")?;
                locked = row.get::<Option<i64>>("lock_level")?.is_some()
                    || row.get::<Option<i64>>("lock_flags")?.is_some();
            }
            let counts = |data: &&[u8]| data.windows(4).any(|tag| tag == b"XCNT");
            let count = match data.filter(counts) {
                Some(data) => number(&decode(data)?, b"XCNT"),
                None => None,
            };
            let lies = Lies {
                base,
                count: count.map_or(1, |count| count.cast_signed().max(1).unsigned_abs()),
                owner: owner.or_else(|| owned_cells.get(&cell?).copied()),
                locked,
            };
            self.placed.insert(id, lies);
        }
        Ok(())
    }

    fn item(&self, form: u32) -> Option<&Item> {
        self.items.get(&form)
    }

    /// What a container holds when it is opened for the first time.
    fn fill(&self, reference: u32) -> Inventory {
        let Some(lies) = self.placed.get(&reference) else {
            return Inventory::default();
        };
        let Some(container) = self.containers.get(&lies.base) else {
            return Inventory::default();
        };
        let lists = |id| self.lists.get(&id).cloned();
        container.fill(reference, PLAYER_LEVEL, lies.owner, lists)
    }

    /// What E does with a placed thing, and its name.
    fn words(&self, reference: u32) -> Option<(&'static str, String)> {
        let lies = self.placed.get(&reference)?;
        if let Some(container) = self.containers.get(&lies.base) {
            let action = if lies.locked { "Locked" } else { "Search" };
            return Some((action, container.name.clone()));
        }
        let item = self.items.get(&lies.base)?;
        let action = if lies.owner.is_some() {
            "Steal"
        } else {
            "Take"
        };
        let name = match lies.count {
            1 => item.name.clone(),
            count => format!("{} ({count})", item.name),
        };
        // A thing without a name is none that the player should see.
        (!item.name.is_empty()).then_some((action, name))
    }
}

fn decode(data: &[u8]) -> Result<ArchivedRecordData> {
    rkyv::from_bytes::<ArchivedRecordData, rkyv::rancor::Error>(data)
        .map_err(|error| eyre!("{error}"))
}

fn receive(mut commands: Commands, reading: Res<Reading>) {
    let things = match reading.0.try_recv() {
        Err(TryRecvError::Empty) => return,
        Err(TryRecvError::Disconnected) => Err(eyre!("reading them failed")),
        Ok(things) => things,
    };
    commands.remove_resource::<Reading>();
    match things {
        Ok(things) => {
            let (items, containers) = (things.items.len(), things.containers.len());
            let placed = things.placed.len();
            info!("{items} things and {containers} containers are known, {placed} are placed");
            commands.insert_resource(things);
        }
        Err(error) => warn!("nothing can be taken: {error:#}"),
    }
}

/// A new game begins with what the record of the player has.
fn begin(things: Res<Things>, mut holders: ResMut<Holders>) {
    for stack in things.start.stacks() {
        holders.player.add(stack.form, stack.count, None);
    }
}

impl Holders {
    /// What a holder has now. A container is filled the first time.
    fn of(&mut self, things: &Things, holder: u32) -> Option<&mut Inventory> {
        if holder == PLAYER_REFERENCE {
            return Some(&mut self.player);
        }
        let lies = things.placed.get(&holder)?;
        things.containers.get(&lies.base)?;
        let held = self.containers.entry(holder);
        Some(held.or_insert_with(|| things.fill(holder)))
    }
}

/// STAND-IN(#563): what scripts give to or take from people other than the player is only known to
/// the scripts.
fn follow_scripts(
    things: Res<Things>,
    mut holders: ResMut<Holders>,
    mut moved: MessageReader<ScriptMoved>,
) {
    for ScriptMoved(moved) in moved.read() {
        // A script can also name a thing that lies somewhere.
        let lies = things.placed.get(&moved.item);
        let form = lies.map_or(moved.item, |lies| lies.base);
        if let Some(from) = moved.from.and_then(|from| holders.of(&things, from)) {
            from.remove(form, moved.count);
        }
        if let Some(to) = moved.to.and_then(|to| holders.of(&things, to)) {
            to.add(form, moved.count, None);
        }
    }
}

/// Finds the usable ones among the references that came.
fn mark(
    mut commands: Commands,
    things: Res<Things>,
    holders: Res<Holders>,
    fresh: Query<(Entity, &FormId), Added<FormId>>,
    all: Query<(Entity, &FormId)>,
) {
    let mut mark = |(entity, id): (Entity, &FormId)| {
        if holders.taken.contains(&id.0) {
            commands.entity(entity).insert(Taken);
        } else if things.words(id.0).is_some() {
            commands.entity(entity).insert(Usable);
        }
    };
    if things.is_added() {
        all.iter().for_each(&mut mark);
    } else {
        fresh.iter().for_each(&mut mark);
    }
}

/// A thing that is no longer there. Its cell still counts it, so it stays as an entity.
#[derive(Component)]
struct Taken;

/// A model that comes later brings its shapes and shows itself.
fn keep_taken_away(
    mut commands: Commands,
    mut taken: Query<(Entity, &mut Visibility), With<Taken>>,
    children: Query<&Children>,
    solid: Query<(), (With<Collider>, Without<ColliderDisabled>)>,
) {
    for (entity, mut visibility) in &mut taken {
        visibility.set_if_neq(Visibility::Hidden);
        for part in std::iter::once(entity).chain(children.iter_descendants(entity)) {
            if solid.contains(part) {
                commands.entity(part).insert(ColliderDisabled);
            }
        }
    }
}

type UsableFields = (
    Entity,
    &'static FormId,
    &'static GlobalTransform,
    &'static ExpectedModelBounds,
);
type StillThere = (With<Usable>, Without<Taken>, Without<ScriptDisabled>);

/// Finds what the player looks at.
fn look(
    camera: Query<&GlobalTransform, With<StreamingCamera>>,
    usable: Query<UsableFields, StillThere>,
    (door, swing): (Option<Res<DoorTarget>>, Option<Res<SwingTarget>>),
    physics: ReadRapierContext,
    parents: Query<&ChildOf>,
    things: Res<Things>,
    mut target: ResMut<ThingTarget>,
) {
    let looked_at = || {
        // A door comes first.
        if door.is_some_and(|door| door.door().is_some())
            || swing.is_some_and(|swing| swing.door().is_some())
        {
            return None;
        }
        let view = camera.single().ok()?; // silent-ok: without a camera nobody looks.
        let (from, way) = (view.translation(), view.forward().as_vec3());
        let near =
            |place: &GlobalTransform| place.translation().distance_squared(from) < NEAR * NEAR;
        let hits = usable
            .iter()
            .filter(|(_, _, place, _)| near(place))
            .filter_map(|(entity, id, place, bounds)| {
                let distance = ray_hits_door(from, way, place, bounds, REACH)?;
                Some((entity, id.0, distance))
            });
        let (entity, reference, distance) = hits.min_by(|a, b| a.2.total_cmp(&b.2))?;
        let filter = QueryFilter::default().groups(CollisionGroups::new(Group::ALL, GROUP_WORLD));
        let physics = physics.single().ok(); // silent-ok: without solid things nothing hides it.
        let hit = physics.and_then(|physics| physics.cast_ray(from, way, distance, true, filter));
        let own = |hit| hit == entity || parents.iter_ancestors(hit).any(|above| above == entity);
        if hit.is_some_and(|(hit, at)| at < distance - SLACK && !own(hit)) {
            return None;
        }
        let (action, name) = things.words(reference)?;
        Some(Looked {
            entity,
            reference,
            action,
            name,
        })
    };
    let looked_at = looked_at();
    target.set_if_neq(ThingTarget(looked_at));
}

#[allow(clippy::too_many_arguments)]
fn use_thing(
    mut commands: Commands,
    (keyboard, time): (Res<ButtonInput<KeyCode>>, Res<Time<Virtual>>),
    mut input: PlayerInput,
    things: Res<Things>,
    target: Res<ThingTarget>,
    mut holders: ResMut<Holders>,
    mut bag: ResMut<bag::Bag>,
    (mut hear, mut moved): (MessageWriter<Hear>, MessageWriter<PlayerMoved>),
) {
    if time.is_paused() || !keyboard.just_pressed(KeyCode::KeyE) || !input.moves_player() {
        return;
    }
    let Some(looked) = &target.0 else {
        return;
    };
    let Some(lies) = things.placed.get(&looked.reference) else {
        return;
    };
    if let Some(container) = things.containers.get(&lies.base) {
        if lies.locked {
            info!("the container {:08X} is locked", looked.reference);
            return;
        }
        holders.of(&things, looked.reference);
        bag.open(looked.reference, container);
        input.take();
        hear.write_batch(container.opens.map(Hear::near));
        return;
    }
    holders.player.add(lies.base, lies.count, lies.owner);
    holders.taken.insert(looked.reference);
    commands
        .entity(looked.entity)
        .insert((Taken, Visibility::Hidden));
    let sound = things.item(lies.base).and_then(|item| item.taken);
    hear.write_batch(sound.map(Hear::near));
    moved.write(PlayerMoved(ItemsMoved {
        from: None,
        to: Some(PLAYER_REFERENCE),
        item: lies.base,
        count: lies.count,
    }));
    info!("took {} x {:08X}", lies.count, lies.base);
}

#[cfg(test)]
mod tests;
