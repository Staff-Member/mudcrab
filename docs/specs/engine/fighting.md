# Fighting

`crates/combat-rules` has the numbers: what somebody is made of, what a weapon does, how much a blow
hurts. It knows nothing of the engine. `vitals.rs` keeps health, magicka and stamina. `fight.rs`
makes blows out of both. `held.rs` shows weapons on people and the player's own arms.

## What happens

- R draws and puts away. The left mouse button draws if nothing is drawn, and strikes after that.
- A left button that stays down for 0.3 seconds strikes with power: twice the damage, at the cost of
  stamina, and another movement for each way that the player goes. The right button blocks with the
  shield or the weapon, which also takes stamina.
- Four times in a second everybody near looks around. Whoever is angry enough for the stance of
  their factions to those of the player attacks, if they notice the player by sight, sound and
  skill (RF-DETECT-001). Allies of somebody who fights the player join in the same way.
- The player strikes with the weapon that they chose in the inventory, or with bare hands.
- What somebody wears protects them by its armour, its number of pieces and their skills.
- The animation graph decides when a blow lands. It sends `HitFrame` in the middle of each blow.
  People have their own graph, and the player has the one of the first person.
- Of all who stand close enough and ahead, a blow reaches the one nearest to the middle of the view,
  with nothing solid between.
- The stamina for a blow with power goes when the weapon swings, also if it meets nobody. Whatever is
  left is enough for it. What was lacking has to come back first, which takes five seconds at most.
- A usual blow lets nobody reel. A strong one does, by the weapon, the attack and how heavy the other
  one is: a power attack with a sword moves a person and not a giant. Whoever reels already does not
  start again.
- Whoever is struck forgets their daily routine, draws, comes after the other one and strikes back.
  They find their way as in the daily routines.
- What one of those who fight the player notices, all of them know. If nobody notices the player any
  more they go where the player was last, search around it, and give up after 30 seconds.
- Whoever was struck in the last two minutes flees if their side is too weak for their confidence.
  The threat of somebody is their damage times the health that is left, and more with armour. They
  run away from the player, and fight again when the sides are more even.
- Others decide four times a second, by the combat style of their record. They strike the sooner the
  more offensive it is and the longer their last blow is over. They raise the guard the more often the
  more defensive it is, above all while the player draws back for a blow, and less often without a
  shield. Each attack has the chance that the race gives it, and those with power cost stamina.
- At no health somebody falls, lies as they fell and can be searched. They still lie there when
  their cell comes back, and in a saved game.
- Nobody kills an essential one. Only the player kills a protected one. Both are whole again and
  give up instead of falling.
- With a bow the left button draws for as long as it is down, and the arrow flies when it is let
  go. It takes 1.67 seconds to draw a bow as far as it goes. Before that the arrow is slower and
  hurts less. An arrow has the speed, the weight and the range of its record, uses itself up, and
  sticks in what it meets.
- Ctrl crouches and stands up, and a sprint stands up too. While the player sneaks their skill works
  against everybody who looks around, and the eye on the display opens as far as the best of them
  notices the player.
- Whoever does not notice the player is hurt more by their blow or shot: three times as much by a
  weapon for one hand, twice by all others (by the settings of the game). This also holds while the
  player stands.
- The animation graph has a number for what the player does, such as sneaking, blocking or drawing a
  bow. The movement type with the same name gives the speed for it.
- A fall from more than 600 units hurts the player, more with each unit.
- Five seconds after the player's death the game that was saved last begins again. A dead player
  cannot save.

## What is seen

- People carry the weapon that they fight with at the hip or on the back. They have it in the hand
  from the moment in which the animation takes it, and the scabbard stays where it was.
- The player's arms are seen from drawing until they are down again. Their model has the skeleton
  of the first person, and stands so that its bone of the camera is where the camera is.
- The eyes are where the bone of the camera is in the animation of the first person, 120.5 units
  above the feet at rest (RF-CAM-008), so they go down when the player crouches.
- The display shows the name and the health of the last foe for ten seconds after each blow. How long
  the game does that is unverified.

## Magic

- A spell takes the place of the weapon in the right hand. P opens the list of spells, sorted by school.
  The player has the spells of their record and their race, and learns others from books, which are used
  up by it.
- The button charges a spell for its time, and letting it go casts it. Without enough magicka nothing
  begins. A lasting spell, such as flames, works four times a second while the button is down, costs
  magicka for each second and goes out without it.
- The cost of an effect is its base cost times (strength times duration) to the power of 1.1, rounded
  down. Strength counts as 1 at least. Duration is a tenth of the seconds, also 1 at least, and does not
  count for lasting spells. A spell can have a cost of its own instead. Practice in the school of the
  costliest effect makes it cheaper: at 100 the player pays about 59%.
- Of harm, (1 - resistance to magic) times (1 - resistance to its kind) gets through. Resistance comes
  from the abilities of a person and their race; that of the player ends at 85%.
- Harm by a spell counts as a blow: whoever is hit fights back.

## What is missing

Each has a stand-in comment in the code: the player always has the bare arms of a man of the north, the
player does not reel, others do not shoot, and nobody strikes with the shield. Also, only the player is
attacked by somebody who was not struck.

Of magic: others do not cast, the left hand has no spells, and only effects on health, magicka and
stamina work. Effects with conditions are left out, since most ask for perks. Spells have no looks or
sounds, and no skill grows.
