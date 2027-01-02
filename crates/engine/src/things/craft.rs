//! Benches: forges, smelters, tanning racks and cooking pots, and what the player makes there.
//!
//! STAND-IN(#1321): Only item counts and player perks are available. Weapons and armour are
//! not improved, and there is no alchemy and no enchanting. The player does not go to the bench.

use super::{Holders, Learns, PlayerMoved, Things};
use crate::papyrus_host::{ItemsMoved, PLAYER_REFERENCE};
use inventory_rules::{
    inventory::Inventory,
    recipe::{Recipe, practice},
};

/// The place of smithing among the skills.
const SMITHING: usize = 4;
/// The keywords of the forges, whose work teaches smithing.
const FORGES: [u32; 2] = [0x0008_8105, SKYFORGE];
const SKYFORGE: u32 = 0x000F_46CE;
/// The keywords of the sharpening wheel and of the workbench for armour.
const IMPROVES: [u32; 2] = [0x0008_8108, 0x000A_DB78];
/// The functions of conditions that are answered.
const ITEM_COUNT: u16 = 47;
const HAS_PERK: u16 = 448;

#[derive(Debug, Clone)]
pub(super) struct Bench {
    pub name: String,
    pub keywords: Vec<u32>,
}

/// What came of the work.
pub(super) enum Made {
    Nothing,
    Lacks,
    /// The sentence for the corner of the screen, and what moved and was learned.
    Thing(String, Vec<PlayerMoved>, Option<Learns>),
}

impl Things {
    /// Keeps a bench where something can be made.
    pub(super) fn add_bench(&mut self, base: u32, bench: Bench) {
        let makes = |keyword: &u32| {
            let here = |recipe: &Recipe| recipe.bench == *keyword;
            !IMPROVES.contains(keyword) && self.recipes.iter().any(here)
        };
        if bench.keywords.iter().any(makes) {
            self.benches.insert(base, bench);
        }
    }

    /// What can be made at a bench now.
    fn open_recipes<'a>(
        &'a self,
        base: u32,
        player: &Inventory,
    ) -> impl Iterator<Item = &'a Recipe> {
        let keywords = self.benches.get(&base).map(|bench| &bench.keywords);
        let value = |function, form| match function {
            ITEM_COUNT => {
                #[allow(clippy::cast_precision_loss, reason = "nobody has that many")]
                let count = player.count(form) as f32;
                Some(count)
            }
            HAS_PERK => Some(f32::from(u8::from(self.owned.contains(&form)))),
            _ => None,
        };
        self.recipes.iter().filter(move |recipe| {
            keywords.is_some_and(|keywords| keywords.contains(&recipe.bench))
                && recipe.is_open_for(PLAYER_REFERENCE, value)
        })
    }

    /// The recipe for a thing, one whose materials are there if there are several.
    pub(super) fn recipe(&self, base: u32, makes: u32, player: &Inventory) -> Option<&Recipe> {
        let all = || {
            let open = self.open_recipes(base, player);
            open.filter(|recipe| recipe.makes == makes)
        };
        let enough = |recipe: &&Recipe| recipe.is_enough(|form| player.count(form));
        all().find(enough).or_else(|| all().next())
    }

    /// Everything that the list of a bench shows.
    pub(super) fn makeable(&self, base: u32, player: &Inventory) -> Inventory {
        let mut list = Inventory::default();
        for recipe in self.open_recipes(base, player) {
            if list.count(recipe.makes) == 0 {
                list.add(recipe.makes, recipe.count, None);
            }
        }
        list
    }

    /// The materials of a thing in words, with how many the player has.
    pub(super) fn materials(&self, recipe: &Recipe, player: &Inventory) -> String {
        let needs = recipe.needs.iter().map(|(form, count)| {
            let name = self.item(*form).map_or("?", |item| &item.name);
            format!("{count} {name} ({})", player.count(*form))
        });
        needs.collect::<Vec<_>>().join(", ")
    }

    pub(super) fn make(&self, holders: &mut Holders, base: u32, makes: u32) -> Made {
        let Some(recipe) = self.recipe(base, makes, &holders.player) else {
            return Made::Nothing;
        };
        if !recipe.is_enough(|form| holders.player.count(form)) {
            return Made::Lacks;
        }
        let mut moved = Vec::new();
        for (form, count) in &recipe.needs {
            holders.player.remove(*form, *count);
            let gone = ItemsMoved::between(Some(PLAYER_REFERENCE), None, *form, *count);
            moved.push(PlayerMoved(gone));
        }
        let Holders { player, worn, .. } = holders;
        worn.keep(player);
        player.add(makes, recipe.count, None);
        let came = ItemsMoved::between(None, Some(PLAYER_REFERENCE), makes, recipe.count);
        moved.push(PlayerMoved(came));
        let item = self.item(makes);
        #[allow(clippy::cast_precision_loss, reason = "it is only practice")]
        let value = item.map_or(0.0, |item| item.value as f32);
        let learns = FORGES.contains(&recipe.bench);
        let learns = learns.then(|| Learns::Use(SMITHING, practice(value)));
        let name = item.map_or("", |item| &item.name);
        let words = format!("{name} {}", self.word("sAddItemtoInventory"));
        Made::Thing(words, moved, learns)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BENCH: u32 = 1;
    const INGOT: u32 = 7;
    const DAGGER: u32 = 8;

    fn recipe(makes: u32, bench: u32) -> Recipe {
        let need = [INGOT.to_le_bytes(), 2_u32.to_le_bytes()].concat();
        let (makes, bench) = (makes.to_le_bytes(), bench.to_le_bytes());
        let fields: [(&[u8], &[u8]); 3] = [(b"CNTO", &need), (b"CNAM", &makes), (b"BNAM", &bench)];
        Recipe::read(fields).unwrap()
    }

    #[test]
    fn perk_gates_apply_to_both_the_list_and_the_transaction() {
        for required in [false, true] {
            let mut field = [0_u8; 32];
            field[4..8].copy_from_slice(&f32::from(u8::from(required)).to_le_bytes());
            field[8..10].copy_from_slice(&HAS_PERK.to_le_bytes());
            field[12..16].copy_from_slice(&42_u32.to_le_bytes());
            let made = DAGGER.to_le_bytes();
            let forge = FORGES[0].to_le_bytes();
            let fields: [(&[u8], &[u8]); 3] =
                [(b"CTDA", &field), (b"CNAM", &made), (b"BNAM", &forge)];
            let mut things = Things::default();
            things.recipes.push(Recipe::read(fields).unwrap());
            things.add_bench(
                BENCH,
                Bench {
                    name: String::new(),
                    keywords: vec![FORGES[0]],
                },
            );
            let mut holders = Holders::default();
            for owned in [false, true, false] {
                things.owned = if owned { vec![42] } else { vec![] };
                let open = owned == required;
                assert_eq!(
                    things.makeable(BENCH, &holders.player).count(DAGGER),
                    u32::from(open)
                );
                assert_eq!(
                    matches!(things.make(&mut holders, BENCH, DAGGER), Made::Thing(..)),
                    open
                );
            }
        }
    }

    #[test]
    fn repeated_ingredients_are_paid_in_full_or_left_alone() {
        let need = [INGOT.to_le_bytes(), 2_u32.to_le_bytes()].concat();
        let (makes, forge) = (DAGGER.to_le_bytes(), FORGES[0].to_le_bytes());
        let fields: [(&[u8], &[u8]); 4] = [
            (b"CNTO", &need),
            (b"CNAM", &makes),
            (b"CNTO", &need),
            (b"BNAM", &forge),
        ];
        let mut things = Things::default();
        things.recipes.push(Recipe::read(fields).unwrap());
        things.add_bench(
            BENCH,
            Bench {
                name: String::new(),
                keywords: vec![FORGES[0]],
            },
        );
        let mut holders = Holders::default();
        holders.player.add(INGOT, 3, None);
        assert!(matches!(
            things.make(&mut holders, BENCH, DAGGER),
            Made::Lacks
        ));
        assert_eq!(holders.player.count(INGOT), 3);
        assert_eq!(holders.player.count(DAGGER), 0);
        holders.player.add(INGOT, 1, Some(99));
        assert!(
            matches!(things.make(&mut holders, BENCH, DAGGER), Made::Thing(_, moved, _) if moved.len() == 2)
        );
        assert_eq!(holders.player.count(INGOT), 0);
        assert_eq!(holders.player.count(DAGGER), 1);
    }

    #[test]
    fn a_forge_turns_ingots_into_a_dagger() {
        let mut things = Things {
            recipes: vec![recipe(DAGGER, FORGES[0]), recipe(9, IMPROVES[0])],
            ..Things::default()
        };
        let bench = |keyword| Bench {
            name: "Bench".into(),
            keywords: vec![keyword],
        };
        things.add_bench(BENCH, bench(FORGES[0]));
        things.add_bench(2, bench(IMPROVES[0]));
        assert!(!things.benches.contains_key(&2), "nothing is made there");

        let mut holders = Holders::default();
        holders.player.add(INGOT, 3, None);
        let list = things.makeable(BENCH, &holders.player);
        assert_eq!((list.count(DAGGER), list.count(9)), (1, 0));
        let made = things.make(&mut holders, BENCH, DAGGER);
        assert!(matches!(made, Made::Thing(_, moved, Some(_)) if moved.len() == 2));
        assert_eq!(holders.player.count(DAGGER), 1);
        // One ingot is not enough for another one.
        assert!(matches!(
            things.make(&mut holders, BENCH, DAGGER),
            Made::Lacks
        ));
        assert_eq!(holders.player.count(INGOT), 1);
    }
}
