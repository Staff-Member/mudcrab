//! Typed facts for one moment. No console commands are executed by this module.
//! Parameter shapes come from the converter's condition table. For undocumented
//! mechanics the producer supplies the measured quantity, never a guessed formula.

use super::{
    ACBS_PROTECTED, EngineFacts, FormId, GameState, Gift, HashMap, HashSet, RuntimeQuery, Scope,
    USE_BASE_DATA, UnknownReason,
};

// Keep the previous unsigned range and the observed negative result distinct from no reading.
fn valid_shout_variation(code: i32) -> bool {
    (-1..=i32::from(u16::MAX)).contains(&code)
}

/// Independent readings for one reference. Angles retain the producer's convention.
/// Axis arrays follow X, Y, Z. No component is implied by the presence of another.
#[derive(Clone, Debug, Default)]
pub struct ReferenceActivity {
    /// Effective reference scale including any actor height adjustment (Creation Kit wiki 11457).
    pub scale: Option<f32>,
    /// Turn direction, zero for still, one for left and two for right (Creation Kit wiki 12599).
    pub turn_direction: Option<u8>,
    /// Attack history maintained by the actor (Creation Kit wiki 24478).
    pub attacked: Option<bool>,
    /// Knocked-down creature facing upward (Creation Kit wiki 12302).
    pub facing_up: Option<bool>,
    /// Knockdown flag, independent of the animation state code (Creation Kit wiki 10974).
    pub knocked_down: Option<bool>,
    /// Player intimidation flag (Creation Kit wiki 23470).
    pub intimidated_by_player: Option<bool>,
    /// Actor walk speed, independent of current velocity (Creation Kit wiki 11664).
    pub walk_speed: Option<f32>,
    /// Package switch deferred because the player is nearby (Creation Kit wiki 12266).
    pub continuing_package: Option<bool>,
    /// Actor unconsciousness flag (Creation Kit wiki 11589).
    pub unconscious: Option<bool>,
    /// Fallen quadruped with its left side facing upward (Creation Kit wiki 12425).
    pub left_up: Option<bool>,
    /// Running gait, independent of sprinting (Creation Kit wiki 12539).
    pub actor_running: Option<bool>,
    /// Actor has the no-rumors flag (Creation Kit wiki 23461).
    pub no_rumors: Option<bool>,
    /// Actor ignores friendly hits (Creation Kit wiki 23579).
    pub ignore_friendly_hits: Option<bool>,
    /// Elapsed game hours dead, zero for a starts-dead reference (Creation Kit wiki 11563).
    pub hours_dead: Option<f32>,
    /// Last hit on the actor was critical (Creation Kit wiki 10977).
    pub last_hit_critical: Option<bool>,
    /// Local light level in the range 0 through 150 (Creation Kit wiki 10992).
    pub light_level: Option<f32>,
    /// Actor under the control of a scene package (12547).
    pub scene_package: Option<bool>,
    /// Item condition multiplier after tempering (23462).
    pub item_health: Option<f32>,
    /// Whether the actor's current race is playable (10919).
    pub playable_race: Option<bool>,
    /// Package type code, separate from the package form and procedure (10586).
    pub package_type: Option<i16>,
    /// Current cell's encounter zone, or a confirmed unzoned cell (10876).
    pub encounter_zone: Option<Option<FormId>>,
    /// Individual limb loss observations (12430).
    pub lost_limbs: HashMap<u8, bool>,
    /// Current critical stage code (12357).
    pub critical_stage: Option<u8>,
    /// Skill governing the reference's weapon (12627).
    pub weapon_skill: Option<u32>,
    /// Wait state of this actor (12613), distinct from the player's wait menu.
    pub waiting: Option<bool>,
    /// Whether the actor owns the current cell directly or through a faction (12391).
    pub owns_current_cell: Option<bool>,
    /// Number of targets engaged by the actor's combat group (23575).
    pub group_targets: Option<u16>,
    /// Potion poison flag or poison spell type on this reference's base (24791).
    pub poison: Option<bool>,
    /// Complete union of keywords on the current entry point spell's effects (24575).
    pub effect_keywords: Option<HashSet<FormId>>,
    /// Complete set of magic skills on those effects (9460).
    pub effect_skills: Option<HashSet<u32>>,
    /// Casting perk on the spell represented by a temporary reference (24690).
    pub casting_perk: Option<Option<FormId>>,
    /// Whether recovery from bleedout is disabled (Actor, 25215).
    pub no_bleedout_recovery: Option<bool>,
    /// Last hit body part and killing blow limb are distinct (10832, 10970).
    /// The inner None records an observed absence of hit data.
    pub hit_location: Option<Option<u8>>,
    pub killing_limb: Option<Option<u8>>,
    /// Death record code (23458). Its numeric values have no inferred names.
    pub death_cause: Option<Option<i16>>,
    /// Keywords on the current attack, when a complete set is available (12210).
    pub attack_keywords: Option<HashSet<FormId>>,
    /// Current XYZ rotation in degrees.
    pub rotation: Option<[f32; 3]>,
    /// Measured combat group count (709).
    pub combat_members: Option<u16>,
    /// Effective level after scaling.
    pub level: Option<u16>,
    /// Essential status after runtime changes.
    pub essential: Option<bool>,
    /// IsMoving, independent of speed and pathing.
    pub moving: Option<bool>,
    /// GetSitting (23326), including mount transitions.
    pub sitting: Option<u8>,
    /// Individual IsFurnitureAnimType observations (1 sit, 2 lay, 4 lean).
    pub furniture_matches: HashMap<i32, bool>,
    /// GetSleeping (11496), independent of the player's sleep menu.
    pub sleeping: Option<u8>,
    /// IsSprinting is independent of movement speed.
    pub sprinting: Option<bool>,
    /// Talking to the player now, independent of previous conversations.
    pub dialogue: Option<bool>,
    /// Has previously talked to the player.
    pub talked: Option<bool>,
    /// Currently offering services.
    pub services: Option<bool>,
    /// Goes after a criminal.
    pub alarmed: Option<bool>,
    /// Player teammate status.
    pub teammate: Option<bool>,
    /// Whether another actor commands this actor.
    pub commanded: Option<bool>,
    /// World interaction permission.
    pub allow_world: Option<bool>,
    /// Guard status from the actor.
    pub guard: Option<bool>,
    /// GetIsGhost after runtime changes.
    pub ghost: Option<bool>,
    /// IsActorAVictim.
    pub crime_victim: Option<bool>,
    /// Direct GetEquippedItemType codes, left and right.
    pub hand_types: [Option<u8>; 2],
    /// Current interior cell, independent of the editor placement.
    pub interior_cell: Option<FormId>,
    /// Voice confirmed by a positive GetIsVoiceType comparison.
    pub voice_type: Option<FormId>,
    /// Current race confirmed by GetIsRace.
    pub race: Option<FormId>,
    /// IsInCombat without its package filter (289).
    pub in_combat: Option<bool>,
    /// GetCombatState (323), including searching.
    pub combat_state: Option<u8>,
    /// Whether the active package ignores combat.
    pub ignores_combat: Option<bool>,
    /// Dangerous water (332).
    pub dangerous_water: Option<bool>,
    /// Emotion (434).
    pub emotion: Option<u16>,
    /// Emotion value (435).
    pub emotion_value: Option<f32>,
    /// Protected (476).
    pub protected: Option<bool>,
    /// Instant exit (637).
    pub instant_exit: Option<bool>,
    /// Friend state (638).
    pub friend_state: Option<bool>,
    /// Bump direction (642).
    pub bump_direction: Option<f32>,
    /// Crash land (646).
    pub crash_land: Option<bool>,
    /// Hasty land (647).
    pub hasty_land: Option<bool>,
    /// Bribe success (654).
    pub bribe_success: Option<bool>,
    /// Arresting (657).
    pub arresting: Option<bool>,
    /// Shout variation (676), including an explicit -1 from GetCurrentShoutVariation.
    pub shout_variation: Option<i32>,
    /// Activator height (680).
    pub activator_height: Option<f32>,
    /// Quick exit (703).
    pub quick_exit: Option<bool>,
    /// Knocked state (725).
    pub knocked_state: Option<u16>,
    /// Patrol queued (732).
    pub patrol_queued: Option<bool>,
    /// Fast travel (733).
    pub fast_travel: Option<bool>,
    /// Target speed (621).
    pub target_speed: Option<f32>,
    /// Current speed (683).
    pub current_speed: Option<f32>,
    /// Velocity components (446).
    pub velocity: [Option<f32>; 3],
    /// Linear offset components (619), independent of angular offset (620).
    pub linear_target_offset: [Option<f32>; 3],
    /// Angular offset components (620).
    pub target_offset: [Option<f32>; 3],
    /// Target angle components (622).
    pub target_angle: [Option<f32>; 3],
    /// Current angle components (684).
    pub current_angle: [Option<f32>; 3],
    /// Current containing reference. Some(None) means known to be outside a container.
    pub container: Option<Option<FormId>>,
    /// Form type of the item in the use event.
    pub used_type: Option<u32>,
    /// Current ward state code.
    pub ward: Option<u32>,
    /// Individual entry tests, with the original furniture entry mask as key.
    pub entries: HashMap<u32, bool>,
}

pub(super) fn valid_sitting(actor: FormId, state: u8) -> bool {
    matches!(state, 0..=4 | 11..=14)
        && !(actor.0 == super::PLAYER_REFERENCE && matches!(state, 1 | 11))
}

impl ReferenceActivity {
    pub(super) fn hand_type(&self, source: i32) -> Option<u8> {
        let kind = match source {
            0 => self.hand_types[0],
            1 => self.hand_types[1],
            _ => None,
        };
        kind.filter(|v| *v <= 12)
    }
}

/// A single typed member of a story event (Creation Kit wiki GetEventData, revision 10707).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StoryMember {
    /// A reference can also serve as a run-on subject.
    Reference(FormId),
    /// The producer explicitly reported an empty reference slot.
    EmptyReference,
    /// A form such as a keyword, location or item.
    Form(FormId),
    /// A numeric value, including explicit zero.
    Number(f32),
}

/// Facts supplied by a single observation or captured from a runtime resource.
#[derive(Clone, Debug, Default)]
pub struct ActivityContext {
    /// Normalized wind speed of the active weather (Creation Kit wiki 11692).
    pub wind_speed: Option<f32>,
    /// Fraction of the weather transition completed (Creation Kit wiki 10619).
    pub weather_percent: Option<f32>,
    /// Whether the player has ever murdered an NPC (Creation Kit wiki 12482).
    pub player_murdered: Option<bool>,
    /// Effective game setting for disabling gore (Creation Kit wiki 12326).
    pub gore_disabled: Option<bool>,
    /// Number of actors in high process (Creation Kit wiki 10414).
    pub high_process_count: Option<u16>,
    /// Real hours played on this character (Creation Kit wiki 24691).
    pub real_hours: Option<f32>,
    /// Player skipping time by waiting or sleeping (23282, 24794).
    pub skipping_time: Option<bool>,
    /// The reference held by the player, including telekinesis (12499).
    pub grabbed: Option<Option<FormId>>,
    /// Expulsion from each observed faction (11310).
    pub expelled: HashMap<FormId, bool>,
    /// Value of the player's stolen-goods sales counter (23572).
    pub sold_stolen: Option<u32>,
    /// Last executed action and separately observed actions in progress (23451, 12495).
    pub last_action: Option<u8>,
    pub active_actions: HashMap<u8, bool>,
    /// Player knowledge by form (14409), independent of currently equipped spells.
    pub known_forms: HashMap<FormId, bool>,
    /// Whether the player has ever collected a note of the requested type (10811).
    pub collected_notes: HashMap<u32, bool>,
    /// Named General Stats counters (11323).
    pub misc_stats: HashMap<String, u32>,
    /// The actor speaking through each talking activator (12590).
    pub speakers: HashMap<FormId, Option<FormId>>,
    /// Crime awareness by victim, perpetrator and crime type (10570).
    pub crime_awareness: HashMap<(FormId, FormId, u32), bool>,
    /// Cumulative infamy per faction (25170â€“25172), separate from current bounties.
    pub infamy: HashMap<(FormId, super::Crimes), u32>,
    /// Unwitnessed theft value per faction (25316).
    pub unwitnessed_theft: HashMap<FormId, u32>,
    /// Complete owners of a cell and its applicable encounter zone (23603).
    /// Only direct NPC and faction records belong here.
    pub cell_owners: HashMap<FormId, HashSet<FormId>>,
    /// Spell identity is independent of casting method and effect keywords (12271).
    pub equipped_spells: HashMap<(FormId, super::SpellSlot), Option<FormId>>,
    /// Additional event, actor and extension inputs for this moment.
    pub events_context: super::EventContext,
    /// Actor pairs, camera readings and transient interaction events.
    pub interactions: super::InteractionObservations,
    /// Directed combat target observations (513).
    pub combat_matches: HashMap<(FormId, FormId), bool>,
    /// Combat target keyword observations (707), keyed by actor and keyword.
    pub combat_keywords: HashMap<(FormId, FormId), bool>,
    /// Perk presence for this actor, without assuming a complete perk list.
    pub perk_matches: HashMap<(FormId, FormId), bool>,
    /// Individual HasMagicEffect results, independent of the base abilities.
    pub active_effects: HashMap<(FormId, FormId), bool>,
    /// WornApparelHasKeywordCount, distinct from a general equipment test.
    pub apparel_counts: HashMap<(FormId, FormId), u32>,
    /// GetIsCurrentPackage comparisons without requiring a complete AI snapshot.
    pub package_matches: HashMap<(FormId, FormId), bool>,
    /// GetEquippedShout comparisons for individual shouts.
    pub shout_matches: HashMap<(FormId, FormId), bool>,
    /// The omitted faction is a separate query from every specific faction.
    pub crime_gold: HashMap<(FormId, Option<FormId>, super::Crimes), u32>,
    /// LocationHasKeyword comparisons keyed by subject and keyword.
    pub location_keywords: HashMap<(FormId, FormId), bool>,
    /// Current opponents by actor.
    pub opponents: HashMap<FormId, FormId>,
    /// Actors observed with no combat target in this snapshot.
    pub no_opponent: super::HashSet<FormId>,
    /// Observed links by source and optional keyword. A present empty entry clears the link.
    pub links: HashMap<(FormId, Option<FormId>), Option<FormId>>,
    /// Reference-valued members of the current story event.
    pub events: HashMap<i32, FormId>,
    /// Event members by owning quest and member number. None denotes an unowned list.
    pub story: HashMap<(Option<FormId>, u16), StoryMember>,
    /// The owners of the observed events. An event stays known when none of its members is.
    pub story_owners: HashSet<Option<FormId>>,
    /// Known quest alias fills. An absent key retains the engine lookup.
    pub aliases: HashMap<(FormId, u16), Option<FormId>>,
    /// Known location alias fills, kept distinct from reference aliases.
    pub location_aliases: HashMap<(FormId, u16), Option<FormId>>,
    /// Reference-valued package inputs, by package and input number.
    pub package_refs: HashMap<(FormId, u32), Option<FormId>>,
    /// Inputs observed on a particular actor running a shared package.
    pub actor_package_refs: HashMap<(FormId, FormId, u32), Option<FormId>>,
    /// Each actor or object owns its own readings.
    pub references: HashMap<FormId, ReferenceActivity>,
    /// Base identities selected for spawned or leveled references.
    pub resolved_bases: HashMap<FormId, FormId>,
    /// Observed sex, independent of template resolution.
    pub actor_sexes: HashMap<FormId, super::Sex>,
    /// Current locations and original editor placements are separate bindings.
    pub current_locations: HashMap<FormId, Option<FormId>>,
    /// Explicit absence of a placement differs from a missing observation.
    pub editor_locations: HashMap<FormId, Option<FormId>>,
    /// Direct editor-location tests, including containment in a parent location.
    pub editor_matches: HashMap<(FormId, FormId), bool>,
    /// Direct current-location tests, kept distinct from original placement.
    pub current_matches: HashMap<(FormId, FormId), bool>,
    /// Individual location reference tags, keyed by reference and type.
    pub reference_types: HashMap<(FormId, FormId), bool>,
    /// Measured range in game units for the ordered caller and target.
    pub distances: HashMap<(FormId, FormId), f32>,
    /// WornHasKeyword results for individual actor and keyword pairs.
    pub worn_keywords: HashMap<(FormId, FormId), bool>,
    /// SpellHasKeyword results by actor, casting source and keyword.
    pub spell_keywords: HashMap<(FormId, i32, FormId), bool>,
    /// Individual HasKeyword results, including keywords supplied at runtime.
    pub keywords: HashMap<(FormId, FormId), bool>,
    /// Effective enabled state expressed as GetDisabled.
    pub disabled: HashMap<FormId, bool>,
    /// Relationship readings keyed by the caller and the actor asked about.
    pub relationship_ranks: HashMap<(FormId, FormId), i8>,
    /// A negative comparison excludes just one possible container.
    pub container_matches: HashMap<(FormId, FormId), bool>,
    /// Signed faction ranks, independent of direct membership observations.
    pub faction_ranks: HashMap<(FormId, FormId), i8>,
    /// Line of sight from the observer to the target.
    pub sight: HashMap<(FormId, FormId), bool>,
    /// Inside a package location, by subject, owning package and input index.
    pub within: HashMap<(FormId, FormId, u32), bool>,
    /// Measured distances to resolved package locations, including package-start
    /// positions. The subject may differ from the actor running the package.
    pub package_ranges: HashMap<(FormId, FormId, u32), f32>,
    /// Whether a location has been cleared.
    pub cleared: HashMap<FormId, bool>,
    /// Whether a location is loaded, independent of the objects in it.
    pub loaded: HashMap<FormId, bool>,
    /// Player's most recently ridden mount. Some(None) means no mount.
    pub last_mount: Option<Option<FormId>>,
    /// Target used when the camera parameter is zero.
    pub camera_target: Option<FormId>,
    /// Visibility behind and in front of each camera target (524, 525).
    pub longitudinal_visibility: HashMap<FormId, [Option<bool>; 2]>,
    /// Visibility on the right and left for each camera target.
    pub visible: HashMap<FormId, [Option<bool>; 2]>,
}

fn flag(v: bool) -> f32 {
    f32::from(u8::from(v))
}

fn axis(raw: u32) -> Option<usize> {
    match u8::try_from(raw) {
        Ok(b'X') => Some(0),
        Ok(b'Y') => Some(1),
        Ok(b'Z') => Some(2),
        _ => None,
    }
}

impl EngineFacts<'_> {
    // GetWithinPackageLocation (11695). The radius interpretation follows the
    // editor-location example in Bethesda Tutorial Packages (7687). The boundary
    // and the meaning of a zero radius are unverified.
    fn within_package_location(&self, actor: FormId, package: FormId, index: u32) -> Option<bool> {
        let key = (actor, package, index);
        enum Reading {
            Outcome(bool),
            Range(f32),
        }
        let observed = self.binding(|c| {
            c.within
                .get(&key)
                .copied()
                .map(Reading::Outcome)
                .or_else(|| c.package_ranges.get(&key).copied().map(Reading::Range))
        });
        if let Some(Reading::Outcome(answer)) = observed {
            return Some(answer);
        }
        let input = self.package_input(package, index.cast_signed())?;
        if input.kind != b"Location" {
            return None;
        }
        let (words, tail) = input.value(b"PLDT")?.as_chunks::<4>();
        let [kind, center, radius] = words else {
            return None;
        };
        let radius = i32::from_le_bytes(*radius);
        if !tail.is_empty() || radius <= 0 {
            return None;
        }
        let distance = if let Some(Reading::Range(measured)) = observed {
            measured
        } else {
            // PACK location kinds follow the record layout. All kind 8 inputs
            // in the measured conditions name reference aliases of the owning quest.
            let target = match i32::from_le_bytes(*kind) {
                0 => FormId(super::linked(center)?),
                8 => {
                    let quest = self.owning_quest(package.0, "PACK")?;
                    let alias = i32::from_le_bytes(*center);
                    if alias < 0 {
                        return None;
                    }
                    self.alias_reference(quest, alias)??
                }
                // A package start and an editor location are independent of the
                // actor's current position. Require a range to the actual center.
                _ => return None,
            };
            if actor == target {
                0.0
            } else {
                self.distance(actor, target)?
            }
        };
        if !distance.is_finite() || distance < 0.0 {
            return None;
        }
        let radius = f64::from(radius);
        let distance = f64::from(distance);
        (distance != radius).then_some(distance < radius)
    }

    /// One reading of a reference.
    fn reading<T>(&self, id: FormId, read: impl Fn(&ReferenceActivity) -> Option<T>) -> Option<T> {
        self.binding(|c| c.references.get(&id).and_then(&read))
    }

    /// The target of the camera: from the scenario in either of its forms, then the live one.
    pub(super) fn camera_target(&self) -> Option<FormId> {
        let given = self.scenario.as_ref();
        given
            .and_then(|s| s.inputs.activity()?.camera_target)
            .or_else(|| given?.interactions.camera.target)
            .or_else(|| self.providers?.inputs.activity()?.camera_target)
            .or_else(|| {
                self.providers?
                    .inputs
                    .activity()?
                    .interactions
                    .camera
                    .target
            })
    }

    pub(super) fn protected_actor(&self, id: FormId) -> Option<bool> {
        if self.actor_flags(id, USE_BASE_DATA)? & ACBS_PROTECTED != 0 {
            return Some(true);
        }
        (!self.may_be_given(id, Gift::Protected)).then_some(false)
    }
}

impl ActivityContext {
    pub(super) fn selection(&self, actor: FormId) -> Option<Option<FormId>> {
        if self.no_opponent.contains(&actor) {
            Some(None)
        } else {
            self.opponents.get(&actor).copied().map(Some)
        }
    }

    pub(super) fn forget_opponent(&mut self, actor: FormId) {
        self.opponents.remove(&actor);
        self.no_opponent.remove(&actor);
        self.combat_matches.retain(|(a, _), _| *a != actor);
        self.combat_keywords.retain(|(a, _), _| *a != actor);
        if let Some(r) = self.references.get_mut(&actor) {
            r.combat_members = None;
        }
    }

    /// Record a target change or a confirmed absence without keeping the previous state.
    pub fn set_opponent(&mut self, actor: FormId, opponent: Option<FormId>) {
        if self.selection(actor) != Some(opponent) {
            self.forget_opponent(actor);
        }
        if let Some(target) = opponent {
            self.no_opponent.remove(&actor);
            self.opponents.insert(actor, target);
        } else {
            self.opponents.remove(&actor);
            self.no_opponent.insert(actor);
        }
    }

    /// Replace one complete payload. None selects the current event. Quest snapshots
    /// persist independently when the next event arrives.
    pub fn replace_story_event(
        &mut self,
        owner: Option<FormId>,
        members: HashMap<u16, StoryMember>,
    ) {
        if owner.is_none() {
            self.events.clear();
        }
        self.story.retain(|(quest, _), _| *quest != owner);
        self.story_owners.insert(owner);
        self.story.extend(
            members
                .into_iter()
                .map(|(index, member)| ((owner, index), member)),
        );
    }

    /// Retain the triggering event when the Story Manager starts a quest (wiki 10707).
    /// Typed members take precedence over legacy reference slots.
    pub fn retain_story_event(&mut self, quest: FormId) {
        let mut members = HashMap::new();
        for (&slot, &reference) in &self.events {
            if let Ok(index) = u16::try_from(slot) {
                members.insert(index, StoryMember::Reference(reference));
            }
        }
        for (&(owner, index), &member) in &self.story {
            if owner.is_none() {
                members.insert(index, member);
            }
        }
        self.replace_story_event(Some(quest), members);
    }

    /// Whether there is an event with this owner, also when its members are not known.
    pub(super) fn has_story_event(&self, owner: Option<FormId>) -> bool {
        self.story_owners.contains(&owner) || self.story.keys().any(|(quest, _)| *quest == owner)
    }

    /// Forget all readings involving this reference, including incoming links.
    pub fn remove_reference(&mut self, id: FormId) {
        self.combat_matches
            .retain(|(a, b), _| *a != id && *b != id && self.opponents.get(a) != Some(&id));
        self.combat_keywords
            .retain(|(a, _), _| *a != id && self.opponents.get(a) != Some(&id));
        for (actor, target) in &self.opponents {
            if *target == id
                && let Some(r) = self.references.get_mut(actor)
            {
                r.combat_members = None;
            }
        }
        self.opponents.retain(|a, b| *a != id && *b != id);
        self.no_opponent.remove(&id);
        self.links
            .retain(|(source, _), target| *source != id && *target != Some(id));
        self.events.retain(|_, v| *v != id);
        self.story
            .retain(|_, member| !matches!(member,StoryMember::Reference(r) if *r==id));
        self.aliases.retain(|_, v| *v != Some(id));
        self.package_refs.retain(|_, v| *v != Some(id));
        self.actor_package_refs
            .retain(|(actor, _, _), value| *actor != id && *value != Some(id));
        self.references.remove(&id);
        self.apparel_counts.retain(|(actor, _), _| *actor != id);
        self.package_matches.retain(|(actor, _), _| *actor != id);
        self.shout_matches.retain(|(actor, _), _| *actor != id);
        self.crime_gold.retain(|(actor, _, _), _| *actor != id);
        self.active_effects.retain(|(who, _), _| *who != id);
        self.perk_matches.retain(|(who, _), _| *who != id);
        self.location_keywords.retain(|(who, _), _| *who != id);
        self.resolved_bases.remove(&id);
        self.actor_sexes.remove(&id);
        self.current_locations.remove(&id);
        self.editor_locations.remove(&id);
        self.editor_matches.retain(|(who, _), _| *who != id);
        self.current_matches.retain(|(who, _), _| *who != id);
        self.reference_types
            .retain(|(reference, _), _| *reference != id);
        for r in self.references.values_mut() {
            if r.container == Some(Some(id)) {
                r.container = None;
            }
        }
        self.distances.retain(|(a, b), _| *a != id && *b != id);
        self.worn_keywords
            .retain(|(reference, _), _| *reference != id);
        self.spell_keywords
            .retain(|(reference, _, _), _| *reference != id);
        self.keywords.retain(|(reference, _), _| *reference != id);
        self.disabled.remove(&id);
        self.relationship_ranks
            .retain(|(a, b), _| *a != id && *b != id);
        self.container_matches
            .retain(|(a, b), _| *a != id && *b != id);
        self.faction_ranks.retain(|(actor, _), _| *actor != id);
        self.sight.retain(|(a, b), _| *a != id && *b != id);
        self.within.retain(|(a, p, _), _| *a != id && *p != id);
        self.package_ranges
            .retain(|(a, p, _), _| *a != id && *p != id);
        self.speakers
            .retain(|source, actor| *source != id && *actor != Some(id));
        self.crime_awareness
            .retain(|(victim, actor, _), _| *victim != id && *actor != id);
        self.equipped_spells.retain(|(actor, _), _| *actor != id);
        self.interactions.remove_reference(id);
        self.events_context.actors.remove(&id);
        self.events_context
            .assistance
            .retain(|(a, b), _| *a != id && *b != id);
        self.longitudinal_visibility.remove(&id);
        self.visible.remove(&id);
        if self.camera_target == Some(id) {
            self.camera_target = None;
        }
        if self.grabbed == Some(Some(id)) {
            self.grabbed = None;
        }
        if self.last_mount == Some(Some(id)) {
            self.last_mount = None;
        }
    }
}

impl EngineFacts<'_> {
    /// Every reading is looked up for itself, so that a scenario with one of them does not hide the
    /// live ones.
    pub(super) fn activity_answer(&self, query: RuntimeQuery<'_>) -> Result<f32, UnknownReason> {
        let p = &query.parameters[0];
        let subject = || query.scope.subject.ok_or(UnknownReason::NoSubject);
        let missing = UnknownReason::ParameterMissing(0);
        let raw = || p.raw.ok_or(missing);
        let direct = || {
            if query.uses_aliases || query.uses_package_data {
                return Err(UnknownReason::Unsettled(
                    "the binding of the activity parameter",
                ));
            }
            raw()
        };
        let form_argument = || {
            if query.uses_aliases || query.uses_package_data {
                return Err(UnknownReason::Unsettled("the observed form argument"));
            }
            p.form.ok_or(missing)
        };
        let answer = match query.function {
            109 => {
                let skill = direct()?;
                self.reading(subject()?, |r| r.weapon_skill)
                    .map(|v| flag(v == skill))
            }
            111 => self.reading(subject()?, |r| r.waiting).map(flag),
            122 => {
                let victim = subject()?;
                let actor = self.observed_reference(query)?;
                let crime = query.parameters[1]
                    .raw
                    .ok_or(UnknownReason::ParameterMissing(1))?;
                self.binding(|c| c.crime_awareness.get(&(victim, actor, crime)).copied())
                    .map(flag)
            }
            146 => self.reading(subject()?, |r| r.owns_current_cell).map(flag),
            312 => {
                let name = p.text.as_deref().filter(|s| !s.is_empty()).ok_or(missing)?;
                self.binding(|c| c.misc_stats.get(name).copied())
                    .map(|n| super::single(f64::from(n)))
            }
            367 => self
                .binding(|c| c.last_action)
                .filter(|n| (1..=14).contains(n))
                .map(f32::from),
            368 => {
                let action = u8::try_from(direct()?)
                    // silent-ok: a code that does not fit is reported as unsettled below
                    .ok()
                    .filter(|n| (1..=14).contains(n))
                    .ok_or(UnknownReason::Unsettled("the player action code"))?;
                self.binding(|c| c.active_actions.get(&action).copied())
                    .map(flag)
            }
            370 => {
                let source = subject()?;
                let actor = self.observed_reference(query)?;
                self.binding(|c| c.speakers.get(&source).copied())
                    .map(|speaker| flag(speaker == Some(actor)))
            }
            381 => {
                let kind = direct()?;
                if subject()?.0 == super::PLAYER_REFERENCE {
                    self.binding(|c| c.collected_notes.get(&kind).copied())
                        .map(flag)
                } else {
                    Some(0.0)
                }
            }
            416 => self.reading(subject()?, |r| r.group_targets).map(f32::from),
            493 => {
                let known = form_argument()?;
                self.binding(|c| c.known_forms.get(&known).copied())
                    .map(flag)
            }
            693 => {
                let keyword = form_argument()?;
                self.reading(subject()?, |r| {
                    Some(flag(r.effect_keywords.as_ref()?.contains(&keyword)))
                })
            }
            696 => {
                let skill = direct()?;
                self.reading(subject()?, |r| {
                    Some(flag(r.effect_skills.as_ref()?.contains(&skill)))
                })
            }
            713 => {
                let perk = form_argument()?;
                self.reading(subject()?, |r| r.casting_perk)
                    .map(|v| flag(v == Some(perk)))
            }
            721 => self.reading(subject()?, |r| r.poison).map(flag),
            // The parameter variant asks about the named actor's dialogue history (11552).
            172 => self.activity(
                self.observed_reference(query)?,
                super::Activity::TalkedToPlayer,
            ),
            280 => {
                let cell = form_argument()?;
                let owner = &query.parameters[1];
                let expected = match (owner.form, owner.raw) {
                    (Some(form), _) => form,
                    (None, Some(0)) => self
                        .base_record(FormId(super::PLAYER_REFERENCE))
                        .ok_or(UnknownReason::Fact("the player base record"))?,
                    _ => return Err(UnknownReason::ParameterMissing(1)),
                };
                self.binding(|c| Some(flag(c.cell_owners.get(&cell)?.contains(&expected))))
            }
            366 => {
                let faction = form_argument()?;
                self.binding(|c| c.unwitnessed_theft.get(&faction).copied())
                    .map(|v| super::single(f64::from(v)))
            }
            533..=535 => {
                let faction = form_argument()?;
                let category = match query.function {
                    534 => super::Crimes::Violent,
                    535 => super::Crimes::Nonviolent,
                    _ => super::Crimes::All,
                };
                self.binding(|c| {
                    let get = |kind| c.infamy.get(&(faction, kind)).copied();
                    get(category).or_else(|| {
                        if category != super::Crimes::All {
                            return None;
                        }
                        get(super::Crimes::Violent)?.checked_add(get(super::Crimes::Nonviolent)?)
                    })
                })
                .map(|v| super::single(f64::from(v)))
            }
            595 => {
                let actor = subject()?;
                let expected = form_argument()?;
                let source = query.parameters[1]
                    .raw
                    .ok_or(UnknownReason::ParameterMissing(1))?
                    .cast_signed();
                let slot = super::SpellSlot::decode(source)
                    .ok_or(UnknownReason::Unsettled("the casting source"))?;
                // New slot metadata supersedes all older facts about that slot.
                for inputs in [
                    self.scenario.as_ref().map(|s| &s.inputs),
                    self.providers.map(|p| &p.inputs),
                ]
                .into_iter()
                .flatten()
                {
                    if let Some(spell) = inputs
                        .activity()
                        .and_then(|c| c.equipped_spells.get(&(actor, slot)))
                    {
                        return Ok(flag(*spell == Some(expected)));
                    }
                    if inputs.spell(actor, source).is_some()
                        || inputs
                            .activity()
                            .and_then(|c| c.references.get(&actor)?.hand_type(source))
                            .is_some()
                    {
                        break;
                    }
                }
                None
            }
            694 => self
                .reading(subject()?, |r| r.no_bleedout_recovery)
                .map(flag),
            390 | 495 => {
                let actor = subject()?;
                self.reading(actor, |r| {
                    if query.function == 390 {
                        r.hit_location
                    } else {
                        r.killing_limb
                    }
                })
                .filter(|slot| slot.is_none_or(|v| v <= 5))
                .map(|slot| slot.map_or(-1.0, f32::from))
            }
            396 => {
                let actor = subject()?;
                self.reading(actor, |r| r.death_cause)
                    .map(|code| code.map_or(-1.0, f32::from))
                    .or_else(|| (GameState::is_actor(self, actor) == Some(false)).then_some(-1.0))
            }
            697 => {
                let keyword = form_argument()?;
                self.reading(subject()?, |r| {
                    Some(flag(r.attack_keywords.as_ref()?.contains(&keyword)))
                })
            }
            // The wiki specifies a numeric result for these legacy functions.
            // An obsolete label alone does not establish a return value.
            // GetIsCreature (23364), IsIdlePlaying (12350), IsHorseStolen (12338),
            // IsActorUsingATorch (12196) and GetConcussed (10553).
            64 | 112 | 282 | 306 | 488 => {
                subject()?;
                Some(0.0)
            }
            // GetIsCreatureType (23445) and GetIsAlignment (10890).
            437 | 473 => {
                subject()?;
                direct()?;
                Some(0.0)
            }
            // GetStaminaPercentage (11529) reports one even with depleted stamina.
            128 => {
                subject()?;
                Some(1.0)
            }
            // GetXPForNextLevel (11704).
            530 => Some(0.0),
            // The desktop client is neither Xbox 360 nor PS3 (12634, 12491).
            // IsWin32 (12629) includes 64-bit Windows builds.
            309 | 520 => Some(0.0),
            521 => Some(flag(cfg!(target_os = "windows"))),
            27 | 624 | 522..=525 => {
                let camera = matches!(query.function, 522..=525);
                // The target of the condition goes before the one of the camera.
                let other = if camera
                    && query.scope.target.is_none()
                    && p.raw == Some(0)
                    && p.form.is_none()
                    && !query.uses_aliases
                    && !query.uses_package_data
                {
                    Some(
                        self.camera_target()
                            .ok_or(UnknownReason::Fact("the camera target"))?,
                    )
                } else if query.uses_package_data && !query.uses_aliases {
                    let scope = Scope {
                        subject: query.scope.subject.filter(|_| query.subject_runs_package),
                        ..query.scope
                    };
                    self.package_reference(scope, raw()?.cast_signed())
                        .ok_or(UnknownReason::Fact("the package reference"))?
                } else {
                    self.observed_reference_slot(query)?
                };
                let Some(other) = other else {
                    // GetLOS (10975) requires an actor target for non-player actors.
                    if query.function == 27 {
                        let from = subject()?;
                        if from.0 != super::PLAYER_REFERENCE && self.is_actor(from) == Some(true) {
                            return Ok(0.0);
                        }
                    }
                    return Err(UnknownReason::Unsettled(if query.uses_package_data {
                        "an empty package reference"
                    } else {
                        "what an empty alias in a parameter gives"
                    }));
                };
                match query.function {
                    27 => {
                        // GetLOS (10975). Only the player can test a non-actor target.
                        let from = subject()?;
                        if self.is_actor(from) == Some(false) {
                            return Err(UnknownReason::Unsettled("line of sight from a non-actor"));
                        }
                        if from.0 != super::PLAYER_REFERENCE
                            && self.is_actor(from) == Some(true)
                            && self.is_actor(other) == Some(false)
                        {
                            Some(0.0)
                        } else {
                            self.binding(|c| c.sight.get(&(from, other)).copied())
                                .map(flag)
                        }
                    }
                    624 => {
                        let from = subject()?;
                        self.binding(|context| {
                            context
                                .container_matches
                                .get(&(from, other))
                                .copied()
                                .or_else(|| {
                                    context
                                        .references
                                        .get(&from)?
                                        .container
                                        .map(|owner| owner == Some(other))
                                })
                        })
                        .map(flag)
                    }
                    524 | 525 => self
                        .binding(|c| {
                            c.longitudinal_visibility.get(&other)?
                                [usize::from(query.function - 524)]
                        })
                        .map(flag),
                    _ => self
                        .binding(|c| c.visible.get(&other)?[usize::from(query.function - 522)])
                        .map(flag),
                }
            }
            // GetLocationAliasCleared (11005) and IsLocAliasLoaded (23573)
            // take an alias number even when USE_ALIASES is absent.
            250 | 598 | 625 | 626 => {
                if query.uses_package_data {
                    return Err(UnknownReason::Unsettled("a package location argument"));
                }
                let location = if query.uses_aliases || matches!(query.function, 598 | 626) {
                    self.alias_location(
                        query.scope.quest.ok_or(UnknownReason::NoQuest)?,
                        raw()?.cast_signed(),
                    )
                    .ok_or(UnknownReason::Fact("the location alias"))?
                    .ok_or(UnknownReason::Unsettled("an empty location alias"))?
                } else {
                    p.form.ok_or(missing)?
                };
                self.binding(|c| {
                    let table = if matches!(query.function, 250 | 598) {
                        &c.cleared
                    } else {
                        &c.loaded
                    };
                    table.get(&location).copied()
                })
                .map(flag)
            }
            325 => {
                if query.uses_aliases {
                    return Err(UnknownReason::Unsettled("an alias as a package location"));
                }
                let package = query
                    .scope
                    .package
                    .ok_or(UnknownReason::Fact("the owning package"))?;
                self.within_package_location(subject()?, package, raw()?)
                    .map(flag)
            }
            339 => {
                let id = subject()?;
                self.binding(|c| c.last_mount)
                    .map(|mount| flag(mount == Some(id)))
            }
            247 | 602 | 614 => {
                let code = direct()?;
                let id = subject()?;
                match query.function {
                    247 => self.reading(id, |r| r.used_type).map(|v| flag(v == code)),
                    602 => self.reading(id, |r| r.ward).map(|v| flag(v == code)),
                    _ => self
                        .reading(id, |r| r.entries.get(&code).copied())
                        .map(flag),
                }
            }
            446 | 619 | 620 | 622 | 684 => {
                let i = axis(direct()?)
                    .ok_or(UnknownReason::Unsettled("which axis the parameter names"))?;
                let id = subject()?;
                let angles = || self.providers?.inputs.pathing.get(&id)?.as_ref();
                match query.function {
                    446 => self.reading(id, |r| r.velocity[i]),
                    619 => self.reading(id, |r| r.linear_target_offset[i]),
                    620 => self
                        .reading(id, |r| r.target_offset[i])
                        .or_else(|| angles()?.target_offset[i]),
                    622 => self
                        .reading(id, |r| r.target_angle[i])
                        .or_else(|| angles()?.target_angle[i]),
                    _ => self
                        .reading(id, |r| r.current_angle[i])
                        .or_else(|| angles()?.current_angle[i]),
                }
            }
            476 => {
                let id = subject()?;
                self.reading(id, |r| r.protected)
                    .or_else(|| self.protected_actor(id))
                    .map(flag)
            }
            24 => self.reading(subject()?, |r| r.scale).filter(|&v| v > 0.0),
            26 => self
                .reading(subject()?, |r| r.turn_direction)
                .filter(|&v| v <= 2)
                .map(f32::from),
            63 => self.reading(subject()?, |r| r.attacked).map(flag),
            106 => self.reading(subject()?, |r| r.facing_up).map(flag),
            107 => self.reading(subject()?, |r| r.knocked_down).map(flag),
            116 => self
                .reading(subject()?, |r| r.intimidated_by_player)
                .map(flag),
            142 => self
                .reading(subject()?, |r| r.walk_speed)
                .filter(|&v| v >= 0.0),
            150 => self.reading(subject()?, |r| r.continuing_package).map(flag),
            242 => self.reading(subject()?, |r| r.unconscious).map(flag),
            285 => self.reading(subject()?, |r| r.left_up).map(flag),
            287 => self.reading(subject()?, |r| r.actor_running).map(flag),
            320 => self.reading(subject()?, |r| r.no_rumors).map(flag),
            338 => self
                .reading(subject()?, |r| r.ignore_friendly_hits)
                .map(flag),
            361 => self
                .reading(subject()?, |r| r.hours_dead)
                .filter(|&v| v >= 0.0),
            508 => self.reading(subject()?, |r| r.last_hit_critical).map(flag),
            710 => self.reading(subject()?, |r| r.ignores_combat).map(flag),
            711 => self
                .reading(subject()?, |r| r.light_level)
                .filter(|&v| (0.0..=150.0).contains(&v)),
            147 => self
                .binding(|c| c.wind_speed)
                .or_else(|| self.providers?.inputs.weather.1)
                .filter(|&v| (0.0..=1.0).contains(&v)),
            148 => self
                .binding(|c| c.weather_percent)
                .or_else(|| self.providers?.inputs.weather.0)
                .filter(|&v| (0.0..=1.0).contains(&v)),
            176 => self.binding(|c| c.player_murdered).map(flag),
            547 => self.binding(|c| c.gore_disabled).map(flag),
            554 => self.binding(|c| c.high_process_count).map(f32::from),
            716 => self.binding(|c| c.real_hours).filter(|&v| v >= 0.0),
            110 => self
                .reading(subject()?, |r| r.package_type)
                .filter(|v| *v >= -1)
                .map(f32::from),
            190 => self
                .binding(|c| c.sold_stolen)
                .map(|n| super::single(f64::from(n))),
            193 | 445 => {
                if query.uses_aliases || query.uses_package_data {
                    return Err(UnknownReason::Unsettled("the faction or zone binding"));
                }
                let expected = p.form.ok_or(missing)?;
                if query.function == 193 {
                    self.binding(|c| c.expelled.get(&expected).copied())
                        .map(flag)
                } else {
                    self.reading(subject()?, |r| r.encounter_zone)
                        .map(|zone| flag(zone == Some(expected)))
                }
            }
            397 => {
                let limb = u8::try_from(direct()?)
                    // silent-ok: a code that does not fit is reported as unsettled below
                    .ok()
                    .filter(|v| *v <= 5)
                    .ok_or(UnknownReason::Unsettled("the limb code"))?;
                self.reading(subject()?, |r| r.lost_limbs.get(&limb).copied())
                    .map(flag)
            }
            528 => {
                let expected = direct()?;
                if expected > 4 {
                    return Err(UnknownReason::Unsettled("the critical stage"));
                }
                self.reading(subject()?, |r| r.critical_stage)
                    .filter(|v| *v <= 4)
                    .map(|v| flag(u32::from(v) == expected))
            }
            175 | 265 => self.binding(|c| c.skipping_time).map(flag),
            429 => self.reading(subject()?, |r| r.scene_package).map(flag),
            463 => {
                let other = self.observed_reference(query)?;
                self.binding(|c| c.grabbed)
                    .map(|held| flag(held == Some(other)))
            }
            723 => self
                .reading(subject()?, |r| r.item_health)
                .filter(|v| *v >= 0.0),
            254 => self.reading(subject()?, |r| r.playable_race).map(flag),
            332 => self.reading(subject()?, |r| r.dangerous_water).map(flag),
            434 => self.reading(subject()?, |r| r.emotion).map(f32::from),
            435 => self.reading(subject()?, |r| r.emotion_value),
            637 => self.reading(subject()?, |r| r.instant_exit).map(flag),
            638 => self.reading(subject()?, |r| r.friend_state).map(flag),
            642 => self.reading(subject()?, |r| r.bump_direction),
            646 => self.reading(subject()?, |r| r.crash_land).map(flag),
            647 => self.reading(subject()?, |r| r.hasty_land).map(flag),
            654 => self.reading(subject()?, |r| r.bribe_success).map(flag),
            657 => self.reading(subject()?, |r| r.arresting).map(flag),
            676 => self
                .reading(subject()?, |r| r.shout_variation)
                .filter(|v| valid_shout_variation(*v))
                .map(|v| super::single(f64::from(v))),
            680 => self.reading(subject()?, |r| r.activator_height),
            703 => self.reading(subject()?, |r| r.quick_exit).map(flag),
            725 => self.reading(subject()?, |r| r.knocked_state).map(f32::from),
            732 => self.reading(subject()?, |r| r.patrol_queued).map(flag),
            733 => self.reading(subject()?, |r| r.fast_travel).map(flag),
            621 | 683 => {
                let id = subject()?;
                let target = query.function == 621;
                self.reading(id, |r| {
                    if target {
                        r.target_speed
                    } else {
                        r.current_speed
                    }
                })
                .or_else(|| self.providers?.inputs.speed(id, target))
                .filter(|v| *v >= 0.0)
            }
            _ => return self.event_answer(query),
        };
        answer
            .filter(|v| v.is_finite())
            .ok_or(UnknownReason::Fact("the requested activity measurement"))
    }
}

impl ActivityContext {
    pub(super) fn insert_observation(&mut self, parts: &[&str], value: &str) -> Result<(), ()> {
        let id = |s: &str| {
            let raw = u32::from_str_radix(s, 16).map_err(|_| ())?;
            (raw != 0).then_some(FormId(raw)).ok_or(())
        };
        let optional = || {
            if value == "none" {
                Ok(None)
            } else {
                id(value).map(Some)
            }
        };
        let flag = || match value {
            "1" => Ok(true),
            "0" => Ok(false),
            _ => Err(()),
        };
        let number = || {
            value
                .parse::<f32>()
                .map_err(|_| ())
                .and_then(|v| v.is_finite().then_some(v).ok_or(()))
        };
        let nonnegative = || {
            let n = number()?;
            (n >= 0.0).then_some(n).ok_or(())
        };
        let action = |code: &str| {
            code.parse::<u8>()
                // silent-ok: a value that is no action code is the error below
                .ok()
                .filter(|n| (1..=14).contains(n))
                .ok_or(())
        };
        let ctx = &mut self.events_context;
        let repeated = match parts {
            // One atomic invocation, so a partial scenario cannot mix two perk calls.
            ["perk-event", "magic"] => ctx
                .perk
                .replace(super::PerkEvent::MagicSkill(value.parse().map_err(|_| ())?))
                .is_some(),
            [
                "perk-event",
                kind @ ("alchemy" | "tempering" | "skill"),
                arg,
            ] => {
                let keywords = if value == "none" {
                    HashSet::new()
                } else {
                    value
                        .split(',')
                        .map(id)
                        .collect::<Result<HashSet<_>, _>>()?
                };
                let boolean = || match *arg {
                    "0" => Ok(false),
                    "1" => Ok(true),
                    _ => Err(()),
                };
                let event = match *kind {
                    "alchemy" => super::PerkEvent::Alchemy {
                        poison: boolean()?,
                        effect_keywords: keywords,
                    },
                    "tempering" => super::PerkEvent::Tempering {
                        enchanted: boolean()?,
                        item_keywords: keywords,
                    },
                    _ => super::PerkEvent::SkillUse {
                        action: arg.parse().map_err(|_| ())?,
                        object_keywords: keywords,
                    },
                };
                ctx.perk.replace(event).is_some()
            }
            ["frame-seconds"] => ctx.frame_seconds.replace(nonnegative()?).is_some(),
            ["teammates"] => ctx
                .teammates
                .replace(value.parse().map_err(|_| ())?)
                .is_some(),
            ["camera-mode"] => ctx
                .camera_mode
                .replace(value.parse().map_err(|_| ())?)
                .is_some(),
            ["camera-target-height"] => ctx.camera_target_height.replace(number()?).is_some(),
            ["default-class"] => ctx.default_class.replace(id(value)?).is_some(),
            ["used-item"] => ctx.used_item.replace(optional()?).is_some(),
            ["idle-done-once"] => ctx.idle_done_once.replace(flag()?).is_some(),
            ["ignores-crime"] => ctx.ignores_crime.replace(flag()?).is_some(),
            ["assistance", from, to] => ctx
                .assistance
                .insert((id(from)?, id(to)?), flag()?)
                .is_some(),
            ["faction-enemy", faction] => {
                ctx.faction_enemies.insert(id(faction)?, flag()?).is_some()
            }
            [kind @ ("murders" | "attacks" | "stolen-value"), faction] => {
                let readings = match *kind {
                    "murders" => &mut ctx.faction_murders,
                    "attacks" => &mut ctx.faction_attacks,
                    _ => &mut ctx.stolen_value,
                };
                readings
                    .insert(id(faction)?, value.parse().map_err(|_| ())?)
                    .is_some()
            }
            ["magnitudes", actor, effect] => {
                let values = if value == "none" {
                    Vec::new()
                } else {
                    value
                        .split(',')
                        .map(|v| {
                            v.parse::<f32>()
                                .map_err(|_| ())
                                .and_then(|x| x.is_finite().then_some(x).ok_or(()))
                        })
                        .collect::<Result<Vec<_>, _>>()?
                };
                ctx.actors
                    .entry(id(actor)?)
                    .or_default()
                    .magnitudes
                    .insert(id(effect)?, values)
                    .is_some()
            }
            ["permanent", actor, key] => ctx
                .actors
                .entry(id(actor)?)
                .or_default()
                .permanent_values
                .insert(key.parse().map_err(|_| ())?, number()?)
                .is_some(),
            ["legacy-variable", actor, name] if !name.is_empty() => ctx
                .actors
                .entry(id(actor)?)
                .or_default()
                .script_variables
                .insert((*name).into(), number()?)
                .is_some(),
            ["warmth", actor] => ctx
                .actors
                .entry(id(actor)?)
                .or_default()
                .warmth
                .replace(number()?)
                .is_some(),
            ["animation-action", actor] => ctx
                .actors
                .entry(id(actor)?)
                .or_default()
                .animation_action
                .replace(value.parse().map_err(|_| ())?)
                .is_some(),
            ["known-shouts", actor] => {
                let shouts = if value == "none" {
                    HashSet::new()
                } else {
                    value
                        .split(',')
                        .map(id)
                        .collect::<Result<HashSet<_>, _>>()?
                };
                ctx.actors
                    .entry(id(actor)?)
                    .or_default()
                    .known_shouts
                    .replace(shouts)
                    .is_some()
            }
            [
                kind @ ("warning-list" | "killer-object" | "last-idle"),
                actor,
            ] => {
                let actor = ctx.actors.entry(id(actor)?).or_default();
                let field = match *kind {
                    "warning-list" => &mut actor.warning_list,
                    "killer-object" => &mut actor.killer_object,
                    _ => &mut actor.last_idle,
                };
                field.replace(optional()?).is_some()
            }
            [
                kind @ ("planted-explosive" | "rotating" | "aggro-violated" | "broken-lock"
                | "water-object" | "model-addons" | "value-node" | "crime-enemy"),
                actor,
            ] => {
                let actor = ctx.actors.entry(id(actor)?).or_default();
                let field = match *kind {
                    "planted-explosive" => &mut actor.planted_explosive,
                    "rotating" => &mut actor.rotating,
                    "aggro-violated" => &mut actor.aggro_radius_violated,
                    "broken-lock" => &mut actor.broken_lock,
                    "water-object" => &mut actor.water_object,
                    "model-addons" => &mut actor.model_addons,
                    "value-node" => &mut actor.populated_value_node,
                    _ => &mut actor.crime_enemy,
                };
                field.replace(flag()?).is_some()
            }
            ["cell-owners", cell] => {
                let owners = if value == "none" {
                    HashSet::new()
                } else {
                    value
                        .split(',')
                        .map(id)
                        .collect::<Result<HashSet<_>, _>>()?
                };
                self.cell_owners.insert(id(cell)?, owners).is_some()
            }
            ["equipped-spell", actor, source] => {
                let slot = match *source {
                    "left" => super::SpellSlot::Left,
                    "right" => super::SpellSlot::Right,
                    "voice" => super::SpellSlot::Voice,
                    _ => return Err(()),
                };
                self.equipped_spells
                    .insert((id(actor)?, slot), optional()?)
                    .is_some()
            }
            ["infamy", category, faction] => {
                let kind = match *category {
                    "all" => super::Crimes::All,
                    "violent" => super::Crimes::Violent,
                    "nonviolent" => super::Crimes::Nonviolent,
                    _ => return Err(()),
                };
                self.infamy
                    .insert((id(faction)?, kind), value.parse().map_err(|_| ())?)
                    .is_some()
            }
            ["unwitnessed-theft", faction] => self
                .unwitnessed_theft
                .insert(id(faction)?, value.parse().map_err(|_| ())?)
                .is_some(),
            ["last-action"] => self.last_action.replace(action(value)?).is_some(),
            ["active-action", code] => self.active_actions.insert(action(code)?, flag()?).is_some(),
            ["player-knows", form] => self.known_forms.insert(id(form)?, flag()?).is_some(),
            ["collected-note", kind] => self
                .collected_notes
                .insert(kind.parse().map_err(|_| ())?, flag()?)
                .is_some(),
            ["misc-stat", name] if !name.is_empty() => self
                .misc_stats
                .insert(name.replace('_', " "), value.parse().map_err(|_| ())?)
                .is_some(),
            ["speaker", source] => self.speakers.insert(id(source)?, optional()?).is_some(),
            ["crime-aware", victim, actor, crime] => self
                .crime_awareness
                .insert(
                    (id(victim)?, id(actor)?, crime.parse().map_err(|_| ())?),
                    flag()?,
                )
                .is_some(),
            ["wind-speed"] => self
                .wind_speed
                .replace({
                    let v = number()?;
                    ((0.0..=1.0).contains(&v)).then_some(v).ok_or(())?
                })
                .is_some(),
            ["weather-percent"] => self
                .weather_percent
                .replace({
                    let v = number()?;
                    ((0.0..=1.0).contains(&v)).then_some(v).ok_or(())?
                })
                .is_some(),
            ["player-murdered"] => self.player_murdered.replace(flag()?).is_some(),
            ["gore-disabled"] => self.gore_disabled.replace(flag()?).is_some(),
            ["high-process-count"] => self
                .high_process_count
                .replace(value.parse::<u16>().map_err(|_| ())?)
                .is_some(),
            ["real-hours"] => self.real_hours.replace(nonnegative()?).is_some(),
            ["story", owner, index, kind] => {
                let owner = if *owner == "current" {
                    None
                } else {
                    Some(id(owner)?)
                };
                let member = match *kind {
                    "ref" if value == "none" => StoryMember::EmptyReference,
                    "ref" => StoryMember::Reference(id(value)?),
                    "form" => StoryMember::Form(id(value)?),
                    "number" => StoryMember::Number(number()?),
                    _ => return Err(()),
                };
                self.story_owners.insert(owner);
                self.story
                    .insert((owner, index.parse().map_err(|_| ())?), member)
                    .is_some()
            }
            ["resolved-base", who] => self.resolved_bases.insert(id(who)?, id(value)?).is_some(),
            ["actor-sex", who] => {
                let sex = match value {
                    "0" => super::Sex::Male,
                    "1" => super::Sex::Female,
                    _ => return Err(()),
                };
                self.actor_sexes.insert(id(who)?, sex).is_some()
            }
            ["current-location", who] => self
                .current_locations
                .insert(id(who)?, optional()?)
                .is_some(),
            ["editor-location", who] => self
                .editor_locations
                .insert(id(who)?, optional()?)
                .is_some(),
            ["ref-type", who, kind] => self
                .reference_types
                .insert((id(who)?, id(kind)?), flag()?)
                .is_some(),
            ["editor-match", who, location] => self
                .editor_matches
                .insert((id(who)?, id(location)?), flag()?)
                .is_some(),
            ["current-match", who, location] => self
                .current_matches
                .insert((id(who)?, id(location)?), flag()?)
                .is_some(),
            ["link", source] => self
                .links
                .insert((id(source)?, None), optional()?)
                .is_some(),
            ["link", source, keyword] => self
                .links
                .insert((id(source)?, Some(id(keyword)?)), optional()?)
                .is_some(),
            ["alias", quest, index] => self
                .aliases
                .insert((id(quest)?, index.parse().map_err(|_| ())?), optional()?)
                .is_some(),
            ["location-alias", quest, index] => self
                .location_aliases
                .insert((id(quest)?, index.parse().map_err(|_| ())?), optional()?)
                .is_some(),
            ["package-ref", actor, package, index] => self
                .actor_package_refs
                .insert(
                    (id(actor)?, id(package)?, index.parse().map_err(|_| ())?),
                    optional()?,
                )
                .is_some(),
            ["package-ref", package, index] => self
                .package_refs
                .insert((id(package)?, index.parse().map_err(|_| ())?), optional()?)
                .is_some(),
            ["expelled", faction] => self.expelled.insert(id(faction)?, flag()?).is_some(),
            ["sold-stolen"] => self
                .sold_stolen
                .replace(value.parse().map_err(|_| ())?)
                .is_some(),
            ["limb-gone", who, limb] => {
                let code: u8 = limb.parse().map_err(|_| ())?;
                if code > 5 {
                    return Err(());
                }
                self.references
                    .entry(id(who)?)
                    .or_default()
                    .lost_limbs
                    .insert(code, flag()?)
                    .is_some()
            }
            ["skipping-time"] => self.skipping_time.replace(flag()?).is_some(),
            ["grabbed"] => self.grabbed.replace(optional()?).is_some(),
            ["last-mount"] => self.last_mount.replace(optional()?).is_some(),
            ["worn-keyword", who, keyword] => self
                .worn_keywords
                .insert((id(who)?, id(keyword)?), flag()?)
                .is_some(),
            ["spell-keyword", who, slot, keyword] => {
                let source = match *slot {
                    "left" => 0,
                    "right" => 1,
                    "voice" => 2,
                    _ => return Err(()),
                };
                self.spell_keywords
                    .insert((id(who)?, source, id(keyword)?), flag()?)
                    .is_some()
            }
            ["keyword", who, keyword] => self
                .keywords
                .insert((id(who)?, id(keyword)?), flag()?)
                .is_some(),
            ["disabled", who] => self.disabled.insert(id(who)?, flag()?).is_some(),
            ["relationship-rank", who, other] => {
                let rank = value.parse::<i8>().map_err(|_| ())?;
                if !(-4..=4).contains(&rank) {
                    return Err(());
                }
                self.relationship_ranks
                    .insert((id(who)?, id(other)?), rank)
                    .is_some()
            }
            ["combat-match", who, other] => self
                .combat_matches
                .insert((id(who)?, id(other)?), flag()?)
                .is_some(),
            ["combat-keyword", who, keyword] => self
                .combat_keywords
                .insert((id(who)?, id(keyword)?), flag()?)
                .is_some(),
            ["perk-match", who, perk] => self
                .perk_matches
                .insert((id(who)?, id(perk)?), flag()?)
                .is_some(),
            ["location-keyword", who, keyword] => self
                .location_keywords
                .insert((id(who)?, id(keyword)?), flag()?)
                .is_some(),
            ["active-effect", who, effect] => self
                .active_effects
                .insert((id(who)?, id(effect)?), flag()?)
                .is_some(),
            ["package-match", who, package] => self
                .package_matches
                .insert((id(who)?, id(package)?), flag()?)
                .is_some(),
            ["shout-match", who, shout] => self
                .shout_matches
                .insert((id(who)?, id(shout)?), flag()?)
                .is_some(),
            ["crime-gold", who, category, faction] => {
                let crimes = match *category {
                    "all" => super::Crimes::All,
                    "violent" => super::Crimes::Violent,
                    "nonviolent" => super::Crimes::Nonviolent,
                    _ => return Err(()),
                };
                let faction = if *faction == "none" {
                    None
                } else {
                    Some(id(faction)?)
                };
                self.crime_gold
                    .insert((id(who)?, faction, crimes), value.parse().map_err(|_| ())?)
                    .is_some()
            }
            ["apparel-count", who, keyword] => self
                .apparel_counts
                .insert((id(who)?, id(keyword)?), value.parse().map_err(|_| ())?)
                .is_some(),
            ["container-match", who, other] => self
                .container_matches
                .insert((id(who)?, id(other)?), flag()?)
                .is_some(),
            ["faction-rank", actor, faction] => self
                .faction_ranks
                .insert((id(actor)?, id(faction)?), value.parse().map_err(|_| ())?)
                .is_some(),
            ["sight", a, b] => self.sight.insert((id(a)?, id(b)?), flag()?).is_some(),
            ["package-range", a, p, i] => self
                .package_ranges
                .insert((id(a)?, id(p)?, i.parse().map_err(|_| ())?), nonnegative()?)
                .is_some(),
            ["within", a, p, i] => self
                .within
                .insert((id(a)?, id(p)?, i.parse().map_err(|_| ())?), flag()?)
                .is_some(),
            ["cleared", l] => self.cleared.insert(id(l)?, flag()?).is_some(),
            ["location-loaded", l] => self.loaded.insert(id(l)?, flag()?).is_some(),
            ["visible", target, side @ ("back" | "front")] => {
                self.longitudinal_visibility.entry(id(target)?).or_default()
                    [usize::from(*side == "front")]
                .replace(flag()?)
                .is_some()
            }
            ["visible", target, side] => {
                let i = match *side {
                    "right" => 0,
                    "left" => 1,
                    _ => return Err(()),
                };
                self.visible.entry(id(target)?).or_default()[i]
                    .replace(flag()?)
                    .is_some()
            }
            ["furniture-match", who, kind] => {
                // Converter conditions.json, furniture_animation enum.
                let kind = match *kind {
                    "1" => 1,
                    "2" => 2,
                    "4" => 4,
                    _ => return Err(()),
                };
                self.references
                    .entry(id(who)?)
                    .or_default()
                    .furniture_matches
                    .insert(kind, flag()?)
                    .is_some()
            }
            ["entry", who, mask] => self
                .references
                .entry(id(who)?)
                .or_default()
                .entries
                .insert(mask.parse().map_err(|_| ())?, flag()?)
                .is_some(),
            [key, who, component] => {
                let [letter] = component.as_bytes() else {
                    return Err(());
                };
                let i = axis(u32::from(*letter)).ok_or(())?;
                let r = self.references.entry(id(who)?).or_default();
                let field = match *key {
                    "velocity" => &mut r.velocity,
                    "target-linear" => &mut r.linear_target_offset,
                    "target-offset" => &mut r.target_offset,
                    "target-angle" => &mut r.target_angle,
                    "current-angle" => &mut r.current_angle,
                    _ => return Err(()),
                };
                field[i].replace(number()?).is_some()
            }
            [key, who] => {
                let r = self.references.entry(id(who)?).or_default();
                match *key {
                    "scale" => r
                        .scale
                        .replace({
                            let v = number()?;
                            (v > 0.0).then_some(v).ok_or(())?
                        })
                        .is_some(),
                    "turn-direction" => r
                        .turn_direction
                        .replace({
                            let v = value.parse::<u8>().map_err(|_| ())?;
                            (v <= 2).then_some(v).ok_or(())?
                        })
                        .is_some(),
                    "attacked" => r.attacked.replace(flag()?).is_some(),
                    "facing-up" => r.facing_up.replace(flag()?).is_some(),
                    "knocked-down" => r.knocked_down.replace(flag()?).is_some(),
                    "intimidated-by-player" => r.intimidated_by_player.replace(flag()?).is_some(),
                    "walk-speed" => r.walk_speed.replace(nonnegative()?).is_some(),
                    "continuing-package" => r.continuing_package.replace(flag()?).is_some(),
                    "unconscious" => r.unconscious.replace(flag()?).is_some(),
                    "left-up" => r.left_up.replace(flag()?).is_some(),
                    "actor-running" => r.actor_running.replace(flag()?).is_some(),
                    "no-rumors" => r.no_rumors.replace(flag()?).is_some(),
                    "ignore-friendly-hits" => r.ignore_friendly_hits.replace(flag()?).is_some(),
                    "hours-dead" => r.hours_dead.replace(nonnegative()?).is_some(),
                    "last-hit-critical" => r.last_hit_critical.replace(flag()?).is_some(),
                    "light-level" => r
                        .light_level
                        .replace({
                            let v = number()?;
                            ((0.0..=150.0).contains(&v)).then_some(v).ok_or(())?
                        })
                        .is_some(),
                    "package-type" => {
                        let code: i16 = value.parse().map_err(|_| ())?;
                        if code < -1 {
                            return Err(());
                        }
                        r.package_type.replace(code).is_some()
                    }
                    "zone" => r.encounter_zone.replace(optional()?).is_some(),
                    "critical-stage" => {
                        let code: u8 = value.parse().map_err(|_| ())?;
                        if code > 4 {
                            return Err(());
                        }
                        r.critical_stage.replace(code).is_some()
                    }
                    "hit-location" | "killing-limb" => {
                        let code = match value {
                            "none" | "-1" => None,
                            // silent-ok: a value that is no limb code is the error on this line
                            _ => Some(value.parse::<u8>().ok().filter(|n| *n <= 5).ok_or(())?),
                        };
                        let slot = if *key == "hit-location" {
                            &mut r.hit_location
                        } else {
                            &mut r.killing_limb
                        };
                        slot.replace(code).is_some()
                    }
                    "death-cause" => {
                        let code = match value {
                            "none" | "-1" => None,
                            // silent-ok: a value that is no death cause is the error on this line
                            _ => Some(value.parse::<i16>().ok().filter(|n| *n >= 0).ok_or(())?),
                        };
                        r.death_cause.replace(code).is_some()
                    }
                    "weapon-skill" => r
                        .weapon_skill
                        .replace(value.parse().map_err(|_| ())?)
                        .is_some(),
                    "no-bleedout-recovery" => r.no_bleedout_recovery.replace(flag()?).is_some(),
                    "waiting" => r.waiting.replace(flag()?).is_some(),
                    "owns-cell" => r.owns_current_cell.replace(flag()?).is_some(),
                    "group-targets" => r
                        .group_targets
                        .replace(value.parse().map_err(|_| ())?)
                        .is_some(),
                    "poison" => r.poison.replace(flag()?).is_some(),
                    "casting-perk" => r.casting_perk.replace(optional()?).is_some(),
                    "effect-keywords" | "attack-keywords" => {
                        let values = if value == "none" {
                            HashSet::new()
                        } else {
                            value
                                .split(',')
                                .map(id)
                                .collect::<Result<HashSet<_>, _>>()?
                        };
                        let slot = if *key == "attack-keywords" {
                            &mut r.attack_keywords
                        } else {
                            &mut r.effect_keywords
                        };
                        slot.replace(values).is_some()
                    }
                    "effect-skills" => {
                        let values = if value == "none" {
                            HashSet::new()
                        } else {
                            value
                                .split(',')
                                .map(str::parse::<u32>)
                                .collect::<Result<HashSet<_>, _>>()
                                .map_err(|_| ())?
                        };
                        r.effect_skills.replace(values).is_some()
                    }
                    "scene-package" => r.scene_package.replace(flag()?).is_some(),
                    "item-health" => r.item_health.replace(nonnegative()?).is_some(),
                    "playable-race" => r.playable_race.replace(flag()?).is_some(),
                    "level" => r.level.replace(value.parse().map_err(|_| ())?).is_some(),
                    "essential" => r.essential.replace(flag()?).is_some(),
                    "moving" => r.moving.replace(flag()?).is_some(),
                    "sitting" => {
                        let state = value.parse().map_err(|_| ())?;
                        if !valid_sitting(id(who)?, state) {
                            return Err(());
                        }
                        r.sitting.replace(state).is_some()
                    }
                    "sleeping" => {
                        let state = value.parse().map_err(|_| ())?;
                        if state > 4 {
                            return Err(());
                        }
                        r.sleeping.replace(state).is_some()
                    }
                    "guard" => r.guard.replace(flag()?).is_some(),
                    "ghost" => r.ghost.replace(flag()?).is_some(),
                    "crime-victim" => r.crime_victim.replace(flag()?).is_some(),
                    "dialogue" => r.dialogue.replace(flag()?).is_some(),
                    "talked" => r.talked.replace(flag()?).is_some(),
                    "services" => r.services.replace(flag()?).is_some(),
                    "teammate" => r.teammate.replace(flag()?).is_some(),
                    "commanded" => r.commanded.replace(flag()?).is_some(),
                    "allow-world" => r.allow_world.replace(flag()?).is_some(),
                    "left-type" | "right-type" => {
                        let kind: u8 = value.parse().map_err(|_| ())?;
                        if kind > 12 {
                            return Err(());
                        }
                        r.hand_types[usize::from(*key == "right-type")]
                            .replace(kind)
                            .is_some()
                    }
                    "sprinting" => r.sprinting.replace(flag()?).is_some(),
                    "voice-type" => r.voice_type.replace(id(value)?).is_some(),
                    "race" => r.race.replace(id(value)?).is_some(),
                    "interior-cell" => r.interior_cell.replace(id(value)?).is_some(),
                    "container" => r.container.replace(optional()?).is_some(),
                    "ward" => r.ward.replace(value.parse().map_err(|_| ())?).is_some(),
                    "used-type" => r
                        .used_type
                        .replace(value.parse().map_err(|_| ())?)
                        .is_some(),
                    "rotation" => {
                        let mut parts = value.split(',');
                        let mut xyz = [0.0_f32; 3];
                        for angle in &mut xyz {
                            *angle = parts.next().ok_or(())?.parse().map_err(|_| ())?;
                            if !angle.is_finite() {
                                return Err(());
                            }
                        }
                        if parts.next().is_some() {
                            return Err(());
                        }
                        r.rotation.replace(xyz).is_some()
                    }
                    "combat-members" => r
                        .combat_members
                        .replace(value.parse().map_err(|_| ())?)
                        .is_some(),
                    "in-combat" => r.in_combat.replace(flag()?).is_some(),
                    "ignoring-combat" => r.ignores_combat.replace(flag()?).is_some(),
                    "combat-state" => {
                        let state = value.parse::<u8>().map_err(|_| ())?;
                        if state > 2 {
                            return Err(());
                        }
                        r.combat_state.replace(state).is_some()
                    }
                    "dangerous-water" => r.dangerous_water.replace(flag()?).is_some(),
                    "emotion" => r.emotion.replace(value.parse().map_err(|_| ())?).is_some(),
                    "emotion-value" => r.emotion_value.replace(number()?).is_some(),
                    "protected" => r.protected.replace(flag()?).is_some(),
                    "instant-exit" => r.instant_exit.replace(flag()?).is_some(),
                    "friend-state" => r.friend_state.replace(flag()?).is_some(),
                    "bump-direction" => r.bump_direction.replace(number()?).is_some(),
                    "crash-land" => r.crash_land.replace(flag()?).is_some(),
                    "hasty-land" => r.hasty_land.replace(flag()?).is_some(),
                    "bribe-success" => r.bribe_success.replace(flag()?).is_some(),
                    "arresting" => r.arresting.replace(flag()?).is_some(),
                    "shout-variation" => {
                        let code = value.parse().map_err(|_| ())?;
                        if !valid_shout_variation(code) {
                            return Err(());
                        }
                        r.shout_variation.replace(code).is_some()
                    }
                    "activator-height" => r.activator_height.replace(number()?).is_some(),
                    "quick-exit" => r.quick_exit.replace(flag()?).is_some(),
                    "knocked-state" => r
                        .knocked_state
                        .replace(value.parse().map_err(|_| ())?)
                        .is_some(),
                    "patrol-queued" => r.patrol_queued.replace(flag()?).is_some(),
                    "fast-travel" => r.fast_travel.replace(flag()?).is_some(),
                    "target-speed" => r.target_speed.replace(nonnegative()?).is_some(),
                    "current-speed" => r.current_speed.replace(nonnegative()?).is_some(),
                    _ => return Err(()),
                }
            }
            _ => return Err(()),
        };
        if repeated { Err(()) } else { Ok(()) }
    }
}
