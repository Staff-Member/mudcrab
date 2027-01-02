# Conditions

Issues: Mudcrab-Team/mudcrab#580 and Mudcrab-Team/mudcrab#648.

`crates/condition-rules` evaluates a condition list and holds the rules of the condition functions.
`crates/engine/src/conditions.rs` reads the lists from the
[packed records](../converters/packed-world.md) (made from the tables in
[database schema, section 22](../converters/db-schema.md)) and answers the functions from what the
engine knows. [Dialogue](dialogue.md) uses the answers, but nothing in the game shows them yet. Quests
and packages will use the same port.

A list is true, false or unknown. A condition without an answer is never taken as 0. None of the
rules has been compared with the running game.

## What the engine can answer

| Question | Source |
| --- | --- |
| Base record, race, sex, voice type, keywords | Record of the actor, through its templates; for a keyword also its race |
| Cell, worldspace, location and its keywords | The place where the reference was authored |
| Place of the player | The active space and the body of the player. The camera that flies has no player |
| Global, form list | Their records; `GameHour` and `GameDaysPassed` follow the game clock |
| `GameDay`, `GameMonth`, `GameYear` | Their records, until the first midnight |
| Regions of the cell of the player, height data of a worldspace | The cell (`cell_regions`) and the worldspace (`MHDT`) |
| Unique, may fly | The record of the actor and the flags of its race. A race that can fly has no answer |
| Locked, open, map marker | Script state, then the placed reference. Nothing in the engine opens a door |
| Worn items with a keyword | "None" for an actor that cannot have such armor: inventory, outfit, skin, scripts and aliases |
| Damage of an object | None, because the engine damages nothing yet |
| Loading screen between two places | "No", because no condition is asked there (IsPlayerMovingIntoNewSpace, 12504) |
| Number, or yes or no, in package data | The input of the package, then the one of its template (GetNumericPackageData, 24711) |
| Reference in package data | The same input: a named reference, a linked one, a quest alias or the actor itself |
| Hour | Game clock |
| Disabled | Script state, then the authored flag or the enable parent |
| Faction rank | Script state, then the record of the actor, through its templates |
| Item count | The inventory of the actor or container, plus what scripts added |
| Perk, spell | Record of the actor, through its templates; for a spell also its race |
| Level, child, essential, ghost | Records of the actor and its race, through its templates |
| Number of dead actors of a record | 0, as long as nothing in the engine kills |
| Relationship and association | `RELA` record of the two actors. Without one the rank is 0 |
| Linked reference, location reference type | The placed reference (`XLKR`, `XLRT`) |
| Number stored for a keyword of a location | 0, as long as no script can store one |
| Combat target | A selected opponent or a confirmed empty selection from the actor or scenario. Unobserved selections stay unknown |
| Pathing speed | In WALK, the player’s requested velocity and current horizontal velocity supply separate speeds. A driven actor uses its requested speed for translation once active |
| Pathing angles | Supplied per axis by the path controller or a scenario. Speed alone leaves the angles unknown |
| Sneaking, sleeping, sitting, riding, flying, casting and talking | Actor readings where supplied, with [conversation](dialogue.md) memory for the player |
| Scene, crime gold | "No" and 0, because the engine plays no scenes and has no crimes yet |
| Distance and height | The authored places, within one interior cell or one worldspace |
| Weather | The weather that the engine draws, without transitions |
| Aggression, confidence, energy, morality, mood, assistance | `AIDT` of the actor, unless one of its abilities changes the value |
| Skills of the player | The record of the player, for a character at level 1 |
| `Variable01` to `Variable10`, `WaitingForPlayer` | 0, because no script can set one yet. That they start at 0 is unverified |
| Part of the health, magicka or stamina that is left | All of it, as long as nothing damages a living actor |
| Undead | The keyword `ActorTypeUndead`. The player never is |
| Magic effect, its keyword, spell that works on an actor | The abilities of the actor, of its race and of its perks, because no spell is cast yet |
| Current package, and what it allows or offers | None, because the engine runs no packages yet |
| Guard | The faction `IsGuardFaction` (00086EEE) among those of the actor, also through its templates |
| Item in a hand, equipped spell or shout | None, because the engine puts nothing into a hand yet |
| Equipped item | "No", also for clothes that the actor does not have |
| Kind of the used furniture | "No" for an actor that does not sit |
| Tempering an enchanted item | "No", because the engine has no tempering yet (EPTemperingItemIsEnchanted, 23512) |
| Reference types of a location, and how many of them live | `LCSR` and `ACSR` of the location, and the placed references |
| Random number | A generator with a seed from the caller |
| Dead | The flag "starts dead" of the placed actor. The player is alive |
| Quest stage, quest running, quest completed, quest alias | Script state, then the start of a new game ([quests](quests.md)) |
| Not in an alias (GetIsAliasRef) | Also the authored fill: an alias for one actor or reference never holds another, whether the quest runs or not. Nobody is in an alias that the quest does not have, because the function is 1 only for the reference that is assigned to the alias (GetIsAliasRef, 10888). In a quest that starts with the game and that no script changed, an alias with only match conditions does not hold a reference that fails them in a new game |
| Script variable of a quest or a reference | The property in the record, then the value in the converted script, while no scripts are attached to the owner. A reference comes before its base record |

These cases have no answer:

- An actor that a leveled list picks, because the engine does not record the choice. `GetIsID` has an
  answer: it compares the record that was placed, not the picked one. This has not been checked in
  the game.
- The place where the player was put at first, and the date after the first midnight.
- A reference whose enable parent was enabled or disabled by a script.
- The number of living references of a type when one of them is disabled.
- A quest that starts with the game, when it is not certain that all its aliases can be filled.
- An alias with a fill that the engine does not follow, such as match conditions or a story event.
- An item that a leveled list, the outfit or, for a dead actor, the death item can add.
- An item that an actor carries and could wear or hold. It is open whether worn items count.
- A faction, a keyword or an item that an alias of a running quest can give, unless the record of the
  actor has the faction or the keyword already ([quests](quests.md)).
- The level of an actor that follows the level of the player. It is open how the game rounds it.
- The number of dead actors when a corpse of the record is placed. It is open whether it counts.
- Whether the player walks or sprints.
- The skills of every actor but the player, and the other actor values, unless a script set the base.
- An actor value that an ability changes.
- Clothes that an actor has. It is open which of them the actor wears.
- The data of story events, and package data that asks for any object of a kind.
- A script variable of a quest or a reference (or its base record) that already has attached scripts.

The answers "nothing goes on" describe this engine and not the original game, where some actors are
busy from the first moment. A system that makes actors act has to give its state to `EngineFacts`.

The keywords of a race count for its actors. The pages of the wiki do not say so for `HasKeyword`, but
the page of the race (24677) calls them the keywords of all its actors, and the page of
`GetIsCreature` (23364) uses `HasKeyword` for a keyword of this kind. The records agree: conditions ask
actors for keywords that only races have.

Who is a guard comes from the records. The default objects name `IsGuardFaction` as the faction of
guards (`GFAC`), and its own name says that it "makes an actor a guard". A bit in `CLAS/DATA` looks like
another answer, but the guards of the cities have the class of a soldier, which does not have it.

`GameDaysPassed` starts at the whole number in its record. The fraction is the time of the day, as the
wiki says for the same number in scripts (GetCurrentGameTime - Utility, 25107).

The inputs of a package follow after `PKCU`: every input with its kind (`ANAM`) and its value, and then
the number of each one (`UNAM`). `XNAM` ends them. All 7,633 packages of the measured pack agree with
that. A condition names an input by its number, and only the conditions of the package itself can ask.
The numbers for the kinds of a target are the ones of xEdit.

The persistent cell of a worldspace claims the place 0, 0 as well as the cell that is really there. A
reference that stands there is in the other one.

Two actors without a relationship record are acquaintances, rank 0. The page of the function does not
say so, but [the page about disposition](https://en.uesp.net/wiki/Skyrim:Disposition) names it as the
default.

Run-on comes first and the swap after it. Run-on target makes the subject the target. For the combat
target, the target is the original subject. A linked reference, and what an alias, package data or
event data holds, has no target. The swap needs both a subject and a target. When one is missing,
nothing changes places and the condition goes on. A comparison operator without a meaning passes.

A first parameter for a reference that is empty stands for the target, after run-on and swap. The wiki
says so for `GetRelativeAngle` (11445), and Mudcrab does it for every function. It does not apply with
the flags for aliases and package data. Without a target the condition has no answer. None of the
rules in these two paragraphs has been checked in the game.

The flags for aliases and package data say how to read a parameter that names a reference. They have
nothing to change for a function without a parameter, or for a parameter that is the number of an alias
anyway. For `GetWithinDistance` with package data the second parameter is an input as well: all 26
uses in the measured pack hold a small whole number there, which would make no sense as a distance.

For `GetIsReference` (Creation Kit wiki revision 10921), a present subject cannot
be identical to a known empty reference slot. The same comparison applies to an
empty quest alias and to a package input that is known to have no reference
(`IsNullPackageData`, revision 12460). This is an inference from the documented
identity test. Missing package data and an absent subject remain unanswered.

For `IsLinkedTo`, Mudcrab follows the reference equality described in the Creation Kit
wiki (revision 12433). A missing link yields None (`GetLinkedRef`, revision 25191).
We infer that a known empty reference alias equals a known absent link, and differs
from a populated link. This case still needs in-game confirmation. An unresolved
alias, unavailable link lookup or missing subject leaves the comparison unanswered.
This rule does not apply to distance or location comparisons.

An empty alias is not the location of a reference that has one, and not the subject itself. It is
open how the game compares it with a reference that has no location either.

The answers about quests describe the start of a new game, until a script changes the quest. The
engine does not run quest scripts by itself. The place of a reference is the authored one, also after
something moved it.

Conditions that ask about an alias or a script variable of "the" quest need to know which quest that
is. The lists do not name it. It is found from the record that holds the list:

| Record | Quest |
| --- | --- |
| `QUST` | The record itself |
| `INFO` | `DIAL/QNAM` of its topic. The topic comes from the table `info_topics` |
| `PACK` | `QNAM` in front of `PKCU`. Later ones are inputs of the package template |
| `SCEN` | The last `PNAM`. Earlier ones are packages of its actions |

Other records have no quest. A pack from an older converter has no `info_topics`, and one from the
legacy reader has it empty: the quest of a dialogue line is unknown then.

## Object classes and placement

The following revision numbers refer to the Creation Kit wiki. `GetIsObjectType` (10918) compares
the type of the base record with the numeric parameter. The type numbers follow `GetType - Form`
(25329), an inference for condition parameters. Unmapped types give no answer. `IsCarryable`
(23601) tests the class alone, including all lights. `HasSameEditorLocAsRef` (11862) compares
placed locations, optionally at their nearest ancestor with the requested keyword.

`GetRelativeAngle` (11445) subtracts the target rotation from the subject rotation on the chosen
axis and wraps in degrees. `GetHeadingAngle` (10813 and 25162) measures the clockwise turn from
the subject toward the target in one coordinate space. Coincident horizontal positions and the sign
of an exact half turn are unresolved. Rotations come from the placement in radians. The player's
current rotation is unavailable. A player with a known position can still be the heading target.

IsOwner (12478) reads only the owner on the reference. An omitted argument tests for an absent
owner. IsNullPackageData (12460) handles linked references on the actor running the package.
A lost link stays unknown. Object lists need live package data.

## View and relationship queries

HasLoaded3D (Creation Kit wiki 11833 and 25388) reads the set of streamed references with
validated drawable models when the question is asked. A hidden model still counts. A pending
model does not. Player bodies use another path and stay unknown. IsPC1stPerson (12480) uses
the active controlled camera. Walking is first person and free flight is not. Without a live
snapshot these queries stay unknown, including in the offline pack measurement.

GetLowestRelationshipRank (11023) takes the minimum over the actor's defined pairs. Zero is
the answer for an empty set. Script ranks replace the authored ranks for the corresponding
base records. An incomplete relationship index or multiple changed references for one partner
leave the result unknown.

## Optional runtime providers

A Bevy plugin can insert a `conditions::RuntimeConditions` resource. A tool can instead use
`EngineFacts::with_providers`. Registration is per function number and rejects built-ins and
duplicates. No providers are installed by default. The built-in coverage count is unchanged.

Each callback receives a `condition_rules::RuntimeQuery` with the resolved scope, two original
parameters and their alias and package flags. It must check the inputs it needs and return a
finite number or an explicit `UnknownReason`. The evaluator handles the comparison, globals and
list operators. A missing registration or a nonfinite result leaves the condition unknown.

Capture immutable data by value. Remove and register a provider again when publishing a new
snapshot. A captured `Moment` keeps the old registry. Sharing mutable data inside a callback
would bypass that guarantee. Providers can run on a worker thread and must be thread safe.

The synthetic SQLite tests in `conditions/tests/runtime.rs` exercise parameter transport for 32
extension numbers, independent of game content. They do not establish the meaning of any of
those functions. When a built-in takes over a number, move its case to the built-in tests.

## Typed provider inputs

A plugin can publish snapshots through `RuntimeConditions::inputs_mut()`. A registered callback
takes priority over a typed reader. The following numbers are Creation Kit wiki revisions.

* `set_graph` replaces the named variables of one reference. Names match exactly. GetGraphVariableInt
  (23107) accepts integers and booleans, GetGraphVariableFloat (23548) accepts floats and
  GetIsInjured (10914) reads the boolean Injured. An unknown variable or a type mismatch stays
  unknown. An explicit Speed wins over the live ActorDrive speed. Using that movement input for
  Speed is a Mudcrab convention inferred from GetAnimationVariableFloat (25074) and List of
  Animation Variables (23193). It does not measure displacement.
* `set_inventory` takes a complete snapshot for one actor or container. GetKeywordItemCount
  (10963) sums the sizes of matching stacks. An empty inventory gives zero. Omit incomplete
  inventories. For a graph that is no longer current, call `set_graph` with an empty map. An
  inventory has no removal of its own: call `remove_reference`, which forgets every reading of
  the reference, and publish the ones that are still current again.
* `set_calendar` anchors GetDayOfWeek (10623) to the weekday at the start of the clock. In a
  live world the GameClock supplies elapsed midnights. Tools without a clock use the supplied
  midnight count. No starting day is assumed.

The fixed offline pack measurement supplies no inventory, graph or calendar observations.

## Inventory records and script changes

For GetKeywordItemCount (Creation Kit wiki 10963), a supplied complete inventory takes
precedence for that holder only. Otherwise the engine considers distinct candidate records
from the inventory, outfits, death items, quest gifts and script changes. It asks the item
counter once per matching record. An unresolved matching leveled item or wearable leaves the
result unknown. A callback takes priority even when it reports missing information.

CanPayCrimeGold (8214) compares carried gold with the existing crime total for the actor and
optional faction. The current engine records no crimes. A known empty wallet can cover a zero
balance. A missing wallet, missing actor or undecodable faction gives no answer.

## Console commands

`ConditionCoverage` counts the conditions of the pack whose function the evaluator has, and names
the most frequent other functions.

`EvaluateConditions <record id> [subject id] [target id] [quest id]` answers every list of a record
and names each condition without an answer. The ids are hexadecimal, and `-` means none. Without a
subject the player is asked. The quest defaults to the one that the record belongs to. The
conditions of perk effects are not included, because they need the actors of their entry point.

### Actor snapshots

IsOverEncumbered (734) uses the comparison in IsOverEncumbered - Actor (25487) with the
current InventoryWeight and CarryWeight supplied together. Equality is within capacity.
This is a compatibility rule based on the wiki's Classic example. The newer condition
page (26370) documents the boolean result.

GetCurrentAIProcedure (143, revision 26313) consumes condition codes from an adapter.
A temporary package takes precedence. Missing observations remain unknown. A known
absent process or invalid selected code gives -1. No procedure names or internal package
numbers are inferred from the codes.

### Location alias counts

GetLocAliasRefTypeAliveCount and GetLocAliasRefTypeDeadCount (Creation Kit wiki
revisions 11003 and 11004) count references assigned to the specified editor
location. Mudcrab infers zero for a confirmed empty location alias because no
editor location can match. The wiki does not specify this edge case. An unknown
alias, a missing quest or reference type, and a filled location with no count
remain unanswered.

### Relationship direction

For HasAssociationType and HasFamilyRelationship (11796 and 11811), Mudcrab
infers that a known empty actor alias means anyone, following the optional actor
in the corresponding Actor methods (25358 and 25361). This mapping between the
script and condition interfaces still needs live confirmation. Search both roles
in the authored pairs. A missing alias observation or incomplete relationship
index leaves the answer open. A supplied actor still selects only that pair.


HasParentRelationship (11853) reads the parent role in a Relationship (14849). The first
actor in the record has that role even if its ID sorts last. This checks the direction of
the authored pair, which can also describe a hierarchy outside a family. Unresolved actors,
empty aliases, package inputs and incomplete relationship data leave the answer open.

### Equipped spells

Use `set_spell` to publish the casting and delivery types of a spell in an actor's left hand,
right hand or voice slot. Pass `None` on unequip. Only occupied slots with supplied metadata
answer 571 and 572. The XML gives no result for an empty slot. Hand item type and spell keyword
queries use the same snapshot. Missing keyword data stays unknown. The existing restriction on
the ambiguous HasEquippedSpell condition still applies.

The Creation Kit XML sources are GetCurrentCastingType (10590), GetCurrentDeliveryType (10592),
GetEquippedSpell - Actor (25137) and GetEquippedItemType (10686).

### Replaying observations

Add one or more observations at the end of an `EvaluateConditions` command. They apply
only to this call. All reference IDs are nonzero hexadecimal numbers. Event selectors and
action codes are decimal. Boolean values are 0 or 1. For example, this synthetic invocation
binds the opponent of reference 200 to 201, reports that 201 detects 202, and identifies
the reference in event slot 7 as 202.

```text
EvaluateConditions 38D 200 combat.200=201 detected.201.202=1 event.7=202 speaking.202=0
```

Use `attack-desire.FROM.TO=2.5` for a finite numeric GetShouldAttack reading.
The two actor IDs are ordered. This reading supplies no hostility or detection flag.

The other accepted forms are `hostile.FROM.TO=0`, `action.ACTOR=3`, `last-hostile=ACTOR`
and `dual.OWNER=1`. Repeated observations and malformed values fail the command.
No command initiates combat, modifies an actor or writes a save. The event slot supplies
a run-on reference. In a condition list without an owning quest it is also that member of
GetEventData. It does not invent numeric story event data.

A caller can attach a `ConditionScenario` with `EngineFacts::with_scenario`. Supply
observations for one evaluation context only, especially for effects and camera paths.
Explicit registered callbacks retain priority. Omitted measurements stay unknown.
Camera clearances use a named target or an explicit camera event target and are in game units. Legacy quest variables
require a separate observation because the old command is deprecated. The reported
clothing value, attack desire and intimidation capability are external observations.
The reader implements no formula for these values. Dialogue speech must be distinguished
from scene playback. Shared crime faction compares two known memberships, a tentative
interpretation in wiki revision 22818. A dual cast flag describes the observed effect
on its owner and does not model the aimed-delivery discrepancy in revision 23211.

The query sources and their Creation Kit XML revision numbers are listed beside each
reader in `conditions/scenario.rs`. Scenario results are separate from the fixed pack
measurement below.

For a single camera event, `camera=200 clearance.200=0,50,-,120 distance=23.5` supplies a
target, distances to obstacles on its right, left, back and front, and a separate target
distance. A dash omits a measurement. Use decimal `camera-action`, `projectile`, `delivery`
and `casting` codes from the same event. GetVATSValue (11623) supports distance selector 4
and compares selectors 6, 18, 19 and 20 to the second parameter. The selector numbers come
from the converter's `vats_function` enum. Other selectors remain unresolved.
MenuMode (13129) has no documented consistent value and stays unknown.

### Replaying the clock and player view

Record the three readings in the same paused session. Supply them as trailing arguments
to `EvaluateConditions` or as a separate measurement scenario. A synthetic example is
`weekday=6 hour=18.25 first-person=0`.

- GetDayOfWeek (10623) supplies an integer from 0 for Sunday to 6 for Saturday. This
  reading applies directly to the observed moment without establishing a calendar epoch.
- GetCurrentTime (10618) supplies a decimal hour from 0 up to but excluding 24. The
  clock, GameHour and elapsed time calculations share this reading. It leaves the
  simulated count of elapsed days unchanged. A displayed value may be rounded.
- IsPC1stPerson (12480) supplies 1 for first person and 0 otherwise, regardless of subject.

The numbers in parentheses identify Creation Kit XML revisions. Supplying these values
does not load the rest of the save. Keep observations out of the fixed starting benchmark.

### Replaying actor readings

Bind every observation to the placed actor it came from. For example, a synthetic reading is
`injured.200=1 diseased.200=0 procedure.200=-1 clothing.200=35.5 load.200=10,10`.
The actor ID is hexadecimal. Injury and disease are boolean, procedure ranges from -1 to
54, and clothing value ranges from 0 to 100. A load pairs inventory weight with carry
weight in that order. Displayed weights may be rounded, so omit the pair if rounding
makes the comparison uncertain.

Omit a query with no reply. Match each reply by its label, since an unanswered query
can precede another query in the same batch. A direct disease observation supplies no
spell identities. If a complete list of sources disagrees with it, the result is unknown.
Other actors retain their own live inputs.

### Reference and inventory observations

| Example | Scope |
| --- | --- |
| `loaded.200=1` | Explicit HasLoaded3D flag for this reference. A player flag can be supplied independently of streamed models. |
| `relation.200.201=3` | GetFactionRelation from the first actor to the second. Codes 0 through 3 mean neutral, enemy, ally and friend respectively. |
| `range.200.201=31.25` | GetDistance from reference 200 to 201 in game units. Camera distance remains independent. |
| `replaced.200.left=-1 replaced.200.right=3` | GetReplacedItemType for each hand. A reported -1 is distinct from an omitted hand. |
| `member.200.131=0` | Direct GetInFaction result for this actor and faction. The rank remains independent. Without a reading a negative rank is no membership, unless an alias of a running quest gives the faction. |
| `dead.200=0` | GetDead for this actor, overriding the initial state. |
| `base-av.200.Health=80` | GetBaseActorValue before modifiers. A separate current reading takes precedence for GetActorValue. |
| `av.200.Health=17.5` | Current modified value. Names use the engine's actor value table. The base value is unchanged. |
| `intimidatable.200=0` | Whether the player can intimidate this actor. |
| `inventory.200.170=3,1` | Three carried copies and one worn copy of one item. |
| `equipped.200.170=1` | Direct GetEquipped result for one item. |

The relation reading leaves hostility, detection and the reverse direction
unspecified. See Creation Kit wiki GetFactionRelation (10723) and HasLoaded3D
(11833).

IDs are hexadecimal. Supply separate counts only when both quantities are
known. A total alone cannot establish how many copies are worn. The existing
rules still leave worn-item counting unsettled and expand form lists before
looking up each member. Omitted measurements retain the usual lookup.

Creation Kit wiki revisions used here include GetDistance (10653), GetActorValue
(23311), GetIntimidateSuccess (23188), GetItemCount (10930) and GetEquipped
(24024). The latter documents a left-hand limitation.

The actor value lookup also accepts DamageResist (39), Paralysis (53),
WardPower (63), LastBribedIntimidated (90), DragonRend (153) and Grabbed
(161). The numbers follow the [CommonLibSSE-NG actor value enumeration](https://github.com/CharmedBaryon/CommonLibSSE-NG/blob/main/include/RE/A/ActorValues.h).
GetActorValue and GetBaseActorValue accepted these names in the console.
Each observation covers one actor and one value. A current reading alone
does not establish its base.

### Quest observations

Use `stage.abc=30 done.abc.10=0 done.abc.30=1 running.abc=0` to supply
individual facts for hexadecimal quest ID `abc`. Stage numbers are decimal.
Each fact overrides only its own query. Missing values follow normal quest
lookup. A skipped stage can be below the highest completed stage. Stage zero
can mean no stage has run, so supply its completion flag separately. The
parser rejects duplicate facts, completed stages above the reported highest
stage and an explicit false flag for a positive highest stage.

For an untouched quest with a readable start record and an unresolved
required alias, compare the idle and started states. Use a stage answer
only if both agree. A start-up stage of zero leaves the highest stage at
zero either way, but its completion flag can still be unknown.

See Creation Kit wiki GetStage (revision 11519), GetStageDone (23276),
ShowQuestStages (15882) and GetQuestRunning (11402).

### Activity and reference bindings

Use `RuntimeConditions::inputs_mut().activity_mut()` to publish an
`ActivityContext` for one moment. Its reference map stores `ReferenceActivity`
by placed ID. Replace the context when the package, camera event or interaction
changes. Captures share unchanged data and retain their previous state after
updates. Removing a reference also removes incoming sight, opponent, container,
mount, event and alias links. An explicit activity scenario selects a separate
activity snapshot. A registered callback still takes priority.

The following synthetic inputs can be used with `EvaluateConditions` or
the offline measurement. Reference, package, quest and location IDs are
hexadecimal. Input numbers, masks and codes are decimal. Boolean fields
accept 0 or 1. Missing observations remain unknown.

| Example | Meaning |
| --- | --- |
| `alias.333.1=201 location-alias.333.2=222` | Reference and location fills for separate quest slots. |
| `package-ref.444.1=201 within.200.444.75=1` | An input reference and an independent location test for actor 200 on package 444. |
| `package-range.200.444.75=64` | Distance in game units from subject 200 to the resolved center of package 444 input 75. Supply this each time the center changes. |
| `sight.200.201=1 container.200=201` | Sight from the first actor to the second reference and the container holding reference 200. |
| `cleared.222=0 location-loaded.222=1` | Independent location flags. |
| `camera=201 visible.201.right=0 visible.201.left=1` | Visibility on each side of this camera target. |
| `velocity.200.Z=-4 target-offset.200.Z=15` | Individual X, Y or Z readings in the producer's coordinates. |
| `current-angle.200.Z=-10 target-angle.200.Z=5` | Current and requested pathing angles. |
| `current-speed.200=4 target-speed.200=9` | Measured and target pathing speeds, both nonnegative. |
| `last-mount=200 used-type.200=4 ward.200=2 entry.200.65536=1` | Mount identity, form type of the used item, ward code and exact entry mask test. |
| `spell.200.right=1,2` | Casting and delivery codes of an occupied left, right or voice slot. |
| `graph-float.200.Rate=0.25 graph-int.200.Index=-1 graph-bool.200.Injured=0` | Named values from an existing snapshot. These inputs never execute game commands. |

Use `none` for a known empty alias, package reference, container or last
mount. For example, `container.200=none` answers false for a specified
container. Empty aliases follow the rules of the individual query, including
the reference comparisons described above.

The other reference keys take the form `key.200=value`. Integer codes are
`emotion`, `shout-variation` and `knocked-state`. A console observation of
`shout-variation.200=-1` returns -1 for that actor. Omit the key when the
console supplies no reading. Finite numeric readings
are `emotion-value`, `bump-direction` and `activator-height`. Boolean readings
are `dangerous-water`, `protected`, `instant-exit`, `friend-state`, `crash-land`,
`hasty-land`, `bribe-success`, `arresting`, `quick-exit`, `patrol-queued`
and `fast-travel`.

GetLOS requires an actor target when the caller is a non-player actor (10975).
Mudcrab infers false for that caller when a quest alias or package slot is
confirmed empty. An unavailable binding remains unknown. This inference does
not cover the player, who can test non-actor targets.

The converter's condition table supplies the argument shapes. See the
Creation Kit wiki GetLOS (10975), IsProtected - ActorBase (25494),
IsCleared - Location (25411), GetCurrentCastingType (10590) and
GetCurrentDeliveryType (10592). The converter's actor and dialogue schemas
identify protection on an actor base and on a quest alias. A possible alias
grant prevents inferring false from an unset base flag. For functions with
only category pages or no documented algorithm, these inputs carry
observations. They do not calculate pathfinding, visibility, bribery or
interaction outcomes from unrelated properties. A missing input can move a
call from the unimplemented category to a more specific unknown reason.
Only a reduction in total unanswered calls counts as additional answers.

### Story event members

Use `package-ref.200.444.1=201` for input 1 of package 444 while actor 200
runs it. Within a scenario or live snapshot, actor-specific observations
take precedence over shared package inputs. Both reference resolution and
null checks use the same binding, including explicit `none`. A caller without
an identified package owner can use only the shared observation.

When a quest's observed running state differs from its initial state, the
initial reference and location aliases are stale. An explicit observation or
script binding still applies. A running flag alone cannot identify the new fill.

When a run-on is known to find nothing, the condition fails, whatever the comparison is: `== 0` fails
too. That covers a quest alias, package data, event data, a linked reference and a combat target. A
reference that is known not to be an actor has no combat target. About a hundred functions are asked
all the same, such as GetGlobalValue, GetStage and GetEventData. They say nothing about a reference.
`RUN_WITHOUT_SUBJECT` in `crates/condition-rules/src/functions.rs` lists them. This rule has not been
checked in the game.

A binding that is not available is something else, and so is a list that is asked without a subject.
Both leave the condition without an answer.

GetFactionRank (10718) gives -1 for a subject that is not an actor.

Runtime snapshots can supply directed distances and signed faction ranks.
The scenario key `faction-rank.200.131=-1` names a single actor and faction.
A direct membership observation is independent of a rank. Distances must
be finite and nonnegative. Even the largest finite float is preserved for
the measured pair. No range is inferred for another pair or direction.

For a spawned reference, `resolved-base.FF000001=111` supplies the chosen
base identity and `actor-sex.FF000001=1` supplies the observed sex (0 male,
1 female). These readings leave the authored record and template chain intact.
Use `current-location.200=106` and `editor-location.200=107` independently.
Both follow parent locations for containment and accept `none`. Moving does
not change editor placement. A single `ref-type.14.106=0` answers only the
specified reference and location reference type. A missing player placement
does not establish a negative tag reading. See Creation Kit revisions 10911,
10922, 23300, 25120 and 23134. Refresh session-only IDs after loading a save.

An observed `resolved-base.FF000001=111` can supply template traits for a
temporary actor. A verified NPC base also supplies the actor identity for
relationship records, IsActor (12191) and IsUnique (12606). If the NPC and
its base-data template disagree about uniqueness, the result stays unknown.
A known race without the flight flag rules out flight. These lookups do not
supply a sitting state, movement state or current package.
For an actor without a placement, the existing undead
keyword rule requires both that identity and the observed keyword. It
cannot establish whether a script reanimated the actor. `ghost.200=1`
supplies the separate GetIsGhost reading. An explicit `voice-type.FF000001=101` or `race.FF000001=100`
overrides that trait. The base supplies no placement. A measured
`interior-cell.FF000001=28` supplies the current cell and its location and
means the actor is indoors with no exterior worldspace. Editor location
queries still use the original placement.

`perk-match.14.121=1` and `location-keyword.14.103=0` answer only the
named actor and operand. Refresh location comparisons when changing cells.
`sprinting.14=0` gives no movement speed and leaves IsMoving independent.

The actor flags `dialogue.200=0`, `talked.200=1`, `services.200=0`,
`commanded.200=1`, `teammate.200=0` and `allow-world.200=1` are independent.
A past conversation does not imply an active one. `active-effect.200.103=1`
answers HasMagicEffect only for the given effect and actor.

`left-type.200=5` and `right-type.200=5` give the observed hand types
(GetEquippedItemType, revision 10686). Codes range from 0 through 12.
Direct hand types take priority over casting metadata for equipment checks.
A weapon can still return a positive SpellHasKeyword comparison. Only a
reading for that keyword or a known set of spell keywords settles that check
when the hand type is supplied.
Replacing a spell clears the old hand type and spell keyword readings for
that slot. Voice slots do not change hand types.

`package-match.200.124=0` and `shout-match.200.130=0` exclude only the
specified package or shout. Neither reading identifies the actual selection.
`guard.200=0` and `crime-victim.200=1` are independent actor facts.
Use `crime-gold.200.all.none=0` for an omitted faction and
`crime-gold.200.violent.131=9` for a faction-specific bounty. Each of
`all`, `violent` and `nonviolent` is measured separately.

`apparel-count.200.103=2` is the exact WornApparelHasKeywordCount result
after the exclusions in revision 23314. A zero count can coexist with a
positive WornHasKeyword test on an excluded item.

`sitting.200=3 sleeping.200=0` describes an actor who is seated and awake.
GetSitting accepts 0 through 4 and mount states 11 through 14. States 1 and
11 do not occur for the player (Creation Kit wiki revision 23326).
GetSleeping accepts 0 through 4 and tracks the actor's sleep state separately
from the player sleep menu (11496). Sitting alone cannot identify furniture.
`furniture-match.200.1=1` supplies one IsFurnitureAnimType comparison.
The converter's `furniture_animation` enum uses 1 for Sit, 2 for Lay and
4 for Lean. Each reading applies to one kind and actor. Entry direction
uses the separate `entry` observations.

Combat participation, combat state and target identity each have a reading. An
opponent alone also answers IsInCombat and GetCombatState with 1. An explicit
`in-combat` or `combat-state` goes before that.
For example, `in-combat.14=1 combat-state.14=1 combat.14=none` represents
a player in combat with no selected opponent. GetCombatState accepts 0
(inactive), 1 (in combat) and 2 (searching). For IsInCombat with a nonzero
argument, `ignoring-combat.14=1` excludes an ignored fight. An active fight
without that observation leaves the filtered test unknown. See Creation Kit
wiki revisions 10538, 23447 and 23448.

`combat-match.200.201=0` records one directed IsCombatTarget test.
A current opponent supplies a positive match. Other targets can still be
present. `combat-keyword.200.131=1` records a target keyword test for actor
200. Supply these readings after setting the live opponent. Replacing it
invalidates the old readings. `combat-members.200=2` supplies
GetCombatGroupMemberCount (709) independently of GetGroupMemberCount (415).
See Creation Kit wiki revisions 23569, 23567, 23568 and 10803.

`last-hostile-match.200=0` rules out one actor without identifying the last
hostile actor (12421). `rotation.14=0,0,185` supplies current X, Y and Z
angles in degrees for comparisons such as GetRelativeAngle (11445).

`editor-match.14.106=0` and `current-match.14.106=1` record independent
containment checks. Each applies to one reference and one location, including
when a filled location alias supplies that location. Neither identifies an
exact location or resolves an empty alias (10901, 22895 and 23300).
A negative containment test rules out sharing the other reference's known
location at the comparison level (11862, 11863 and 12393). For a keyword
comparison the exclusion must cover the matching parent. A positive test
alone cannot distinguish a child from its parent.

Use `level.200=24 essential.200=1 moving.200=0` for independent actor
readings. Movement alone gives no speed. A positive `worn-keyword.200.131=1`
establishes a match without identifying how many items qualify (18055,
23314). The test `spell-keyword.200.right.131=0` applies to one keyword
at one casting source (16048). Other sources are `left` and `voice`.

Use `keyword.200.131=0` for an individual HasKeyword result and
`disabled.200=1` for the effective GetDisabled state. A negative
`container-match.200.201=0` excludes only container 201. It leaves other
containers open. The pair test takes priority over a container binding
in the same snapshot. Use `relationship-rank.200.201=-2` for a measured
GetRelationshipRank result from -4 through 4 (Creation Kit wiki 11441).
It applies only in the observed direction, independently of faction rank.
Removing a reference clears its readings and both directions of actor pairs.

Use `combat.200=none` to clear a captured opponent for actor 200. This does
not supply a replacement target. Use `link.200=201` for a default link and
`link.200.333=none` to clear just the link with keyword 333. Observed links
take precedence over authored links. Missing entries preserve the live lookup.

Runtime producers can call `set_opponent` on the activity context when a
target changes. Call `replace_story_event(None, members)` on event delivery
and `retain_story_event(quest)` when that event starts a quest. Each new
payload replaces the old slots for that owner. Later events leave retained
quest data and earlier captured snapshots intact.

The current event's `event.7=202` shorthand supplies a reference for both
run-on and GetEventData. A scenario overrides the same owner and member in
the live snapshot. Unrelated observations preserve the remaining members.

Use `story.120.12630.number=0` for an observed numeric event member retained
by quest 120 (hexadecimal). The member number is decimal. A separate
`story.current.12630.number=4` supplies the current event for unowned lists
only. The two scopes never borrow members from each other.

A `ref` member can supply a run-on subject. Use `story.120.12626.ref=none`
only when the producer observed an empty reference slot. The same rule
applies as for a known empty alias. An omitted member
stays unresolved. An empty alias alone cannot establish the original event
payload. For spawned references, keyword tests accept runtime observations
even when the reference has no record in the pack.

A `form` member such as
`story.120.12619.form=650` supplies a record directly. GetEventData reads
the function and member from the low and high words of its first parameter.
The reader supports identity, list membership, numeric value and keyword
tests. References use the usual base-record lookup for identity and lists.
Keyword tests retain reference-specific keywords. Missing members, type
mismatches and unsupported operations remain unknown.

See Creation Kit wiki GetEventData (10707) and the event structure in the
converter's conditions.json. A producer supplies the event that actually
occurred. The evaluator does not generate an event from the comparison
being tested.

A quest has the event that started it until it stops. A quest that no event starts never has one, and
neither has a quest that is not running. GetEventData gives 0 then for every question, and the run-on
finds nothing. An event with a member that was not observed leaves the question about it open. A list
without a quest asks about the current event, which has to be observed. This has not been checked in
the game.

## Measuring a pack

```text
MUDCRAB_CONDITION_PACK=<path of skyrim_world.db> MUDCRAB_CONDITION_SUBJECT=<reference id> \
  cargo test -p engine --lib measure_a_real_pack -- --ignored --nocapture
```

It leaves out the lists of story nodes and counts them on their own: the Story Manager asks them about
the player and with an event, never about the subject of the measurement.

The measurement asks in the first morning, in clear weather, with the player at the default start of the
engine.

`MUDCRAB_CONDITION_SCRIPTS=<folder of converted scripts>` adds the values that scripts give their
variables.

Two additional console observations describe a greeting or physical hit forecast.
Use `greeter=ACTOR` only for a confirmed greeting to the player. IsGreetingPlayer (12329)
does not establish when a greeting begins or ends. Use `survives.TARGET=0` or
`survives.TARGET=1` for the projected outcome of a single physical hit. ShouldAttackKill
(15837) requires the player as subject and the matching target. The adapter consumes an
external forecast and does not calculate damage.

To run a separate scenario measurement, set `MUDCRAB_CONDITION_SCENARIO` to the trailing
observations accepted by the console, separated by spaces. For example, `combat.200=201`
describes an active fight for actor 200 with opponent 201. It says nothing about 201's own
opponent or the combat group. For large captures, set `MUDCRAB_CONDITION_SCENARIO_FILE`
to a private UTF-8 text file containing the same whitespace-separated inputs.
The runner accepts only one source and labels the scenario in its output. Omit both
variables for the fixed starting state. Never combine counts from different scenarios.

When a scenario and live providers coexist, an opponent, reference alias, location
alias or package reference overrides only the matching live binding. An explicit
`none` for an alias or package slot clears that slot for the evaluation. A missing
slot still consults the live provider before script and record fallbacks. The pack
measurement groups missing subjects by owner kind and run-on source so an empty
quest slot can be distinguished from a missing package or linked reference.

### Package location radius

An explicit `within` observation answers GetWithinPackageLocation directly. Otherwise the evaluator compares a measured package range with a positive radius. It can also obtain a distance to a named reference or to the filled reference alias in the package's own quest. These interpretations are inferred from the package input layout and the radius example in Creation Kit wiki revision 7687. Revision 11695 does not describe the comparison itself.

An exact boundary, a nonpositive radius or an unresolved center leaves the result unknown. A package start or editor position requires an observed range. The current position alone cannot identify either origin.
