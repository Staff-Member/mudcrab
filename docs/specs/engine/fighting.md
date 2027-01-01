# Fighting

`crates/combat-rules` has the numbers: what somebody is made of, what a weapon does, how much a blow
hurts. It knows nothing of the engine. `vitals.rs` keeps health, magicka and stamina. `fight.rs`
makes blows out of both. `held.rs` shows weapons on people and the player's own arms.

## What happens

- R draws and puts away. The left mouse button draws if nothing is drawn, and strikes after that.
- The player strikes with the weapon that they chose in the inventory, or with bare hands.
- What somebody wears protects them by its armour, its number of pieces and their skills.
- The animation graph decides when a blow lands. It sends `HitFrame` in the middle of each blow.
  People have their own graph, and the player has the one of the first person.
- A blow reaches the nearest one who stands close enough and ahead, with nothing solid between.
- Whoever is struck forgets their daily routine, draws, comes after the other one and strikes back.
  They find their way as in the daily routines.
- At no health somebody falls, lies as they fell and can be searched. They still lie there when
  their cell comes back, and in a saved game.
- Nobody kills an essential one. Only the player kills a protected one. Both are whole again and
  give up instead of falling.
- A fall from more than 600 units hurts the player, more with each unit.
- Five seconds after the player's death the game that was saved last begins again. A dead player
  cannot save.

## What is seen

- People carry the weapon that they fight with at the hip or on the back. They have it in the hand
  from the moment in which the animation takes it, and the scabbard stays where it was.
- The player's arms are seen from drawing until they are down again. Their model has the skeleton
  of the first person, and stands so that its bone of the camera is where the camera is.

- The display shows the name and the health of the last foe for ten seconds after each blow. How long
  the game does that is not observed.

## What is missing

Each has a stand-in comment in the code: the player always has the bare arms of a
man of the north, nobody starts a fight or
calls for help, nobody blocks, flees or shoots, and there are no attacks
with power. Magic is missing too.
