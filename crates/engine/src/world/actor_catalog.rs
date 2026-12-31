//! Read-only view over the converter's actor model catalog (db-schema.md §18).
//!
//! `actor_models` holds one row per referenced `NPC_` base; `actor_model_parts` holds one row per
//! biped slot the race skin resolves. Both tables are optional: a database converted before them,
//! or one with a table of another shape, gives an empty catalog and the engine keeps spawning
//! references exactly as before.
//!
//! The catalog also owns the converted-assets root (the world database's directory), because the
//! composed body is an asset file rather than a database row: the spawn plan prefers
//! `meshes/actors/character/composed/default/{sex}/body.glb` when that file exists and falls back
//! to the catalog's authored `body` part otherwise.
//!
//! A row the converter left without a race takes its traits from a leveled list of actors. The
//! catalog picks the actor from the `records` table ([`shared::leveled`]) and draws its row. A row
//! with a race and no body gets one from the same table where it can ([`late_bodies`]).

use super::actor_scale::{ActorHeightQuery, NpcHeightInputs, has_records_table};
use crate::actor_skin_tone::{ActorSkinTextures, ActorSkinTone, SkinTextureSet};
use crate::actors::{
    Actor, ActorHead, ActorHeadSource, ActorOutfit, ActorPart, ActorParts, ActorResolution,
    ActorSex, ActorSlot, ActorSpawnDiagnostic, ActorSpawnSkip, composed_body_scene,
};
use crate::movement_speeds::{
    ActorMovementCatalog, ActorMovementSpeeds, NpcSpeedTable, check_movement_prerequisites,
};
use bevy::prelude::*;
use retail_rules::scale::NpcHeights;
use rusqlite::{Connection, OpenFlags};
use shared::leveled::{
    LeveledList, NpcTemplate, TemplatePick, USE_INVENTORY, USE_STATS, USE_TRAITS, pick_template,
};
use shared::records::ArchivedRecordData;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

mod late_bodies;

/// One `actor_models` row plus its `actor_model_parts` rows.
#[derive(Debug, Clone, PartialEq)]
pub struct ActorModel {
    pub base_form_id: u32,
    pub race_id: u32,
    pub sex: ActorSex,
    pub skin_armo_id: Option<u32>,
    pub head_model: Option<String>,
    pub head_source: Option<ActorHeadSource>,
    pub resolution: ActorResolution,
    pub parts: Vec<ActorPart>,
    /// `NPC_/QNAM` (`skin_tone_r/g/b`), absent from databases converted before those columns.
    pub skin_tone: Option<ActorSkinTone>,
    /// The skin texture sets of the actor's own armatures (`ARMA/NAM0`, `NAM1`), where they are
    /// not the plain human ones. Absent from databases converted before that column.
    pub skin_textures: Option<ActorSkinTextures>,
    /// `NPC_/NAM7` (`weight`), the 0..100 body weight; absent from older databases.
    pub weight: Option<f32>,
    /// The race heights for the actor's sex and `NPC_/NAM6`, from the `records` table, already
    /// guarded (see `world::actor_scale`). Placement passes them to
    /// `retail_rules::scale::placed_reference_scale`. The default has a factor of 1.0, which is
    /// what a database without such records gives.
    pub heights: NpcHeights,
    /// What the leveled list at the end of the actor's template chain gave it.
    pub template: Option<TemplatePick>,
}

impl ActorModel {
    /// The `NPC_` that supplies groups of fields ([`USE_STATS`] and so on): the leveled pick, or
    /// the base itself, when its template chain has no list for all of them.
    fn supplier(&self, group: u16) -> u32 {
        self.template
            .filter(|pick| pick.supplies(group))
            .map_or(self.base_form_id, |pick| pick.npc_id)
    }

    /// The `NPC_` whose speeds this actor has. Speeds need the race and the stats of one actor.
    fn speed_source(&self) -> u32 {
        self.supplier(USE_TRAITS | USE_STATS)
    }

    /// Draws a leveled actor with the race, body, head and skin of `picked`.
    fn take_traits(&mut self, picked: &Self) {
        *self = Self {
            base_form_id: self.base_form_id,
            template: self.template,
            ..picked.clone()
        };
    }

    pub fn part(&self, slot: ActorSlot) -> Option<&ActorPart> {
        self.parts.iter().find(|part| part.slot == slot)
    }

    /// Whether this row's parts are the shared humanoid set the default composed body is built
    /// from. A row with no body slot, or a race whose own armature points elsewhere, is not
    /// compatible: substituting the default body would replace its authored model.
    fn uses_shared_humanoid_body(&self) -> bool {
        self.part(ActorSlot::Body).is_some()
            && self.parts.iter().all(|part| {
                normalized_part_path(&part.model_path)
                    == normalized_part_path(&shared_humanoid_part(self.sex, part.slot))
            })
    }
}

/// The source NIF the converter composes into the shared humanoid body for `sex` and `slot`.
fn shared_humanoid_part(sex: ActorSex, slot: ActorSlot) -> String {
    format!(
        "meshes/actors/character/character assets/{}{}_1.nif",
        sex.as_str(),
        match slot {
            ActorSlot::Body => "body",
            ActorSlot::Hands => "hands",
            ActorSlot::Feet => "feet",
        }
    )
}

/// Normalizes separators, case, and the optional `meshes/` prefix for comparison.
fn normalized_part_path(path: &str) -> String {
    let normalized = path.replace('\\', "/").to_ascii_lowercase();
    normalized
        .strip_prefix("meshes/")
        .unwrap_or(&normalized)
        .to_owned()
}

/// Whether `path` lies in the folder of the human character: its body parts and animation project.
fn is_human_character_path(path: &str) -> bool {
    normalized_part_path(path).starts_with("actors/character/")
}

/// Everything the spawn path needs for one actor: the components and the scene it draws.
#[derive(Debug, Clone, PartialEq)]
pub struct ActorSpawnPlan {
    pub actor: Actor,
    pub parts: ActorParts,
    pub head: Option<ActorHead>,
    pub skin_tone: Option<ActorSkinTone>,
    pub skin_textures: Option<ActorSkinTextures>,
    /// `NPC_/NAM7`, 0..100; `None` when the catalog has no weight and the body stays heavy.
    pub weight: Option<f32>,
    /// The composed body when it exists, otherwise the catalog's `body` part, converted.
    pub scene_path: String,
    /// The worn default outfit, plus the skin's hands and feet when the body scene lacks them.
    pub outfit: Option<ActorOutfit>,
    /// Walk and run speed from the actor's race movement types and `NPC_.ACBS` speed
    /// multiplier. `None` when the records do not resolve (#1065, #1066).
    pub movement: Option<ActorMovementSpeeds>,
}

impl ActorSpawnPlan {
    /// Whether [`Self::scene_path`] is the shared composed humanoid body rather than a catalog
    /// body part. The human clips fit more bodies: see [`ActorCatalog::uses_human_gait`].
    pub fn uses_composed_body(&self) -> bool {
        self.scene_path == composed_body_scene(self.actor.sex)
    }
}

/// A creature family whose retail idle layers are verified, with the clips those layers re-pick.
///
/// Only these families get an idle sequence. For every other creature the retail clip set is not
/// verified, so it keeps looping its default catalog clip, as before. A name filter was tried and
/// dropped: it let scene-only clips through (a goblin praying, a lich holding a staff) and missed
/// verified ones.
#[derive(Debug, Clone, Copy)]
pub struct VerifiedIdleLayers {
    /// The binding's default clip (the base loop). A binding qualifies only when its default clip
    /// is this one, which keeps wolves out: they share the canine folder but use `mt_idle_wolf`.
    pub base_source: &'static str,
    /// The clips the layers re-pick, besides the base. A clip a binding lacks is skipped.
    pub clips: &'static [&'static str],
    /// The registry rows that verify this family.
    pub rows: &'static str,
}

/// The creature idle layers that retail data verifies. Part of a stand-in; see
/// [`crate::actor_animation::IdleSequence`].
///
/// - Dog (`canine/behaviors/noncombatidle.hkx`, RF-IDLE-018): the head layer picks among bark,
///   head 1 to 4 and the base; the tail layer among tail 1 to 3 and the base.
/// - Cow (`cow/behaviors/noncombatidle.hkx`, RF-IDLE-019): the tail wag picks among three clips.
///   The look, call, feed, forage and lie-down clips come from the engine's `IDLE` tree
///   (RF-IDLE-020) and are not listed.
pub const VERIFIED_IDLE_LAYERS: [VerifiedIdleLayers; 2] = [
    VerifiedIdleLayers {
        base_source: "meshes/actors/canine/animations/mt_idle.hkx",
        clips: &[
            "meshes/actors/canine/animations/dog_spice_bark.hkx",
            "meshes/actors/canine/animations/dog_idle_spice_head1.hkx",
            "meshes/actors/canine/animations/dog_idle_spice_head2.hkx",
            "meshes/actors/canine/animations/dog_spice_head3.hkx",
            "meshes/actors/canine/animations/dog_spice_head4.hkx",
            "meshes/actors/canine/animations/dog_idle_spice_tail1.hkx",
            "meshes/actors/canine/animations/dog_idle_spice_tail2.hkx",
            "meshes/actors/canine/animations/dog_idle_spice_tail3.hkx",
        ],
        rows: "RF-IDLE-018",
    },
    VerifiedIdleLayers {
        base_source: "meshes/actors/cow/animations/mt_idle.hkx",
        clips: &[
            "meshes/actors/cow/animations/idle_tailwag.hkx",
            "meshes/actors/cow/animations/idle_tailwag1.hkx",
            "meshes/actors/cow/animations/idle_tailwag2.hkx",
        ],
        rows: "RF-IDLE-019",
    },
];

/// One clip of a creature's idle pool: the catalog's source key and the converted scene.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdlePoolClip {
    pub source: String,
    pub scene: String,
}

#[derive(Resource, Debug, Clone, Default, PartialEq)]
pub struct ActorCatalog {
    models: HashMap<u32, ActorModel>,
    assets_root: Option<PathBuf>,
    idle_catalog: shared::actor_idle_catalog::ActorIdleCatalog,
    /// The race and sex pairs whose animation project is the human one.
    human_animated: HashSet<(u32, ActorSex)>,
    outfits: shared::actor_outfits::ActorOutfitCatalog,
    movement: ActorMovementCatalog,
    startup_diagnostics: super::startup_diagnostics::StartupDiagnostics,
}

impl ActorCatalog {
    /// Reads both tables. A missing or differently shaped table is not an error: the catalog is
    /// optional, so the engine behaves exactly as it did before it existed.
    pub fn open(path: &Path) -> Self {
        let connection = match Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY) {
            Ok(connection) => connection,
            Err(error) => {
                let mut catalog = Self::default();
                catalog.startup_diagnostics.info(format!(
                    "actors: cannot open the world database ({error}); no actors spawn"
                ));
                return catalog;
            }
        };
        let assets_root = path.parent().unwrap_or_else(|| Path::new(""));
        Self::from_connection_with_assets_root(&connection, assets_root)
    }

    /// Reads both tables without an assets root, so composed-body existence is always false and
    /// every spawn plan falls back to the catalog's body part.
    pub fn from_connection(connection: &Connection) -> Self {
        Self::read(connection, None)
    }

    /// Reads both tables with the converted-assets root used to test for the composed body file.
    pub fn from_connection_with_assets_root(
        connection: &Connection,
        assets_root: impl Into<PathBuf>,
    ) -> Self {
        Self::read(connection, Some(assets_root.into()))
    }

    fn read(connection: &Connection, assets_root: Option<PathBuf>) -> Self {
        let mut startup_diagnostics = super::startup_diagnostics::StartupDiagnostics::default();
        let mut idle_catalog = assets_root
            .as_ref()
            .and_then(|root| {
                let path = root.join(shared::actor_idle_catalog::PATH);
                let bytes = match std::fs::read(&path) {
                    Ok(bytes) => bytes,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
                    Err(error) => {
                        startup_diagnostics
                            .warn(format!("actors: cannot read idle catalog: {error}"));
                        return None;
                    }
                };
                let parsed =
                    serde_json::from_slice::<shared::actor_idle_catalog::ActorIdleCatalog>(&bytes);
                match parsed {
                    Ok(catalog) => match catalog.validate() {
                        Ok(()) => Some(catalog),
                        Err(error) => {
                            startup_diagnostics
                                .warn(format!("actors: invalid idle catalog: {error}"));
                            None
                        }
                    },
                    Err(error) => {
                        startup_diagnostics.warn(format!("actors: invalid idle catalog: {error}"));
                        None
                    }
                }
            })
            .unwrap_or_default();
        let mut outfits = assets_root
            .as_deref()
            .map(|root| Self::read_outfits(root, &mut startup_diagnostics))
            .unwrap_or_default();
        let mut race_sources = HashMap::new();
        if let Ok(mut statement) = connection
            .prepare("SELECT race_id,sex,skeleton_nif,project_hkx FROM race_animation_sources")
            && let Ok(rows) = statement.query_map([], |row| {
                Ok((
                    row.get::<_, u32>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })
        {
            for (race, sex, skeleton, project) in rows.flatten() {
                race_sources.insert((race, sex), (skeleton, project));
            }
        }
        let human_animated = race_sources
            .iter()
            .filter(|(_, (_, project))| is_human_character_path(project))
            .filter_map(|((race, sex), _)| Some((*race, ActorSex::parse(sex)?)))
            .collect::<HashSet<_>>();
        idle_catalog.bindings.retain(|row| {
            let valid = race_sources.get(&(row.race_id,row.sex.clone()))
                .is_some_and(|(skeleton,project)| skeleton == &row.race_skeleton_nif && project == &row.project);
            if !valid {
                startup_diagnostics.warn(format!(
                    "actors: idle catalog disagrees with current race authoring for race {:08X} ({}); binding omitted",
                    row.race_id, row.body_scene
                ));
            }
            valid
        });
        let mut models = HashMap::new();
        // The skin tone and weight columns arrived after the table, without a schema bump: a
        // database converted before them is read without those values.
        let has_weight = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('actor_models') WHERE name='weight')",
                [],
                |row| row.get::<_, bool>(0),
            )
            .unwrap_or(false);
        let weight_column = if has_weight {
            "weight"
        } else {
            "NULL AS weight"
        };
        let toned = format!(
            "SELECT id, race_id, sex, skin_armo_id, head_model, head_source, resolution, \
             skin_tone_r, skin_tone_g, skin_tone_b, {weight_column} FROM actor_models"
        );
        let untoned = format!(
            "SELECT id, race_id, sex, skin_armo_id, head_model, head_source, resolution, \
             NULL, NULL, NULL, {weight_column} FROM actor_models"
        );
        match connection
            .prepare(&toned)
            .or_else(|_| connection.prepare(&untoned))
        {
            Ok(mut statement) => match statement.query_map([], |row| {
                let base_form_id: u32 = row.get(0)?;
                let race_id: u32 = row.get(1)?;
                let sex: String = row.get(2)?;
                let skin_armo_id: Option<u32> = row.get(3)?;
                let head_model: Option<String> = row.get(4)?;
                let head_source: Option<String> = row.get(5)?;
                let resolution: String = row.get(6)?;
                let skin_tone = match (
                    row.get::<_, Option<f64>>(7)?,
                    row.get::<_, Option<f64>>(8)?,
                    row.get::<_, Option<f64>>(9)?,
                ) {
                    (Some(red), Some(green), Some(blue)) => {
                        ActorSkinTone::new([red as f32, green as f32, blue as f32])
                    }
                    _ => None,
                };
                let weight = row
                    .get::<_, Option<f64>>(10)?
                    .map(|weight| weight as f32)
                    .filter(|weight| weight.is_finite() && (0.0..=100.0).contains(weight));
                let (Some(sex), Some(resolution)) =
                    (ActorSex::parse(&sex), ActorResolution::parse(&resolution))
                else {
                    return Ok((None, Some(format!("actors: skipping NPC_ {base_form_id:08X} with unknown sex or resolution"))));
                };
                Ok((Some(ActorModel {
                    base_form_id,
                    race_id,
                    sex,
                    skin_armo_id,
                    head_model: head_model.filter(|path| !path.trim().is_empty()),
                    head_source: head_source.as_deref().and_then(ActorHeadSource::parse),
                    resolution,
                    parts: Vec::new(),
                    skin_tone,
                    skin_textures: None,
                    weight,
                    heights: NpcHeights::default(),
                    template: None,
                }), None))
            }) {
                Ok(rows) => {
                    for (model, message) in rows.flatten() {
                        if let Some(message) = message {
                            startup_diagnostics.debug(message);
                        }
                        if let Some(model) = model {
                            models.insert(model.base_form_id, model);
                        }
                    }
                }
                Err(error) => {
                    startup_diagnostics.info(format!(
                        "actors: no usable `actor_models` table ({error}); no actors spawn"
                    ));
                }
            },
            Err(error) => {
                startup_diagnostics.info(format!(
                    "actors: no usable `actor_models` table ({error}); no actors spawn"
                ));
            }
        }

        match connection.prepare("SELECT npc_id, slot, model_path FROM actor_model_parts") {
            Ok(mut statement) => match statement.query_map([], |row| {
                Ok((
                    row.get::<_, u32>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            }) {
                Ok(rows) => {
                    for (base_form_id, slot, model_path) in rows.flatten() {
                        let Some(slot) = ActorSlot::parse(&slot) else {
                            startup_diagnostics.debug(format!(
                                "actors: skipping unknown part slot `{slot}` for NPC_ {base_form_id:08X}"
                            ));
                            continue;
                        };
                        let Some(model) = models.get_mut(&base_form_id) else {
                            continue;
                        };
                        if let Some(part) = ActorPart::new(slot, model_path) {
                            model.parts.push(part);
                        }
                    }
                }
                Err(error) => {
                    startup_diagnostics.info(format!(
                        "actors: no usable `actor_model_parts` table ({error}); no actors spawn"
                    ));
                    return Self {
                        models: HashMap::new(),
                        assets_root,
                        idle_catalog,
                        human_animated,
                        outfits,
                        movement: ActorMovementCatalog::default(),
                        startup_diagnostics,
                    };
                }
            },
            Err(error) => {
                startup_diagnostics.info(format!(
                    "actors: no usable `actor_model_parts` table ({error}); no actors spawn"
                ));
                return Self {
                    models: HashMap::new(),
                    assets_root,
                    idle_catalog,
                    human_animated,
                    outfits,
                    movement: ActorMovementCatalog::default(),
                    startup_diagnostics,
                };
            }
        }

        for model in models.values_mut() {
            model.parts.sort_by_key(|part| part.slot.index());
        }
        if let Err(error) = read_skin_textures(connection, &mut models, |path| {
            assets_root
                .as_ref()
                .is_some_and(|root| root.join(path).is_file())
        }) {
            startup_diagnostics.debug(format!(
                "actors: no usable skin texture sets ({error}); every race has human skin"
            ));
        }

        if let Err(error) = late_bodies::resolve(
            connection,
            &mut models,
            &mut outfits,
            &mut idle_catalog,
            &race_sources,
            |path| {
                assets_root
                    .as_ref()
                    .is_some_and(|root| root.join(path).is_file())
            },
        ) {
            startup_diagnostics.debug(format!(
                "actors: no records to find missing bodies in ({error}); those actors stay undrawn"
            ));
        }

        let movement =
            read_actor_heights_and_movement(connection, &mut models, &mut startup_diagnostics);

        Self {
            models,
            assets_root,
            idle_catalog,
            human_animated,
            outfits,
            movement,
            startup_diagnostics,
        }
    }

    pub fn take_startup_diagnostics(&mut self) -> super::startup_diagnostics::StartupDiagnostics {
        std::mem::take(&mut self.startup_diagnostics)
    }

    #[cfg(test)]
    pub(crate) fn startup_diagnostics(&self) -> &super::startup_diagnostics::StartupDiagnostics {
        &self.startup_diagnostics
    }

    /// The worn-outfit sidecar. A pack without it (converted before conversions wrote it), or with an
    /// unreadable or invalid one, spawns actors in their skin and says so once at start-up.
    fn read_outfits(
        root: &Path,
        diagnostics: &mut super::startup_diagnostics::StartupDiagnostics,
    ) -> shared::actor_outfits::ActorOutfitCatalog {
        let path = root.join(shared::actor_outfits::PATH);
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                diagnostics.warn(format!(
                    "actors: the pack has no {}, so every actor is drawn without clothes; convert \
                     the pack again to add it",
                    shared::actor_outfits::PATH
                ));
                return Default::default();
            }
            Err(error) => {
                diagnostics.warn(format!("actors: cannot read outfit catalog: {error}"));
                return Default::default();
            }
        };
        match serde_json::from_slice::<shared::actor_outfits::ActorOutfitCatalog>(&bytes) {
            Ok(catalog) => match catalog.validate() {
                Ok(()) => catalog,
                Err(error) => {
                    diagnostics.warn(format!("actors: invalid outfit catalog: {error}"));
                    Default::default()
                }
            },
            Err(error) => {
                diagnostics.warn(format!("actors: invalid outfit catalog: {error}"));
                Default::default()
            }
        }
    }

    /// Full race, sex, and converted-body identity must agree with the producer's binding.
    pub fn idle_scene(&self, plan: &ActorSpawnPlan) -> Option<&str> {
        let row = self.idle_catalog.find(
            plan.actor.race_id,
            plan.actor.sex.as_str(),
            &plan.scene_path,
        )?;
        self.assets_root
            .as_ref()?
            .join(&row.scene)
            .is_file()
            .then_some(row.scene.as_str())
    }

    /// Whether an actor that draws its own body part plays the human gait clips.
    ///
    /// Khajiit and Argonians (their hands are not the shared ones), children and Astrid have a body
    /// of their own over the bone tree the human clips address, and their race names the human
    /// animation project. Mannequins name it too, but their model lies elsewhere: a script poses
    /// them, so a breathing idle would be wrong.
    pub fn uses_human_gait(&self, plan: &ActorSpawnPlan) -> bool {
        self.human_animated
            .contains(&(plan.actor.race_id, plan.actor.sex))
            && is_human_character_path(&plan.scene_path)
            && self.assets_root.as_ref().is_some_and(|root| {
                root.join(crate::actor_animation::idle_clip_scene(plan.actor.sex))
                    .is_file()
            })
    }

    /// The explicit cow/chicken contract for packs without a generic idle catalog binding.
    /// Like [`Self::idle_scene`], it requires the published clip, so an older pack stays silent.
    pub fn legacy_creature_idle_scene(&self, plan: &ActorSpawnPlan) -> Option<&'static str> {
        let profile = shared::creature_idle::for_body_scene(&plan.scene_path)?;
        self.assets_root
            .as_ref()?
            .join(profile.clip_scene)
            .is_file()
            .then_some(profile.clip_scene)
    }

    /// Resolve an authored idle source only inside this exact race/sex/body library.
    pub fn authored_idle_scene(
        &self,
        actor: &Actor,
        body_scene: &str,
        source: &str,
    ) -> Option<&str> {
        let row = self
            .idle_catalog
            .find(actor.race_id, actor.sex.as_str(), body_scene)?;
        let scene = if row.source == source {
            &row.scene
        } else {
            &row.clips.get(source)?.scene
        };
        self.assets_root
            .as_ref()?
            .join(scene)
            .is_file()
            .then_some(scene.as_str())
    }

    /// The clips one creature may play in turn, the default clip first.
    ///
    /// Only a binding whose default clip starts a [`VERIFIED_IDLE_LAYERS`] family gets more than
    /// the default: it then adds that family's clips that the binding has, with at least two
    /// frames and a file on disk, in the order of the list. An empty list means the actor has no
    /// catalog binding. A single entry means nothing to vary, so the caller keeps the looping
    /// default clip. Part of the stand-in described on [`crate::actor_animation::IdleSequence`].
    pub fn idle_sequence_pool(&self, plan: &ActorSpawnPlan) -> Vec<IdlePoolClip> {
        let Some(row) = self.idle_catalog.find(
            plan.actor.race_id,
            plan.actor.sex.as_str(),
            &plan.scene_path,
        ) else {
            return Vec::new();
        };
        let Some(root) = self.assets_root.as_ref() else {
            return Vec::new();
        };
        if !root.join(&row.scene).is_file() {
            return Vec::new();
        }
        let mut pool = vec![IdlePoolClip {
            source: row.source.clone(),
            scene: row.scene.clone(),
        }];
        let Some(layers) = VERIFIED_IDLE_LAYERS
            .iter()
            .find(|layers| layers.base_source == row.source)
        else {
            return pool;
        };
        for source in layers.clips {
            if let Some(clip) = row.clips.get(*source)
                && clip.frame_count >= 2
                && root.join(&clip.scene).is_file()
            {
                pool.push(IdlePoolClip {
                    source: (*source).to_owned(),
                    scene: clip.scene.clone(),
                });
            }
        }
        pool
    }

    /// The catalog row for a base `NPC_` FormID, if this world has one.
    pub fn get(&self, base_form_id: u32) -> Option<&ActorModel> {
        self.models.get(&base_form_id)
    }

    pub fn len(&self) -> usize {
        self.models.len()
    }

    pub fn is_empty(&self) -> bool {
        self.models.is_empty()
    }

    /// The composed body scene for `sex`, only when the converted asset exists.
    pub fn composed_body_scene(&self, sex: ActorSex) -> Option<&'static str> {
        let path = composed_body_scene(sex);
        self.asset_exists(path).then_some(path)
    }

    pub fn asset_exists(&self, relative: &str) -> bool {
        self.assets_root
            .as_ref()
            .is_some_and(|root| root.join(relative).is_file())
    }

    /// Turns a catalog row into the components and scene path a placed reference spawns.
    ///
    /// The composed body wins when its file exists and the row's parts are the shared humanoid
    /// set; otherwise the catalog's `body` part is converted. A row the catalog recorded as
    /// unresolved, or one with no resolvable body at all, yields one typed diagnostic and no
    /// plan.
    pub fn spawn_plan(&self, model: &ActorModel) -> Result<ActorSpawnPlan, ActorSpawnDiagnostic> {
        if !model.resolution.is_resolved() {
            return Err(ActorSpawnDiagnostic {
                base_form_id: model.base_form_id,
                reason: ActorSpawnSkip::Unresolved,
            });
        }
        let scene_path = model
            .uses_shared_humanoid_body()
            .then(|| self.composed_body_scene(model.sex))
            .flatten()
            .map(str::to_owned)
            .or_else(|| {
                model.part(ActorSlot::Body).and_then(|part| {
                    let canonical =
                        shared::actor_idle_catalog::canonical_body_path(&part.model_path, "glb")
                            .ok()?;
                    // Preserve the existing sky/marker/effect exclusions after normalization.
                    crate::streaming::converted_model_path(canonical)
                })
            })
            .ok_or(ActorSpawnDiagnostic {
                base_form_id: model.base_form_id,
                reason: ActorSpawnSkip::NoBody,
            })?;
        let head = model
            .head_model
            .as_deref()
            .zip(model.head_source)
            .and_then(|(path, source)| ActorHead::new(path, source));
        let mut plan = ActorSpawnPlan {
            actor: Actor::new(
                model.base_form_id,
                model.race_id,
                model.sex,
                model.resolution,
            ),
            parts: ActorParts::new(model.parts.iter().cloned()),
            head,
            skin_tone: model.skin_tone,
            skin_textures: model.skin_textures.clone(),
            weight: model.weight,
            scene_path,
            outfit: None,
            movement: self.movement.get(model.speed_source()).copied(),
        };
        let outfit = self.outfit(model, &plan);
        plan.outfit = (outfit != ActorOutfit::default()).then_some(outfit);
        Ok(plan)
    }

    /// What `model` wears over the body scene of `plan`. The composed body already holds the hands
    /// and feet; a catalog body part (a child, an Argonian) holds only the torso.
    fn outfit(&self, model: &ActorModel, plan: &ActorSpawnPlan) -> ActorOutfit {
        let worn = self
            .outfits
            .find(model.base_form_id)
            .or_else(|| {
                // A pack from before the converter dressed leveled actors has only the pick's own
                // outfit, matched to the pick's race and sex. In a later one the base drew nothing.
                if self.outfits.leveled_actors {
                    return None;
                }
                let picked = self.models.get(&model.supplier(USE_INVENTORY))?;
                (picked.race_id == model.race_id && picked.sex == model.sex)
                    .then(|| self.outfits.find(picked.base_form_id))?
            })
            .into_iter()
            .flat_map(|outfit| &outfit.parts)
            // Some creatures wear their own body model. Drawing it twice adds nothing.
            .filter(|part| part.scene != plan.scene_path)
            .cloned()
            .collect();
        let skin = if plan.uses_composed_body() {
            Vec::new()
        } else {
            [ActorSlot::Hands, ActorSlot::Feet]
                .into_iter()
                .filter_map(|slot| {
                    let path = &model.part(slot)?.model_path;
                    let scene = shared::actor_idle_catalog::canonical_body_path(path, "glb")
                        // silent-ok: the catalog build reports a part with an unusable path
                        .ok()
                        .filter(|scene| *scene != plan.scene_path && self.asset_exists(scene))?;
                    Some((slot, scene))
                })
                .collect()
        };
        ActorOutfit::new(worn, skin)
    }
}

/// Gives each model the skin texture sets of its body and hands parts. The feet use the body's set
/// in every retail race. The plain human sets are left out: the converted models carry them.
fn read_skin_textures(
    connection: &Connection,
    models: &mut HashMap<u32, ActorModel>,
    exists: impl Fn(&str) -> bool,
) -> rusqlite::Result<()> {
    let mut sets: HashMap<u32, Option<SkinTextureSet>> = HashMap::new();
    let mut statement = connection.prepare(
        "SELECT p.npc_id, p.slot, t.id, t.diffuse_path, t.normal_path, t.specular_path \
         FROM actor_model_parts p JOIN texture_sets t ON t.id = p.skin_texture_set_id \
         WHERE p.slot IN ('body', 'hands')",
    )?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let set = match sets.entry(row.get(2)?) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let path = |column| row.get::<_, Option<String>>(column);
                let set = SkinTextureSet::from_record(
                    path(3)?.as_deref(),
                    path(4)?.as_deref(),
                    path(5)?.as_deref(),
                    &exists,
                );
                entry.insert(set.filter(|set| !set.is_plain_human()))
            }
        };
        let (Some(set), Some(model)) = (set, models.get_mut(&row.get(0)?)) else {
            continue;
        };
        let skin = model.skin_textures.get_or_insert_default();
        match row.get::<_, String>(1)?.as_str() {
            "body" => skin.body = Some(set.clone()),
            _ => skin.hands = Some(set.clone()),
        }
    }
    Ok(())
}

/// The records that decide which actor a leveled template gives.
#[derive(Default)]
struct LeveledTemplates {
    npcs: HashMap<u32, NpcTemplate>,
    /// `LVLN` records as `(tag, data)`; a list's chance can name a global that is read after it.
    lists: HashMap<u32, ArchivedRecordData>,
    globals: HashMap<u32, f32>,
}

impl LeveledTemplates {
    /// Gives each model the pick of its template chain. A model without a race of its own is drawn
    /// as the picked actor. One whose pick has no body stays unresolved.
    fn apply(&self, models: &mut HashMap<u32, ActorModel>) {
        let lists: HashMap<u32, LeveledList> = self
            .lists
            .iter()
            .map(|(id, record)| {
                let list = LeveledList::read(fields(record), |id| self.globals.get(&id).copied());
                (*id, list)
            })
            .collect();
        for model in models.values_mut() {
            model.template = pick_template(
                model.base_form_id,
                |id| self.npcs.get(&id).copied(),
                |id| lists.get(&id).cloned(),
            );
        }
        let traits: Vec<(u32, ActorModel)> = models
            .values()
            .filter(|model| model.race_id == 0 && !model.resolution.is_resolved())
            .filter_map(|model| {
                let pick = model.template.filter(|pick| pick.supplies(USE_TRAITS))?;
                let picked = models.get(&pick.npc_id)?;
                picked
                    .resolution
                    .is_resolved()
                    .then(|| (model.base_form_id, picked.clone()))
            })
            .collect();
        for (id, picked) in traits {
            if let Some(model) = models.get_mut(&id) {
                model.take_traits(&picked);
            }
        }
    }
}

fn fields(record: &ArchivedRecordData) -> impl Iterator<Item = (&[u8], &[u8])> {
    record
        .subrecords
        .iter()
        .map(|field| (field.tag.as_slice(), field.data.as_slice()))
}

/// Reads the actor records in a single pass, for leveled templates, height scaling and movement
/// speeds. Gives each model its template and heights, and returns the speeds.
fn read_actor_heights_and_movement(
    connection: &Connection,
    models: &mut HashMap<u32, ActorModel>,
    diagnostics: &mut super::startup_diagnostics::StartupDiagnostics,
) -> ActorMovementCatalog {
    if models.is_empty() {
        return ActorMovementCatalog::default();
    }
    let has_records = has_records_table(connection, Some(diagnostics));
    let movement_defaults = if models.values().any(|model| model.resolution.is_resolved()) {
        check_movement_prerequisites(connection, Some(diagnostics))
    } else {
        None
    };
    if !has_records {
        return ActorMovementCatalog::default();
    }
    let mut statement = match connection.prepare(
        "SELECT form_id, record_type, data FROM records \
         WHERE record_type IN ('NPC_','RACE','LVLN','GLOB')",
    ) {
        Ok(statement) => statement,
        Err(error) => {
            diagnostics.debug(format!(
                "actors: cannot read NPC_ and RACE records ({error}); no height scale"
            ));
            if movement_defaults.is_some() {
                diagnostics.warn(format!(
                    "actors: cannot read NPC_ records for movement speeds ({error:#}); no record speeds"
                ));
            }
            return ActorMovementCatalog::default();
        }
    };
    let rows = match statement.query_map([], |row| {
        Ok((
            row.get::<_, u32>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Vec<u8>>(2)?,
        ))
    }) {
        Ok(rows) => rows,
        Err(error) => {
            diagnostics.warn(format!(
                "actors: failed to query NPC_ and RACE records ({error}); no height scale"
            ));
            if movement_defaults.is_some() {
                diagnostics.warn(format!(
                    "actors: cannot read NPC_ records for movement speeds ({error:#}); no record speeds"
                ));
            }
            return ActorMovementCatalog::default();
        }
    };
    let mut templates = LeveledTemplates::default();
    let mut height_inputs = NpcHeightInputs::default();
    let mut speed_table = NpcSpeedTable::default();
    let mut aligned = rkyv::util::AlignedVec::<16>::new();
    for row in rows {
        let (form_id, record_type, data) = match row {
            Ok(row) => row,
            Err(error) => {
                diagnostics.warn(format!(
                    "actors: failed reading NPC_/RACE row ({error}); skipping"
                ));
                if movement_defaults.is_some() {
                    diagnostics.warn(format!(
                        "actors: failed reading NPC_ row for movement speeds ({error}); skipping"
                    ));
                }
                continue;
            }
        };
        aligned.clear();
        aligned.extend_from_slice(&data);
        let parsed = rkyv::from_bytes::<ArchivedRecordData, rkyv::rancor::Error>(&aligned);
        if record_type == "NPC_" {
            match &parsed {
                Ok(record) => {
                    height_inputs.insert_npc(form_id, record);
                    templates
                        .npcs
                        .insert(form_id, NpcTemplate::read(fields(record)));
                }
                Err(_) => diagnostics.debug(format!(
                    "actors: {record_type} {form_id:08X} has an unreadable payload"
                )),
            }
            if movement_defaults.is_some() {
                speed_table.insert_record(form_id, parsed.as_ref());
            }
            continue;
        }
        let Ok(record) = parsed else {
            diagnostics.debug(format!(
                "actors: {record_type} {form_id:08X} has an unreadable payload"
            ));
            continue;
        };
        match record_type.as_str() {
            "RACE" => height_inputs.insert_race(form_id, &record, Some(diagnostics)),
            "LVLN" => {
                templates.lists.insert(form_id, record);
            }
            _ => {
                let value = fields(&record).find(|(tag, _)| *tag == b"FLTV");
                if let Some(value) = value.and_then(|(_, data)| data.first_chunk().copied()) {
                    templates.globals.insert(form_id, f32::from_le_bytes(value));
                }
            }
        }
    }
    templates.apply(models);

    let mut queries: Vec<_> = models
        .values()
        .map(|model| ActorHeightQuery {
            // A race of its own means that no list supplies the traits.
            npc_id: model.supplier(USE_TRAITS),
            race_id: model.race_id,
            female: model.sex == ActorSex::Female,
        })
        .collect();
    queries.sort_by_key(|query| query.npc_id);
    queries.dedup_by_key(|query| query.npc_id);
    let heights = height_inputs.resolve(&queries, Some(diagnostics));
    for model in models.values_mut() {
        if let Some(heights) = heights.get(&model.supplier(USE_TRAITS)) {
            model.heights = *heights;
        }
    }
    let mut resolved_actors: Vec<_> = models
        .values()
        .filter(|model| {
            model.resolution.is_resolved() && model.speed_source() == model.base_form_id
        })
        .map(|model| (model.base_form_id, model.race_id))
        .collect();
    resolved_actors.sort_by_key(|(id, _)| *id);
    match movement_defaults {
        Some(defaults) => ActorMovementCatalog::resolve_with_table(
            connection,
            &resolved_actors,
            &defaults,
            &speed_table,
            Some(diagnostics),
        ),
        None => ActorMovementCatalog::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    /// The documented DDL, verbatim (db-schema.md §18).
    const DDL: &str = "
        CREATE TABLE IF NOT EXISTS actor_models (
            id INTEGER PRIMARY KEY,
            race_id INTEGER NOT NULL,
            sex TEXT NOT NULL,
            skin_armo_id INTEGER,
            head_model TEXT,
            head_source TEXT,
            resolution TEXT NOT NULL,
            skin_tone_r REAL,
            skin_tone_g REAL,
            skin_tone_b REAL,
            weight REAL
        );
        CREATE TABLE IF NOT EXISTS actor_model_parts (
            npc_id INTEGER NOT NULL,
            slot TEXT NOT NULL,
            model_path TEXT NOT NULL,
            PRIMARY KEY (npc_id, slot)
        );";

    fn connection() -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        connection.execute_batch(DDL).unwrap();
        connection
    }

    fn insert_actor(
        connection: &Connection,
        id: u32,
        race: u32,
        sex: &str,
        resolution: &str,
        head_model: Option<&str>,
        head_source: Option<&str>,
    ) {
        connection
            .execute(
                "INSERT INTO actor_models(id, race_id, sex, head_model, head_source, resolution) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![id, race, sex, head_model, head_source, resolution],
            )
            .unwrap();
    }

    fn insert_part(connection: &Connection, npc: u32, slot: &str, path: &str) {
        connection
            .execute(
                "INSERT INTO actor_model_parts(npc_id, slot, model_path) VALUES (?1, ?2, ?3)",
                params![npc, slot, path],
            )
            .unwrap();
    }

    #[test]
    fn spawn_plan_carries_the_actors_record_movement_speeds() {
        use shared::records::{ArchivedRecordData, ArchivedSubRecord};
        let connection = connection();
        connection
            .execute_batch(
                "CREATE TABLE records (form_id INTEGER PRIMARY KEY, record_type TEXT NOT NULL,
                    cell_id INTEGER, worldspace_id INTEGER, load_order INTEGER NOT NULL, data BLOB NOT NULL);
                 CREATE TABLE plugins (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE,
                    priority INTEGER NOT NULL, checksum BLOB NOT NULL);
                 CREATE TABLE movement_types (id INTEGER PRIMARY KEY, editor_id TEXT NOT NULL,
                    left_walk REAL NOT NULL, left_run REAL NOT NULL, right_walk REAL NOT NULL,
                    right_run REAL NOT NULL, forward_walk REAL NOT NULL, forward_run REAL NOT NULL,
                    back_walk REAL NOT NULL, back_run REAL NOT NULL, load_order INTEGER NOT NULL);
                 CREATE TABLE race_movement_links (id INTEGER PRIMARY KEY, walk_movt_id INTEGER,
                    run_movt_id INTEGER, load_order INTEGER NOT NULL);
                 CREATE TABLE default_objects (key TEXT PRIMARY KEY, form_id INTEGER NOT NULL);
                 INSERT INTO movement_types VALUES (500,'Test_MT',10,20,10,20,40,200,10,20,0);
                 INSERT INTO race_movement_links VALUES (13, 500, 500, 0);",
            )
            .unwrap();
        let mut acbs = vec![0_u8; 24];
        acbs[14..16].copy_from_slice(&150_u16.to_le_bytes());
        let record = ArchivedRecordData {
            subrecords: vec![ArchivedSubRecord {
                tag: *b"ACBS",
                data: acbs,
            }],
        };
        let bytes = rkyv::to_bytes::<rkyv::rancor::Error>(&record).unwrap();
        connection
            .execute(
                "INSERT INTO records VALUES (77,'NPC_',NULL,NULL,0,?1)",
                [bytes.as_slice()],
            )
            .unwrap();
        insert_actor(&connection, 77, 13, "male", "body", None, None);
        insert_actor(&connection, 78, 13, "male", "body", None, None);
        insert_actor(&connection, 79, 0, "male", "unresolved", None, None);
        insert_part(&connection, 77, "body", "Actors/Custom/body.nif");
        insert_part(&connection, 78, "body", "Actors/Custom/body.nif");
        let catalog = ActorCatalog::from_connection(&connection);
        let plan = catalog.spawn_plan(catalog.get(77).unwrap()).unwrap();
        let speeds = plan.movement.expect("record speeds");
        assert_eq!((speeds.walk, speeds.run), (60.0, 300.0));
        assert_eq!(speeds.multiplier.percent(), 150);
        // An actor with no NPC_ record keeps no speeds and still spawns.
        let other = catalog.spawn_plan(catalog.get(78).unwrap()).unwrap();
        assert!(other.movement.is_none());
        // Unresolved actor_models rows (e.g. LVLN placeholders with race_id=0) are excluded
        // from the movement catalog so they do not inflate its unresolved warning count.
        assert_eq!(catalog.movement.resolved_count(), 1);
        assert_eq!(catalog.movement.unresolved_count(), 1);
        assert!(
            catalog
                .movement
                .unresolved_reasons()
                .keys()
                .all(|reason| !reason.contains("RACE 00000000")),
            "{:?}",
            catalog.movement.unresolved_reasons()
        );
    }

    #[test]
    fn a_leveled_actor_is_drawn_as_the_actor_its_list_gives() {
        use shared::actor_outfits::{ActorOutfit, ActorOutfitCatalog, PATH, VERSION};
        use shared::records::ArchivedSubRecord;
        const ALL: u16 = USE_TRAITS | USE_STATS | USE_INVENTORY;
        let connection = connection();
        connection
            .execute_batch(
                "CREATE TABLE records (form_id INTEGER PRIMARY KEY, record_type TEXT NOT NULL,
                    cell_id INTEGER, worldspace_id INTEGER, load_order INTEGER NOT NULL, data BLOB NOT NULL);",
            )
            .unwrap();
        let insert = |id: u32, kind: &str, subrecords: Vec<(&[u8; 4], Vec<u8>)>| {
            let record = ArchivedRecordData {
                subrecords: subrecords
                    .into_iter()
                    .map(|(tag, data)| ArchivedSubRecord { tag: *tag, data })
                    .collect(),
            };
            let bytes = rkyv::to_bytes::<rkyv::rancor::Error>(&record).unwrap();
            connection
                .execute(
                    "INSERT INTO records VALUES (?1,?2,NULL,NULL,0,?3)",
                    params![id, kind, bytes.as_slice()],
                )
                .unwrap();
        };
        let npc = |id: u32, flags: u16, template: u32, height: f32| {
            let mut stats = vec![0_u8; 24];
            stats[18..20].copy_from_slice(&flags.to_le_bytes());
            let fields = vec![
                (b"ACBS", stats),
                (b"TPLT", template.to_le_bytes().to_vec()),
                (b"NAM6", height.to_le_bytes().to_vec()),
            ];
            insert(id, "NPC_", fields);
        };
        let list = |id: u32, entries: &[(u32, u32)]| {
            let entry = |(level, item): &(u32, u32)| {
                (b"LVLO", [*level, *item, 1].map(u32::to_le_bytes).concat())
            };
            insert(id, "LVLN", entries.iter().map(entry).collect());
        };
        npc(0x10, 0, 0, 1.25);
        npc(0x11, 0, 0, 1.0);
        // The second entry is above the level that every template is resolved at.
        list(0x700, &[(5, 0x11), (1, 0x10)]);
        npc(0x20, ALL, 0x700, 0.5);
        npc(0x21, ALL, 0x20, 0.5);
        npc(0x22, USE_TRAITS, 0x700, 0.5);
        // Nothing is reached, or the pick has no body.
        list(0x701, &[(5, 0x10)]);
        npc(0x23, ALL, 0x701, 0.5);
        npc(0x12, 0, 0, 1.0);
        list(0x702, &[(1, 0x12)]);
        npc(0x24, ALL, 0x702, 0.5);

        insert_actor(
            &connection,
            0x10,
            13,
            "female",
            "body",
            Some("head.nif"),
            Some("facegen"),
        );
        insert_part(&connection, 0x10, "body", "Actors/Custom/body.nif");
        for id in [0x12, 0x20, 0x21, 0x22, 0x23, 0x24] {
            insert_actor(&connection, id, 0, "male", "unresolved", None, None);
        }
        let directory = tempfile::tempdir().unwrap();
        let mut outfits = ActorOutfitCatalog {
            version: VERSION,
            leveled_actors: false,
            outfits: vec![ActorOutfit {
                npc_id: 0x10,
                outfit_id: 9,
                parts: vec![shared::actor_outfits::OutfitPart {
                    armo_id: 1,
                    armature_id: 2,
                    biped_mask: 4,
                    armature_race_id: None,
                    scene: "meshes/clothes/a.glb".into(),
                }],
            }],
            skipped: Default::default(),
        };
        std::fs::write(
            directory.path().join(PATH),
            serde_json::to_vec(&outfits).unwrap(),
        )
        .unwrap();

        let catalog = ActorCatalog::from_connection_with_assets_root(&connection, directory.path());
        for (id, dressed) in [(0x20, true), (0x21, true), (0x22, false)] {
            let model = catalog.get(id).unwrap();
            let plan = catalog.spawn_plan(model).unwrap();
            assert_eq!(plan.actor.base_form_id, id, "the reference keeps its base");
            assert_eq!((plan.actor.race_id, plan.actor.sex), (13, ActorSex::Female));
            assert_eq!(plan.scene_path, "meshes/actors/custom/body.glb");
            assert!(plan.head.is_some());
            assert_eq!(model.heights.npc_height, Some(1.25));
            // Without Use Inventory the clothes are the base's own, never the pick's.
            assert_eq!(plan.outfit.is_some(), dressed, "{id:X}");
        }
        for id in [0x23, 0x24] {
            assert!(catalog.spawn_plan(catalog.get(id).unwrap()).is_err());
        }

        // A catalog that knows leveled actors has no row for one that drew nothing.
        outfits.leveled_actors = true;
        std::fs::write(
            directory.path().join(PATH),
            serde_json::to_vec(&outfits).unwrap(),
        )
        .unwrap();
        let catalog = ActorCatalog::from_connection_with_assets_root(&connection, directory.path());
        let plan = catalog.spawn_plan(catalog.get(0x20).unwrap()).unwrap();
        assert_eq!(plan.outfit, None);
    }

    #[test]
    fn idle_catalog_requires_current_typed_race_identity_and_complete_body_key() {
        use shared::actor_idle_catalog::{ActorIdleBinding, ActorIdleCatalog, PATH, VERSION};
        let connection = connection();
        insert_actor(&connection, 77, 13, "female", "body", None, None);
        insert_part(&connection, 77, "body", "Actors/Custom/body.nif");
        connection.execute_batch("CREATE TABLE race_animation_sources(race_id INTEGER,sex TEXT,skeleton_nif TEXT,project_hkx TEXT); INSERT INTO race_animation_sources VALUES (13,'female','meshes/custom/skeleton.nif','meshes/custom/project.hkx');").unwrap();
        let directory = tempfile::tempdir().unwrap();
        let clip = "meshes/actor-idles/clips/idle.glb";
        std::fs::create_dir_all(directory.path().join("meshes/actor-idles/clips")).unwrap();
        std::fs::write(directory.path().join(clip), b"clip").unwrap();
        let variant = "meshes/actor-idles/clips/variant.glb";
        std::fs::write(directory.path().join(variant), b"clip").unwrap();
        let row = ActorIdleBinding {
            race_id: 13,
            sex: "female".into(),
            body_scene: "meshes/actors/custom/body.glb".into(),
            project: "meshes/custom/project.hkx".into(),
            skeleton: "meshes/custom/rig.hkx".into(),
            race_skeleton_nif: "meshes/custom/skeleton.nif".into(),
            source: "meshes/custom/unusually_named_idle.hkx".into(),
            scene: clip.into(),
            bound_tracks: 5,
            moving_bound_tracks: 2,
            skipped_tracks: Vec::new(),
            clips: std::collections::BTreeMap::from([(
                "meshes/custom/breathe.hkx".into(),
                shared::actor_idle_catalog::ActorIdleClip {
                    scene: variant.into(),
                    frame_count: 2,
                    frames_per_second: 30.0,
                    motion_frame: Some(1),
                    bound_tracks: 5,
                    moving_bound_tracks: 2,
                    skipped_tracks: Vec::new(),
                },
            )]),
        };
        let catalog = ActorIdleCatalog {
            version: VERSION,
            bindings: vec![row],
            unresolved: Vec::new(),
            ..Default::default()
        };
        std::fs::write(
            directory.path().join(PATH),
            serde_json::to_vec(&catalog).unwrap(),
        )
        .unwrap();
        let read = || ActorCatalog::from_connection_with_assets_root(&connection, directory.path());
        let loaded = read();
        let plan = loaded.spawn_plan(loaded.get(77).unwrap()).unwrap();
        assert_eq!(loaded.idle_scene(&plan), Some(clip));
        for authored in [
            r"Actors\\Custom\Body.nif",
            " ./Actors//Custom/./Body.NIF ",
            "Data/Meshes/Data/Meshes/Actors/Custom/Body.nif",
            "Actors/%43ustom/Body.nif",
        ] {
            connection
                .execute(
                    "UPDATE actor_model_parts SET model_path=?1 WHERE npc_id=77 AND slot='body'",
                    [authored],
                )
                .unwrap();
            let normalized = read();
            let normalized_plan = normalized.spawn_plan(normalized.get(77).unwrap()).unwrap();
            assert_eq!(
                normalized_plan.scene_path, "meshes/actors/custom/body.glb",
                "{authored}"
            );
            assert_eq!(
                normalized.idle_scene(&normalized_plan),
                Some(clip),
                "{authored}"
            );
        }
        assert_eq!(
            loaded.authored_idle_scene(&plan.actor, &plan.scene_path, "meshes/custom/breathe.hkx"),
            Some(variant)
        );
        assert!(
            loaded
                .authored_idle_scene(&plan.actor, &plan.scene_path, "meshes/other/breathe.hkx")
                .is_none()
        );
        let mut wrong = plan.clone();
        wrong.actor.race_id = 14;
        assert!(loaded.idle_scene(&wrong).is_none());
        wrong = plan.clone();
        wrong.scene_path = "meshes/actors/different/body.glb".into();
        assert!(loaded.idle_scene(&wrong).is_none());
        connection
            .execute(
                "UPDATE race_animation_sources SET project_hkx='meshes/custom/replaced.hkx'",
                [],
            )
            .unwrap();
        assert!(
            read().idle_scene(&plan).is_none(),
            "metadata-only RACE changes must reject the old binding"
        );
    }

    fn alvor(connection: &Connection) {
        insert_actor(
            connection,
            0x13475,
            79686,
            "male",
            "body_head",
            Some("meshes/actors/character/facegendata/facegeom/skyrim.esm/00013475.nif"),
            Some("facegen"),
        );
        insert_part(
            connection,
            0x13475,
            "body",
            r"Meshes\Actors\Character\Character Assets\MaleBody_1.NIF",
        );
        insert_part(
            connection,
            0x13475,
            "hands",
            r"Meshes\Actors\Character\Character Assets\MaleHands_1.nif",
        );
        insert_part(
            connection,
            0x13475,
            "feet",
            r"Meshes\Actors\Character\Character Assets\MaleFeet_1.nif",
        );
    }

    #[test]
    fn reads_models_and_parts_keyed_by_form_id() {
        let connection = connection();
        alvor(&connection);
        insert_actor(
            &connection,
            0x13476,
            79686,
            "female",
            "body_head",
            None,
            None,
        );
        insert_part(&connection, 0x13476, "body", "FemaleBody_1.NIF");
        let catalog = ActorCatalog::from_connection(&connection);

        assert_eq!(catalog.len(), 2);
        let model = catalog.get(0x13475).expect("Alvor's catalog row");
        assert_eq!(model.base_form_id, 0x13475);
        assert_eq!(model.race_id, 79686);
        assert_eq!(model.sex, ActorSex::Male);
        assert_eq!(model.resolution, ActorResolution::BodyHead);
        assert_eq!(model.head_source, Some(ActorHeadSource::Facegen));
        assert_eq!(
            model
                .part(ActorSlot::Body)
                .map(|part| part.model_path.as_str()),
            Some(r"Meshes\Actors\Character\Character Assets\MaleBody_1.NIF")
        );
        assert_eq!(
            model
                .part(ActorSlot::Hands)
                .map(|part| part.model_path.as_str()),
            Some(r"Meshes\Actors\Character\Character Assets\MaleHands_1.nif")
        );
        assert_eq!(
            model
                .part(ActorSlot::Feet)
                .map(|part| part.model_path.as_str()),
            Some(r"Meshes\Actors\Character\Character Assets\MaleFeet_1.nif")
        );
        let female = catalog.get(0x13476).expect("Sigrid's catalog row");
        assert_eq!(female.sex, ActorSex::Female);
        assert!(catalog.get(0x99999).is_none());
    }

    #[test]
    fn a_race_with_its_own_skin_carries_its_textures() {
        let connection = connection();
        connection
            .execute_batch(
                "ALTER TABLE actor_model_parts ADD COLUMN skin_texture_set_id INTEGER;
                 CREATE TABLE texture_sets(id INTEGER PRIMARY KEY, diffuse_path TEXT,
                    normal_path TEXT, specular_path TEXT);
                 INSERT INTO texture_sets VALUES
                    (1, 'Actors\\Character\\KhajiitMale\\BodyMale.dds',
                        'Actors\\Character\\KhajiitMale\\BodyMale_msn.dds',
                        'Actors\\Character\\KhajiitMale\\BodyMale_s.dds'),
                    (2, 'Actors\\Character\\Male\\MaleHands_1.dds',
                        'Actors\\Character\\Male\\MaleHands_1_msn.dds', NULL),
                    (3, 'Actors\\Character\\Male\\MaleBody_1.dds',
                        'Actors\\Character\\MaleOld\\MaleBody_1_msn.dds', NULL);",
            )
            .unwrap();
        for (npc, sets) in [(1, [1, 2]), (2, [2, 2]), (3, [3, 2])] {
            insert_actor(&connection, npc, 79685, "male", "body", None, None);
            for (slot, set) in ["body", "hands"].into_iter().zip(sets) {
                insert_part(&connection, npc, slot, "MaleBody_1.NIF");
                connection
                    .execute(
                        "UPDATE actor_model_parts SET skin_texture_set_id=?1 \
                         WHERE npc_id=?2 AND slot=?3",
                        params![set, npc, slot],
                    )
                    .unwrap();
            }
        }
        let mut models = ActorCatalog::from_connection(&connection).models;
        read_skin_textures(&connection, &mut models, |_| true).unwrap();
        let skin = |npc| models[&npc].skin_textures.clone();

        let khajiit = skin(1).unwrap();
        assert_eq!(khajiit.hands, None, "plain human hands need no swap");
        let body = khajiit.body.unwrap();
        let folder = "textures/actors/character/khajiitmale";
        assert_eq!(body.diffuse, format!("{folder}/bodymale.opensky-srgb.ktx2"));
        assert_eq!(body.normal, format!("{folder}/bodymale_msn.ktx2"));
        assert_eq!(body.specular, Some(format!("{folder}/bodymale_s.ktx2")));
        assert_eq!(skin(2), None);
        assert!(
            skin(3).unwrap().body.is_some(),
            "old skin differs in its normal map only"
        );

        let mut missing = ActorCatalog::from_connection(&connection).models;
        read_skin_textures(&connection, &mut missing, |_| false).unwrap();
        assert_eq!(missing[&1].skin_textures, None);
    }

    #[test]
    fn the_skin_tone_reaches_the_spawn_plan() {
        let connection = connection();
        alvor(&connection);
        connection
            .execute(
                "UPDATE actor_models SET skin_tone_r=?1, skin_tone_g=?2, skin_tone_b=?3 WHERE id=0x13475",
                params![198.0 / 255.0, 176.0 / 255.0, 168.0 / 255.0],
            )
            .unwrap();
        insert_actor(&connection, 0x13476, 79686, "female", "body", None, None);
        insert_part(&connection, 0x13476, "body", "FemaleBody_1.NIF");
        let catalog = ActorCatalog::from_connection(&connection);

        let tone = Vec3::new(198.0 / 255.0, 176.0 / 255.0, 168.0 / 255.0);
        let model = catalog.get(0x13475).unwrap();
        assert_eq!(model.skin_tone, Some(ActorSkinTone(tone)));
        assert_eq!(
            catalog.spawn_plan(model).unwrap().skin_tone,
            Some(ActorSkinTone(tone))
        );
        let untoned = catalog.get(0x13476).unwrap();
        assert_eq!(untoned.skin_tone, None);
        assert_eq!(catalog.spawn_plan(untoned).unwrap().skin_tone, None);
    }

    #[test]
    fn the_body_weight_reaches_the_spawn_plan() {
        let connection = connection();
        alvor(&connection);
        insert_actor(&connection, 0x13476, 79686, "female", "body", None, None);
        insert_part(&connection, 0x13476, "body", "FemaleBody_1.NIF");
        connection
            .execute("UPDATE actor_models SET weight=20.0 WHERE id=0x13475", [])
            .unwrap();
        let catalog = ActorCatalog::from_connection(&connection);

        let weighted = catalog.get(0x13475).unwrap();
        assert_eq!(weighted.weight, Some(20.0));
        assert_eq!(catalog.spawn_plan(weighted).unwrap().weight, Some(20.0));

        let unweighted = catalog.get(0x13476).unwrap();
        assert_eq!(unweighted.weight, None);
        assert_eq!(catalog.spawn_plan(unweighted).unwrap().weight, None);
    }

    /// A database with the skin tone columns but not the weight keeps its tones.
    #[test]
    fn a_table_without_the_weight_column_keeps_its_skin_tone() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE actor_models (
                     id INTEGER PRIMARY KEY, race_id INTEGER NOT NULL, sex TEXT NOT NULL,
                     skin_armo_id INTEGER, head_model TEXT, head_source TEXT,
                     resolution TEXT NOT NULL, skin_tone_r REAL, skin_tone_g REAL,
                     skin_tone_b REAL
                 );
                 CREATE TABLE actor_model_parts (
                     npc_id INTEGER NOT NULL, slot TEXT NOT NULL, model_path TEXT NOT NULL,
                     PRIMARY KEY (npc_id, slot)
                 );",
            )
            .unwrap();
        alvor(&connection);
        connection
            .execute(
                "UPDATE actor_models SET skin_tone_r=0.75, skin_tone_g=0.5, skin_tone_b=0.25",
                [],
            )
            .unwrap();
        let catalog = ActorCatalog::from_connection(&connection);
        let model = catalog.get(0x13475).expect("the row still reads");
        assert_eq!(
            model.skin_tone,
            Some(ActorSkinTone(Vec3::new(0.75, 0.5, 0.25)))
        );
        assert_eq!(model.weight, None);
    }

    /// A database converted before the skin tone columns still reads, without tones.
    #[test]
    fn a_table_without_the_skin_tone_columns_reads_without_tones() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE actor_models (
                     id INTEGER PRIMARY KEY, race_id INTEGER NOT NULL, sex TEXT NOT NULL,
                     skin_armo_id INTEGER, head_model TEXT, head_source TEXT,
                     resolution TEXT NOT NULL
                 );
                 CREATE TABLE actor_model_parts (
                     npc_id INTEGER NOT NULL, slot TEXT NOT NULL, model_path TEXT NOT NULL,
                     PRIMARY KEY (npc_id, slot)
                 );",
            )
            .unwrap();
        alvor(&connection);
        let catalog = ActorCatalog::from_connection(&connection);
        let model = catalog.get(0x13475).expect("the row still reads");
        assert_eq!(model.skin_tone, None);
        assert_eq!(model.parts.len(), 3);
    }

    #[test]
    fn missing_parts_table_makes_catalog_unavailable_atomically() {
        let connection = connection();
        insert_actor(&connection, 0x13475, 79686, "male", "body", None, None);
        connection
            .execute_batch("DROP TABLE actor_model_parts;")
            .unwrap();
        let assets_root = PathBuf::from("converted-assets");

        let catalog = ActorCatalog::from_connection_with_assets_root(&connection, &assets_root);

        assert!(catalog.is_empty());
        assert!(catalog.get(0x13475).is_none());
        assert_eq!(catalog.assets_root.as_deref(), Some(assets_root.as_path()));
    }

    #[test]
    fn incompatible_parts_columns_make_catalog_unavailable_atomically() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE actor_models (
                    id INTEGER PRIMARY KEY, race_id INTEGER NOT NULL, sex TEXT NOT NULL,
                    skin_armo_id INTEGER, head_model TEXT, head_source TEXT,
                    resolution TEXT NOT NULL
                 );
                 INSERT INTO actor_models VALUES (0x13475, 79686, 'male', NULL, NULL, NULL, 'body');
                 CREATE TABLE actor_model_parts (npc_id INTEGER, slot TEXT, wrong_column TEXT);",
            )
            .unwrap();
        let catalog = ActorCatalog::from_connection(&connection);

        assert!(catalog.is_empty());
        assert!(catalog.get(0x13475).is_none());
    }

    #[test]
    fn usable_parts_schema_keeps_rows_with_no_parts_and_skips_malformed_parts() {
        let connection = connection();
        insert_actor(&connection, 0x1, 1, "male", "body", None, None);
        insert_actor(&connection, 0x2, 1, "female", "unresolved", None, None);
        connection
            .execute(
                "INSERT INTO actor_model_parts(npc_id, slot, model_path) VALUES (?1, ?2, ?3)",
                params![0x1_u32, 42_i64, "malformed-slot"],
            )
            .unwrap();

        let catalog = ActorCatalog::from_connection(&connection);

        assert_eq!(catalog.len(), 2);
        let resolved = catalog.get(0x1).expect("resolved row with no usable parts");
        assert!(resolved.parts.is_empty());
        assert_eq!(
            catalog.spawn_plan(resolved).unwrap_err().reason,
            ActorSpawnSkip::NoBody
        );
        let unresolved = catalog.get(0x2).expect("unresolved row");
        assert_eq!(
            catalog.spawn_plan(unresolved).unwrap_err().reason,
            ActorSpawnSkip::Unresolved
        );
    }

    #[test]
    fn a_database_without_the_tables_is_an_empty_catalog() {
        let connection = Connection::open_in_memory().unwrap();
        let catalog = ActorCatalog::from_connection(&connection);
        assert!(catalog.is_empty());
        assert!(catalog.get(0x13475).is_none());
    }

    #[test]
    fn a_table_of_another_shape_is_an_empty_catalog() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE actor_models(id INTEGER PRIMARY KEY, sex TEXT);
                 INSERT INTO actor_models VALUES(0x13475, 'male');",
            )
            .unwrap();
        let catalog = ActorCatalog::from_connection(&connection);
        assert!(catalog.is_empty());
    }

    #[test]
    fn unknown_sex_or_resolution_rows_are_skipped_without_poisoning_the_rest() {
        let connection = connection();
        alvor(&connection);
        insert_actor(&connection, 0x1, 1, "neuter", "body", None, None);
        insert_actor(&connection, 0x2, 1, "male", "half_body", None, None);
        let catalog = ActorCatalog::from_connection(&connection);
        assert_eq!(catalog.len(), 1);
        assert!(catalog.get(0x13475).is_some());
        assert!(catalog.get(0x1).is_none());
        assert!(catalog.get(0x2).is_none());
    }

    #[test]
    fn unresolved_rows_yield_one_typed_diagnostic() {
        let connection = connection();
        insert_actor(
            &connection,
            0x13475,
            79686,
            "male",
            "unresolved",
            None,
            None,
        );
        let catalog = ActorCatalog::from_connection(&connection);
        let model = catalog.get(0x13475).unwrap();
        let diagnostic = catalog.spawn_plan(model).unwrap_err();
        assert_eq!(
            diagnostic,
            ActorSpawnDiagnostic {
                base_form_id: 0x13475,
                reason: ActorSpawnSkip::Unresolved,
            }
        );
        assert_eq!(
            diagnostic.to_string(),
            "NPC_ 00013475: resolution is unresolved"
        );
    }

    #[test]
    fn a_resolved_actor_without_a_body_yields_the_no_body_diagnostic() {
        let connection = connection();
        insert_actor(&connection, 0x13475, 79686, "male", "body", None, None);
        insert_part(&connection, 0x13475, "hands", "MaleHands_1.nif");
        let catalog = ActorCatalog::from_connection(&connection);
        let model = catalog.get(0x13475).unwrap();
        let diagnostic = catalog.spawn_plan(model).unwrap_err();
        assert_eq!(diagnostic.reason, ActorSpawnSkip::NoBody);
        assert_eq!(diagnostic.base_form_id, 0x13475);
    }

    #[test]
    fn the_composed_body_wins_when_its_asset_exists() {
        let connection = connection();
        alvor(&connection);
        let directory = tempfile::tempdir().unwrap();
        let composed = directory
            .path()
            .join("meshes/actors/character/composed/default/male/body.glb");
        std::fs::create_dir_all(composed.parent().unwrap()).unwrap();
        std::fs::write(&composed, b"glTF").unwrap();
        let catalog = ActorCatalog::from_connection_with_assets_root(&connection, directory.path());

        let model = catalog.get(0x13475).unwrap();
        let plan = catalog.spawn_plan(model).unwrap();
        assert_eq!(
            plan.scene_path,
            "meshes/actors/character/composed/default/male/body.glb"
        );
        assert_eq!(plan.actor.base_form_id, 0x13475);
        assert_eq!(plan.actor.sex, ActorSex::Male);
        assert_eq!(plan.parts.len(), 3);
        assert_eq!(
            plan.head.as_ref().map(|head| head.source),
            Some(ActorHeadSource::Facegen)
        );
    }

    fn write_outfit_catalog(directory: &Path, catalog: &shared::actor_outfits::ActorOutfitCatalog) {
        std::fs::write(
            directory.join(shared::actor_outfits::PATH),
            serde_json::to_vec(catalog).unwrap(),
        )
        .unwrap();
    }

    fn blacksmith_outfit(npc: u32) -> shared::actor_outfits::ActorOutfitCatalog {
        shared::actor_outfits::ActorOutfitCatalog {
            version: shared::actor_outfits::VERSION,
            leveled_actors: true,
            outfits: vec![shared::actor_outfits::ActorOutfit {
                npc_id: npc,
                outfit_id: 0x57c4c,
                parts: vec![shared::actor_outfits::OutfitPart {
                    armo_id: 0x5b69f,
                    armature_id: 0x5b6a2,
                    biped_mask: shared::actor_outfits::BIPED_BODY,
                    armature_race_id: Some(25),
                    scene: "meshes/clothes/blacksmith/m/torso_1.glb".into(),
                }],
            }],
            skipped: Default::default(),
        }
    }

    fn composed_male_body(directory: &Path) {
        let composed = directory.join("meshes/actors/character/composed/default/male/body.glb");
        std::fs::create_dir_all(composed.parent().unwrap()).unwrap();
        std::fs::write(&composed, b"glTF").unwrap();
    }

    #[test]
    fn a_composed_body_actor_carries_its_worn_outfit() {
        let connection = connection();
        alvor(&connection);
        let directory = tempfile::tempdir().unwrap();
        composed_male_body(directory.path());
        write_outfit_catalog(directory.path(), &blacksmith_outfit(0x13475));
        let catalog = ActorCatalog::from_connection_with_assets_root(&connection, directory.path());

        let plan = catalog.spawn_plan(catalog.get(0x13475).unwrap()).unwrap();
        let outfit = plan.outfit.expect("the worn outfit");
        assert_eq!(outfit.worn.len(), 1);
        assert_eq!(
            outfit.worn[0].scene,
            "meshes/clothes/blacksmith/m/torso_1.glb"
        );
        assert!(
            outfit.skin.is_empty(),
            "the composed body has hands and feet"
        );
    }

    /// A child or an Argonian draws its own body part. It is dressed like anyone else, and its
    /// hands and feet are separate models.
    #[test]
    fn an_actor_with_its_own_body_wears_its_outfit_hands_and_feet() {
        let connection = connection();
        alvor(&connection);
        let directory = tempfile::tempdir().unwrap();
        write_outfit_catalog(directory.path(), &blacksmith_outfit(0x13475));
        let parts = directory
            .path()
            .join("meshes/actors/character/character assets");
        std::fs::create_dir_all(&parts).unwrap();
        std::fs::write(parts.join("malehands_1.glb"), b"glTF").unwrap();
        let catalog = ActorCatalog::from_connection_with_assets_root(&connection, directory.path());

        let plan = catalog.spawn_plan(catalog.get(0x13475).unwrap()).unwrap();
        assert!(!plan.uses_composed_body());
        let outfit = plan.outfit.expect("the worn outfit");
        assert_eq!(outfit.worn.len(), 1);
        assert_eq!(
            outfit.skin,
            [(
                ActorSlot::Hands,
                "meshes/actors/character/character assets/malehands_1.glb".to_owned()
            )],
            "the feet have no converted model"
        );
    }

    #[test]
    fn a_creature_that_wears_its_own_body_model_draws_it_once() {
        let connection = connection();
        alvor(&connection);
        let directory = tempfile::tempdir().unwrap();
        let mut outfits = blacksmith_outfit(0x13475);
        outfits.outfits[0].parts[0].scene =
            "meshes/actors/character/character assets/malebody_1.glb".into();
        write_outfit_catalog(directory.path(), &outfits);
        let catalog = ActorCatalog::from_connection_with_assets_root(&connection, directory.path());
        let plan = catalog.spawn_plan(catalog.get(0x13475).unwrap()).unwrap();
        assert_eq!(plan.scene_path, outfits.outfits[0].parts[0].scene);
        assert!(plan.outfit.is_none());
    }

    #[test]
    fn an_actor_without_an_outfit_row_wears_nothing() {
        let connection = connection();
        alvor(&connection);
        let directory = tempfile::tempdir().unwrap();
        composed_male_body(directory.path());
        write_outfit_catalog(directory.path(), &blacksmith_outfit(0x999));
        let catalog = ActorCatalog::from_connection_with_assets_root(&connection, directory.path());
        let plan = catalog.spawn_plan(catalog.get(0x13475).unwrap()).unwrap();
        assert!(plan.outfit.is_none());
    }

    #[test]
    fn a_missing_or_invalid_outfit_catalog_leaves_actors_in_their_skin() {
        let connection = connection();
        alvor(&connection);
        let directory = tempfile::tempdir().unwrap();
        composed_male_body(directory.path());
        let plan_outfit = |directory: &Path| {
            let catalog = ActorCatalog::from_connection_with_assets_root(&connection, directory);
            catalog
                .spawn_plan(catalog.get(0x13475).unwrap())
                .unwrap()
                .outfit
        };
        assert!(
            plan_outfit(directory.path()).is_none(),
            "older pack: no file"
        );
        assert!(
            ActorCatalog::from_connection_with_assets_root(&connection, directory.path())
                .startup_diagnostics()
                .entries()
                .iter()
                .any(|entry| format!("{entry:?}").contains("without clothes")),
            "a pack without the file says so at start-up"
        );

        std::fs::write(
            directory.path().join(shared::actor_outfits::PATH),
            b"not json",
        )
        .unwrap();
        assert!(
            plan_outfit(directory.path()).is_none(),
            "unreadable catalog"
        );

        let mut invalid = blacksmith_outfit(0x13475);
        invalid.outfits[0].parts[0].scene = "Meshes/../escape.glb".into();
        write_outfit_catalog(directory.path(), &invalid);
        assert!(
            plan_outfit(directory.path()).is_none(),
            "invalid catalog is rejected whole"
        );
    }

    #[test]
    fn bare_retail_actor_paths_use_the_composed_body() {
        let connection = connection();
        insert_actor(&connection, 0x13475, 79686, "male", "body", None, None);
        insert_part(
            &connection,
            0x13475,
            "body",
            r"Actors\Character\Character Assets\MaleBody_1.nif",
        );
        insert_part(
            &connection,
            0x13475,
            "hands",
            r"Actors\Character\Character Assets\MaleHands_1.nif",
        );
        insert_part(
            &connection,
            0x13475,
            "feet",
            r"Actors\Character\Character Assets\MaleFeet_1.nif",
        );
        let directory = tempfile::tempdir().unwrap();
        let composed = directory
            .path()
            .join("meshes/actors/character/composed/default/male/body.glb");
        std::fs::create_dir_all(composed.parent().unwrap()).unwrap();
        std::fs::write(&composed, b"glTF").unwrap();
        let catalog = ActorCatalog::from_connection_with_assets_root(&connection, directory.path());

        let model = catalog.get(0x13475).unwrap();
        let plan = catalog.spawn_plan(model).unwrap();
        assert_eq!(
            plan.scene_path,
            "meshes/actors/character/composed/default/male/body.glb"
        );
        assert!(plan.uses_composed_body());
    }

    #[test]
    fn a_custom_race_body_keeps_its_own_path_when_the_composed_body_exists() {
        let connection = connection();
        insert_actor(&connection, 0x2000, 0x1000, "male", "body", None, None);
        insert_part(
            &connection,
            0x2000,
            "body",
            r"Meshes\Actors\CustomRace\Character Assets\MaleBody_1.NIF",
        );
        insert_part(
            &connection,
            0x2000,
            "hands",
            r"Meshes\Actors\CustomRace\Character Assets\CustomHands.NIF",
        );
        insert_part(
            &connection,
            0x2000,
            "feet",
            r"Meshes\Actors\CustomRace\Character Assets\CustomFeet.NIF",
        );
        let directory = tempfile::tempdir().unwrap();
        let composed = directory
            .path()
            .join("meshes/actors/character/composed/default/male/body.glb");
        std::fs::create_dir_all(composed.parent().unwrap()).unwrap();
        std::fs::write(&composed, b"glTF").unwrap();
        let catalog = ActorCatalog::from_connection_with_assets_root(&connection, directory.path());

        let model = catalog.get(0x2000).unwrap();
        let plan = catalog.spawn_plan(model).unwrap();
        assert_eq!(
            plan.scene_path, "meshes/actors/customrace/character assets/malebody_1.glb",
            "a race with its own armature keeps its authored body"
        );
        assert!(!plan.uses_composed_body());
    }

    #[test]
    fn a_row_without_a_body_slot_does_not_borrow_the_composed_body() {
        let connection = connection();
        insert_actor(&connection, 0x13476, 79686, "male", "body", None, None);
        insert_part(
            &connection,
            0x13476,
            "hands",
            r"Meshes\Actors\Character\Character Assets\MaleHands_1.nif",
        );
        let directory = tempfile::tempdir().unwrap();
        let composed = directory
            .path()
            .join("meshes/actors/character/composed/default/male/body.glb");
        std::fs::create_dir_all(composed.parent().unwrap()).unwrap();
        std::fs::write(&composed, b"glTF").unwrap();
        let catalog = ActorCatalog::from_connection_with_assets_root(&connection, directory.path());

        let model = catalog.get(0x13476).unwrap();
        let diagnostic = catalog.spawn_plan(model).unwrap_err();
        assert_eq!(diagnostic.reason, ActorSpawnSkip::NoBody);
        assert_eq!(diagnostic.base_form_id, 0x13476);
    }

    #[test]
    fn the_body_part_is_the_fallback_before_a_composed_body_exists() {
        let connection = connection();
        insert_actor(&connection, 0x13476, 79686, "female", "body", None, None);
        insert_part(
            &connection,
            0x13476,
            "body",
            r"Meshes\Actors\Character\Character Assets\FemaleBody_1.NIF",
        );
        let directory = tempfile::tempdir().unwrap();
        let catalog = ActorCatalog::from_connection_with_assets_root(&connection, directory.path());

        let model = catalog.get(0x13476).unwrap();
        let plan = catalog.spawn_plan(model).unwrap();
        assert_eq!(
            plan.scene_path,
            "meshes/actors/character/character assets/femalebody_1.glb"
        );
        assert!(plan.head.is_none());
    }

    #[test]
    fn an_actor_without_a_head_path_keeps_no_head_component() {
        let connection = connection();
        alvor(&connection);
        let catalog = ActorCatalog::from_connection(&connection);
        let mut model = catalog.get(0x13475).unwrap().clone();
        model.head_model = None;
        let plan = catalog.spawn_plan(&model).unwrap();
        assert!(plan.head.is_none());
    }

    #[test]
    fn single_pass_actor_scan_matches_separate_height_and_movement_reads() {
        use super::super::actor_scale::read_npc_heights;
        use shared::records::{ArchivedRecordData, ArchivedSubRecord};

        let connection = connection();
        connection
            .execute_batch(
                "CREATE TABLE records (form_id INTEGER PRIMARY KEY, record_type TEXT NOT NULL,
                    cell_id INTEGER, worldspace_id INTEGER, load_order INTEGER NOT NULL, data BLOB NOT NULL);
                 CREATE TABLE plugins (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE,
                    priority INTEGER NOT NULL, checksum BLOB NOT NULL);
                 CREATE TABLE movement_types (id INTEGER PRIMARY KEY, editor_id TEXT NOT NULL,
                    left_walk REAL NOT NULL, left_run REAL NOT NULL, right_walk REAL NOT NULL,
                    right_run REAL NOT NULL, forward_walk REAL NOT NULL, forward_run REAL NOT NULL,
                    back_walk REAL NOT NULL, back_run REAL NOT NULL, load_order INTEGER NOT NULL);
                 CREATE TABLE race_movement_links (id INTEGER PRIMARY KEY, walk_movt_id INTEGER,
                    run_movt_id INTEGER, load_order INTEGER NOT NULL);
                 CREATE TABLE default_objects (key TEXT PRIMARY KEY, form_id INTEGER NOT NULL);
                 INSERT INTO movement_types VALUES (500,'Test_MT',10,20,10,20,80,300,10,20,0);
                 INSERT INTO race_movement_links VALUES (13, 500, 500, 0);",
            )
            .unwrap();

        let archive = |subs: &[(&[u8; 4], Vec<u8>)]| {
            let record = ArchivedRecordData {
                subrecords: subs
                    .iter()
                    .map(|(tag, data)| ArchivedSubRecord {
                        tag: **tag,
                        data: data.clone(),
                    })
                    .collect(),
            };
            rkyv::to_bytes::<rkyv::rancor::Error>(&record)
                .unwrap()
                .to_vec()
        };

        let mut race_data = vec![0_u8; 36];
        race_data[16..20].copy_from_slice(&1.05_f32.to_le_bytes());
        race_data[20..24].copy_from_slice(&0.95_f32.to_le_bytes());
        connection
            .execute(
                "INSERT INTO records VALUES (13, 'RACE', NULL, NULL, 0, ?1)",
                params![archive(&[(b"DATA", race_data)])],
            )
            .unwrap();

        // Template NPC 0x100: multiplier 125, height 1.2
        let mut tpl_acbs = vec![0_u8; 24];
        tpl_acbs[14..16].copy_from_slice(&125_u16.to_le_bytes());
        connection
            .execute(
                "INSERT INTO records VALUES (256, 'NPC_', NULL, NULL, 0, ?1)",
                params![archive(&[
                    (b"ACBS", tpl_acbs),
                    (b"NAM6", 1.2_f32.to_le_bytes().to_vec()),
                ])],
            )
            .unwrap();

        // Actor 0x200: Use Traits (0x01) | Use Stats (0x02) from 0x100
        let mut actor_acbs = vec![0_u8; 24];
        actor_acbs[14..16].copy_from_slice(&100_u16.to_le_bytes());
        actor_acbs[18..20].copy_from_slice(&0x0003_u16.to_le_bytes());
        connection
            .execute(
                "INSERT INTO records VALUES (512, 'NPC_', NULL, NULL, 0, ?1)",
                params![archive(&[
                    (b"ACBS", actor_acbs),
                    (b"TPLT", 256_u32.to_le_bytes().to_vec()),
                    (b"NAM6", 0.5_f32.to_le_bytes().to_vec()),
                ])],
            )
            .unwrap();

        // Actor 0x201: corrupt archive payload
        connection
            .execute(
                "INSERT INTO records VALUES (513, 'NPC_', NULL, NULL, 0, ?1)",
                params![vec![1_u8, 2, 3]],
            )
            .unwrap();

        for id in [256_u32, 512, 513] {
            insert_actor(&connection, id, 13, "female", "body", None, None);
            insert_part(
                &connection,
                id,
                "body",
                r"Meshes\Actors\Character\Character Assets\FemaleBody_1.nif",
            );
        }

        let catalog = ActorCatalog::from_connection(&connection);
        let queries = [
            ActorHeightQuery {
                npc_id: 256,
                race_id: 13,
                female: true,
            },
            ActorHeightQuery {
                npc_id: 512,
                race_id: 13,
                female: true,
            },
            ActorHeightQuery {
                npc_id: 513,
                race_id: 13,
                female: true,
            },
        ];
        let separate_heights = read_npc_heights(&connection, &queries);
        let separate_movement =
            ActorMovementCatalog::read(&connection, [(256, 13), (512, 13), (513, 13)]);

        for id in [256_u32, 512, 513] {
            assert_eq!(catalog.get(id).unwrap().heights, separate_heights[&id]);
            assert_eq!(
                catalog.movement.get(id),
                separate_movement.get(id),
                "movement speed mismatch for {id}"
            );
        }
        assert_eq!(
            catalog.movement.resolved_count(),
            separate_movement.resolved_count()
        );
        assert_eq!(
            catalog.movement.unresolved_count(),
            separate_movement.unresolved_count()
        );
        // `rkyv` error text includes the temporary `AlignedVec` buffer pointer; compare prefixes.
        let single_reasons: Vec<_> = catalog
            .movement
            .unresolved_reasons()
            .iter()
            .map(|(reason, count)| (reason.split(" ptr 0x").next().unwrap(), *count))
            .collect();
        let separate_reasons: Vec<_> = separate_movement
            .unresolved_reasons()
            .iter()
            .map(|(reason, count)| (reason.split(" ptr 0x").next().unwrap(), *count))
            .collect();
        assert_eq!(single_reasons, separate_reasons);
    }

    /// A creature binding with the given clips: `(source key, frame count, file on disk)`.
    fn creature_catalog(
        clips: &[(&str, u32, bool)],
    ) -> (tempfile::TempDir, ActorCatalog, ActorSpawnPlan) {
        use shared::actor_idle_catalog::{
            ActorIdleBinding, ActorIdleCatalog, ActorIdleClip, PATH, VERSION,
        };
        let connection = connection();
        insert_actor(&connection, 77, 13, "male", "body", None, None);
        insert_part(&connection, 77, "body", "Actors/Custom/body.nif");
        connection.execute_batch("CREATE TABLE race_animation_sources(race_id INTEGER,sex TEXT,skeleton_nif TEXT,project_hkx TEXT); INSERT INTO race_animation_sources VALUES (13,'male','meshes/custom/skeleton.nif','meshes/custom/project.hkx');").unwrap();
        let directory = tempfile::tempdir().unwrap();
        let clip_directory = directory.path().join("meshes/actor-idles/clips");
        std::fs::create_dir_all(&clip_directory).unwrap();
        let mut map = std::collections::BTreeMap::new();
        for (index, (source, frames, on_disk)) in clips.iter().enumerate() {
            let scene = format!("meshes/actor-idles/clips/clip{index}.glb");
            if *on_disk {
                std::fs::write(directory.path().join(&scene), b"clip").unwrap();
            }
            map.insert(
                (*source).to_owned(),
                ActorIdleClip {
                    scene,
                    frame_count: *frames,
                    frames_per_second: 30.0,
                    motion_frame: (*frames >= 2).then_some(1),
                    bound_tracks: 5,
                    moving_bound_tracks: 2,
                    skipped_tracks: Vec::new(),
                },
            );
        }
        let base = clips[0].0;
        let binding = ActorIdleBinding {
            race_id: 13,
            sex: "male".into(),
            body_scene: "meshes/actors/custom/body.glb".into(),
            project: "meshes/custom/project.hkx".into(),
            skeleton: "meshes/custom/rig.hkx".into(),
            race_skeleton_nif: "meshes/custom/skeleton.nif".into(),
            source: base.into(),
            scene: map[base].scene.clone(),
            bound_tracks: 5,
            moving_bound_tracks: 2,
            skipped_tracks: Vec::new(),
            clips: map,
        };
        let catalog = ActorIdleCatalog {
            version: VERSION,
            bindings: vec![binding],
            ..Default::default()
        };
        std::fs::write(
            directory.path().join(PATH),
            serde_json::to_vec(&catalog).unwrap(),
        )
        .unwrap();
        let loaded = ActorCatalog::from_connection_with_assets_root(&connection, directory.path());
        let plan = loaded.spawn_plan(loaded.get(77).unwrap()).unwrap();
        (directory, loaded, plan)
    }

    const DOG: &str = "meshes/actors/canine/animations/";
    const COW: &str = "meshes/actors/cow/animations/";

    fn sources(pool: &[IdlePoolClip]) -> Vec<&str> {
        pool.iter().map(|clip| clip.source.as_str()).collect()
    }

    #[test]
    fn the_dog_pool_is_the_verified_layer_clips_in_list_order() {
        let dog = |name: &str| format!("{DOG}{name}.hkx");
        let keys = [
            dog("mt_idle"),
            dog("dog_idle_spice_tail1"),
            dog("dog_spice_head3"),
            dog("dog_idle_spice_head1"),
            dog("dog_spice_bark"),
            dog("dog_idle_spice_head2"),
            // Listed, but skipped: one frame, and no file on disk.
            dog("dog_spice_head4"),
            dog("dog_idle_spice_tail2"),
            // Not listed: postures, a fight clip and an idle-looking name.
            dog("dog_spice_sit_head1"),
            dog("dog_spice_lay_tail1"),
            dog("attack1"),
            dog("idle_foraging"),
        ];
        let frames = |key: &str| if key.ends_with("head4.hkx") { 1 } else { 30 };
        let clips: Vec<(&str, u32, bool)> = keys
            .iter()
            .map(|key| (key.as_str(), frames(key), !key.ends_with("tail2.hkx")))
            .collect();
        let (_directory, catalog, plan) = creature_catalog(&clips);
        let pool = catalog.idle_sequence_pool(&plan);
        assert_eq!(
            sources(&pool),
            [
                dog("mt_idle"),
                dog("dog_spice_bark"),
                dog("dog_idle_spice_head1"),
                dog("dog_idle_spice_head2"),
                dog("dog_spice_head3"),
                dog("dog_idle_spice_tail1"),
            ]
        );
        assert!(pool.iter().all(|clip| clip.scene.ends_with(".glb")));
    }

    #[test]
    fn the_cow_pool_is_the_three_tail_wags_and_nothing_else() {
        let cow = |name: &str| format!("{COW}{name}.hkx");
        let keys = [
            cow("mt_idle"),
            cow("idle_tailwag2"),
            cow("idle_tailwag"),
            cow("idle_tailwag1"),
            cow("idle_lookleft"),
            cow("idle_mooo"),
            cow("idle_feed"),
            cow("idle_foraging"),
            cow("idle_enterfeed"),
        ];
        let clips: Vec<(&str, u32, bool)> =
            keys.iter().map(|key| (key.as_str(), 30, true)).collect();
        let (_directory, catalog, plan) = creature_catalog(&clips);
        assert_eq!(
            sources(&catalog.idle_sequence_pool(&plan)),
            [
                cow("mt_idle"),
                cow("idle_tailwag"),
                cow("idle_tailwag1"),
                cow("idle_tailwag2"),
            ]
        );
    }

    #[test]
    fn a_creature_outside_the_verified_families_keeps_its_default_clip() {
        // A goblin-like binding with scene-only idles, and a wolf: it shares the canine clips
        // but its default clip is `mt_idle_wolf`.
        for (base, others) in [
            (
                "meshes/actors/goblin/animations/mt_idle.hkx".to_owned(),
                vec![
                    "meshes/actors/goblin/animations/idleprayingbow.hkx".to_owned(),
                    "meshes/actors/goblin/animations/idlechisel.hkx".to_owned(),
                    "meshes/actors/goblin/animations/chieftain_idle_cheer.hkx".to_owned(),
                ],
            ),
            (
                format!("{DOG}mt_idle_wolf.hkx"),
                vec![
                    format!("{DOG}dog_idle_spice_head1.hkx"),
                    format!("{DOG}dog_idle_spice_tail1.hkx"),
                ],
            ),
        ] {
            let mut keys = vec![base.clone()];
            keys.extend(others);
            let clips: Vec<(&str, u32, bool)> =
                keys.iter().map(|key| (key.as_str(), 30, true)).collect();
            let (_directory, catalog, plan) = creature_catalog(&clips);
            let pool = catalog.idle_sequence_pool(&plan);
            assert_eq!(sources(&pool), [base.as_str()], "{base}");
            assert!(
                crate::actor_animation::IdleSequence::new(pool, 1).is_none(),
                "no variety means no sequence: the default clip keeps looping"
            );
        }
    }

    #[test]
    fn a_race_without_a_binding_has_an_empty_pool() {
        let (_directory, catalog, mut elsewhere) =
            creature_catalog(&[("meshes/custom/mtidle.hkx", 30, true)]);
        elsewhere.actor.race_id = 14;
        assert!(catalog.idle_sequence_pool(&elsewhere).is_empty());
    }

    #[test]
    fn the_pool_is_deterministic_and_seeded_sequences_repeat() {
        let dog = |name: &str| format!("{DOG}{name}.hkx");
        let keys = [
            dog("mt_idle"),
            dog("dog_idle_spice_head1"),
            dog("dog_idle_spice_head2"),
            dog("dog_idle_spice_tail1"),
        ];
        let clips: Vec<(&str, u32, bool)> =
            keys.iter().map(|key| (key.as_str(), 30, true)).collect();
        let (_directory, catalog, plan) = creature_catalog(&clips);
        let first = catalog.idle_sequence_pool(&plan);
        assert_eq!(first, catalog.idle_sequence_pool(&plan));
        let play = |reference: u32| {
            let mut sequence =
                crate::actor_animation::IdleSequence::new(first.clone(), reference).unwrap();
            (0..12)
                .map(|_| {
                    sequence.advance_for_test();
                    sequence.current_source().to_owned()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(play(0x000A_91A0), play(0x000A_91A0));
        assert_ne!(play(0x000A_91A0), play(0x000A_91A1));
    }
}
