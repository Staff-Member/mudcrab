//! Bodies for placed actors that the pack's `actor_models` table leaves without one.
//!
//! Older converters missed three kinds of skin, and the `records` table still has all of them:
//!
//! - The armor model names the race whose armor the actor's race wears (`RACE/RNAM`), not the race
//!   itself: the Creation Club mudcrabs and the horker Fangtusk.
//! - A creature's only model fills slots that are not a body slot: the skeletal dragon.
//! - The skin fits no armor model at all, and the actor is nothing but its armor: the Soul Cairn
//!   Keepers. The worn cuirass is then the model the actor is drawn with.
//!
//! An actor with neither skin nor armor (`InvisibleRace`) stays without a body.

use super::ActorModel;
use crate::actors::{ActorPart, ActorResolution, ActorSex, ActorSlot};
use rusqlite::{Connection, OptionalExtension, params};
use shared::actor_idle_catalog::{ActorIdleCatalog, canonical_body_path};
use shared::actor_outfits::{ActorOutfit, ActorOutfitCatalog, OutfitPart};
use shared::armature::ArmatureFit;
use shared::records::ArchivedRecordData;
use std::collections::HashMap;

/// Biped slot 30, which many creatures use for their whole skin.
const BIPED_HEAD: u32 = 1;

/// `(race, sex) -> (skeleton NIF, animation project)`, from `race_animation_sources`.
pub(super) type RaceSources = HashMap<(u32, String), (String, String)>;

/// Gives a body to every model that has a race and no body, where the records hold one. An actor
/// that is only armor gets its outfit too, and each new body the idle clip of its skeleton.
pub(super) fn resolve(
    connection: &Connection,
    models: &mut HashMap<u32, ActorModel>,
    outfits: &mut ActorOutfitCatalog,
    idles: &mut ActorIdleCatalog,
    race_sources: &RaceSources,
    exists: impl Fn(&str) -> bool,
) -> rusqlite::Result<()> {
    let mut bodiless: Vec<&mut ActorModel> = models
        .values_mut()
        .filter(|model| {
            model.race_id != 0 && !model.resolution.is_resolved() && model.parts.is_empty()
        })
        .collect();
    if bodiless.is_empty() {
        return Ok(());
    }
    bodiless.sort_by_key(|model| model.base_form_id);
    let mut records = Records::open(connection)?;
    for model in bodiless {
        let source = race_sources.get(&(model.race_id, model.sex.as_str().to_owned()));
        let creature =
            source.is_some_and(|(_, project)| !project.starts_with("meshes/actors/character/"));
        let race = records.get(model.race_id, "RACE")?;
        // A race with made faces is no creature, whatever its skeleton, as in the converter.
        let creature = creature && !race.as_ref().is_some_and(uses_facegen);
        let armor_race = race.and_then(|race| form_id(&race, b"RNAM"));
        let fitting = |records: &mut Records, armor| {
            records.fitting_armatures(armor, model.race_id, armor_race, model.sex)
        };

        let mut skin = match model.skin_armo_id {
            Some(armor) => fitting(&mut records, armor)?,
            None => Vec::new(),
        };
        skin.retain(|(_, part)| exists(&part.scene));
        // The best fit comes first.
        for slot in [ActorSlot::Body, ActorSlot::Hands, ActorSlot::Feet] {
            let part = skin.iter().find(|(_, part)| skin_slot(part) == Some(slot));
            model
                .parts
                .extend(part.and_then(|(_, part)| ActorPart::new(slot, part.scene.clone())));
        }
        // Models in the head slot come before all others, as in the converter.
        let in_head_slot = |part: &OutfitPart| part.biped_mask & BIPED_HEAD != 0;
        let has_head_slot = skin.iter().any(|(_, part)| in_head_slot(part));
        let mut candidates = skin
            .iter()
            .filter(|(_, part)| in_head_slot(part) == has_head_slot)
            .peekable();
        let best = candidates.peek().map(|(fit, _)| *fit);
        let mut fitting_best = candidates.filter(|(fit, _)| Some(*fit) == best);
        if let (Some((_, only)), None) = (fitting_best.next(), fitting_best.next())
            && creature
            && skin.iter().all(|(_, part)| skin_slot(part).is_none())
        {
            model
                .parts
                .extend(ActorPart::new(ActorSlot::Body, only.scene.clone()));
        }

        if model.parts.is_empty() {
            if outfits.find(model.base_form_id).is_none() {
                let mut worn = Vec::new();
                let outfit = records
                    .get(model.base_form_id, "NPC_")?
                    .and_then(|npc| form_id(&npc, b"DOFT"));
                for armor in records.outfit_items(outfit)? {
                    let mut covered = 0;
                    for (_, part) in fitting(&mut records, armor)? {
                        // The better fit wins its slots, as in the converter's outfits.
                        if covered & part.biped_mask == 0 && exists(&part.scene) {
                            covered |= part.biped_mask;
                            worn.push(part);
                        }
                    }
                }
                if let Some(outfit_id) = outfit
                    && worn.iter().any(OutfitPart::covers_body)
                {
                    let row = ActorOutfit {
                        npc_id: model.base_form_id,
                        outfit_id,
                        parts: worn,
                    };
                    let index = outfits
                        .outfits
                        .partition_point(|other| other.npc_id < row.npc_id);
                    outfits.outfits.insert(index, row);
                }
            }
            let cuirass = outfits
                .find(model.base_form_id)
                .and_then(|outfit| outfit.parts.iter().find(|part| part.covers_body()));
            model.parts.extend(
                cuirass.and_then(|part| ActorPart::new(ActorSlot::Body, part.scene.clone())),
            );
        }

        let Some(body) = model
            .part(ActorSlot::Body)
            .map(|part| part.model_path.clone())
        else {
            continue;
        };
        model.resolution = ActorResolution::Body;
        let known = idles
            .find(model.race_id, model.sex.as_str(), &body)
            .is_some();
        let same_skeleton = source.filter(|_| creature && !known).and_then(|source| {
            idles
                .bindings
                .iter()
                .find(|row| row.race_skeleton_nif == source.0 && row.project == source.1)
        });
        if let Some(mut row) = same_skeleton.cloned() {
            row.race_id = model.race_id;
            row.sex = model.sex.as_str().to_owned();
            row.body_scene = body;
            idles.bindings.push(row);
        }
    }
    Ok(())
}

/// The one skin slot a model fills, in the order the converter gives them out.
fn skin_slot(part: &OutfitPart) -> Option<ActorSlot> {
    if part.covers_body() {
        Some(ActorSlot::Body)
    } else if part.covers_hands() {
        Some(ActorSlot::Hands)
    } else {
        part.covers_feet().then_some(ActorSlot::Feet)
    }
}

struct Records<'a> {
    statement: rusqlite::Statement<'a>,
}

impl<'a> Records<'a> {
    fn open(connection: &'a Connection) -> rusqlite::Result<Self> {
        let statement = connection
            .prepare("SELECT data FROM records WHERE form_id = ?1 AND record_type = ?2")?;
        Ok(Self { statement })
    }

    /// A record that is missing, of another type or unreadable is `None`: it names no body.
    fn get(&mut self, id: u32, kind: &str) -> rusqlite::Result<Option<ArchivedRecordData>> {
        let data = self
            .statement
            .query_row(params![id, kind], |row| row.get::<_, Option<Vec<u8>>>(0))
            .optional()?
            .flatten();
        let Some(data) = data else {
            return Ok(None);
        };
        let mut aligned = rkyv::util::AlignedVec::<16>::new();
        aligned.extend_from_slice(&data);
        match rkyv::from_bytes::<ArchivedRecordData, rkyv::rancor::Error>(&aligned) {
            Ok(record) => Ok(Some(record)),
            Err(error) => {
                bevy::log::warn!("{kind} {id:08X}: unreadable record ({error})");
                Ok(None)
            }
        }
    }

    /// The items of an `OTFT` that are armor. A leveled list in it needs the converter's draw.
    fn outfit_items(&mut self, outfit: Option<u32>) -> rusqlite::Result<Vec<u32>> {
        let Some(outfit) = outfit else {
            return Ok(Vec::new());
        };
        Ok(self
            .get(outfit, "OTFT")?
            .map(|record| form_ids(&record, b"INAM").collect())
            // silent-ok: `get` reported an unreadable record; a missing outfit has no items.
            .unwrap_or_default())
    }

    /// The armor models of an `ARMO` that fit a race, best fit first.
    fn fitting_armatures(
        &mut self,
        armor: u32,
        race: u32,
        armor_race: Option<u32>,
        sex: ActorSex,
    ) -> rusqlite::Result<Vec<(ArmatureFit, OutfitPart)>> {
        let Some(record) = self.get(armor, "ARMO")? else {
            return Ok(Vec::new());
        };
        let mut fitting = Vec::new();
        for id in form_ids(&record, b"MODL") {
            let Some(armature) = self.get(id, "ARMA")? else {
                continue;
            };
            let own = form_id(&armature, b"RNAM");
            let additional: Vec<_> = form_ids(&armature, b"MODL").collect();
            let slots = field(&armature, b"BOD2")
                .or_else(|| field(&armature, b"BODT"))
                .and_then(|data| data.first_chunk().copied())
                .map_or(0, u32::from_le_bytes);
            // An armor model without a female mesh uses the male one for both sexes.
            let path = (sex == ActorSex::Female)
                .then_some(b"MOD3")
                .and_then(|tag| text(&armature, tag))
                .or_else(|| text(&armature, b"MOD2"));
            let Some(((fit, scene), biped_mask)) =
                ArmatureFit::find(race, armor_race, own, &additional)
                    // silent-ok: a path outside the pack names no model that could be drawn
                    .zip(path.and_then(|path| canonical_body_path(&path, "glb").ok()))
                    .zip(Some(slots).filter(|slots| *slots != 0))
            else {
                continue;
            };
            let part = OutfitPart {
                armo_id: armor,
                armature_id: id,
                biped_mask,
                armature_race_id: own,
                scene,
            };
            fitting.push((fit, part));
        }
        fitting.sort_by_key(|(fit, _)| *fit);
        Ok(fitting)
    }
}

/// Bit 1 of the flags in `RACE/DATA`: the heads of this race are made in the editor.
fn uses_facegen(race: &ArchivedRecordData) -> bool {
    field(race, b"DATA")
        .and_then(|data| data.get(32..)?.first_chunk().copied())
        .is_some_and(|flags| u32::from_le_bytes(flags) & 2 != 0)
}

fn fields<'a>(
    record: &'a ArchivedRecordData,
    tag: &'a [u8; 4],
) -> impl Iterator<Item = &'a [u8]> + 'a {
    record
        .subrecords
        .iter()
        .filter(move |field| field.tag == *tag)
        .map(|field| field.data.as_slice())
}

fn field<'a>(record: &'a ArchivedRecordData, tag: &'a [u8; 4]) -> Option<&'a [u8]> {
    fields(record, tag).next()
}

fn form_ids<'a>(
    record: &'a ArchivedRecordData,
    tag: &'a [u8; 4],
) -> impl Iterator<Item = u32> + 'a {
    fields(record, tag)
        .flat_map(|data| data.as_chunks::<4>().0)
        .map(|id| u32::from_le_bytes(*id))
}

fn form_id(record: &ArchivedRecordData, tag: &[u8; 4]) -> Option<u32> {
    let id = form_ids(record, tag).next();
    id.filter(|id| *id != 0)
}

fn text(record: &ArchivedRecordData, tag: &[u8; 4]) -> Option<String> {
    let data = field(record, tag)?;
    let text = String::from_utf8_lossy(data.strip_suffix(&[0]).unwrap_or(data)).into_owned();
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests;
