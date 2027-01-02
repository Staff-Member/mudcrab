# Crime

`crates/inventory-rules/src/crime.rs` has the fines and the bounties. `things/law.rs` knows who owns
what and which faction hears of a crime. `fight/crime.rs` looks for witnesses, and `fight/arrest.rs`
sends the guards.

## What is a crime

- Taking a thing that belongs to another person or faction. A thing without an owner takes the one of
  its cell. Shops, benches and the dead are no theft.
- The first blow against somebody peaceful who has a crime faction (`CRIF`). Whoever would attack the
  player anyway has no claim.
- Killing somebody who was attacked in this way.
- Turning a pick in the lock of a door or a container that has an owner of its own. It costs as much
  as trespassing, 5 gold.
- Being noticed inside a home whose locked door the player opened without its key, once for each visit,
  after five seconds. Cells that are marked as public are no homes.
- Being caught with a hand in a pocket. `things/pockets.rs`: E at somebody while sneaking opens what they
  carry but do not wear. Each grab has a chance from both skills, the value and the weight, at most 90 in
  100. The one who felt it is always a witness, and never lets the player try again.

## Who tells it

- Everybody who notices the player at this moment, by the rules for sneaking, is a witness. Somebody
  who was killed is not.
- A witness counts if they were wronged, belong to the wronged faction, or if their crime faction
  shares crimes with that of the wronged one (`CRGR`).
- The faction of a guard comes first, then that of the wronged one, then any other.
- Without a witness there is no bounty. The value of an unseen theft is added up.

## What it costs

The record of the faction (`CRVA`) says it: 1,000 for a murder, 40 for an assault, 100 for an escape
and half the value of what was stolen, but at least 1, in all holds. Violent crimes are counted apart.

## Guards

- A guard who notices a player with a bounty comes near and begins the talk of the game
  (`DGCrimeForcegreetTopic`). Its conditions and scripts are those of the game.
- From a bounty above 999 for violence or above 1,000 for the rest they attack at once. So do all
  guards of a faction whose arrest the player resisted, until the bounty is gone.
- Whoever pays gives back what was stolen and stands before the jail afterwards.
- In jail the player has nothing. Sleeping in a bed there serves the time, gives everything back but
  the stolen things, and ends the bounty. Leaving the jail in another way is an escape.
- The marker of a jail (`JAIL`) is a door that leads inside, and the one there leads back.

## Unverified

One day for each 100 gold, and seven days at most. That one guard comes at a time, and for every
bounty.
