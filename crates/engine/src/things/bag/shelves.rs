//! How the lists of things are sorted: by who has them, and by their kind.

use super::{Holders, Shows, Things};
use crate::vitals::PLAYER_BASE;
use inventory_rules::{
    inventory::{Inventory, Stack},
    item::{Item, Kind},
};

type Belongs = fn(&Item) -> bool;

/// The kinds, with the settings of the game that hold their titles. The first one has everything.
const KINDS: [(&str, Belongs); 10] = [
    ("sAll", |_| true),
    ("sWeapons", |item| {
        matches!(item.kind, Kind::Weapon | Kind::Ammo)
    }),
    ("sApparel", |item| item.kind == Kind::Armor),
    ("sPotions", |item| {
        item.kind == Kind::Potion && !item.is_food
    }),
    ("sScrolls", |item| item.kind == Kind::Scroll),
    ("sFood", |item| item.is_food),
    ("sIngredients", |item| item.kind == Kind::Ingredient),
    ("sBooks", |item| item.kind == Kind::Book),
    ("sKeys", |item| item.kind == Kind::Key),
    ("sMisc", |item| {
        matches!(item.kind, Kind::SoulGem | Kind::Light | Kind::Misc)
    }),
];

/// The schools of magic by their actor values. The first list has everything, the last one powers.
const SCHOOLS: [(&str, Option<u32>); 7] = [
    ("sAll", None),
    ("sAlteration", Some(18)),
    ("sConjuration", Some(19)),
    ("sDestruction", Some(20)),
    ("sIllusion", Some(21)),
    ("sRestoration", Some(22)),
    ("sPowers", None),
];

/// One list of things.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shelf {
    /// Whether it has spells, and not things.
    pub magic: bool,
    /// Whether the player has them, and not the container.
    pub own: bool,
    kind: usize,
}

impl Shelf {
    pub const fn all(own: bool) -> Self {
        Self {
            magic: false,
            own,
            kind: 0,
        }
    }

    pub const fn spells() -> Self {
        Self {
            magic: true,
            own: true,
            kind: 0,
        }
    }

    fn has_spell(self, things: &Things, form: u32) -> bool {
        let school = SCHOOLS.get(self.kind).map(|(_, school)| *school);
        self.kind == 0 || school == Some(things.school(form))
    }

    pub fn title(self, things: &Things) -> String {
        let name = match self.magic {
            true => SCHOOLS.get(self.kind).map(|(name, _)| *name),
            false => KINDS.get(self.kind).map(|(name, _)| *name),
        };
        name.map_or_else(String::new, |name| things.word(name).to_owned())
    }
}

/// What the panel shows at the moment.
#[derive(Debug)]
pub struct View {
    /// `None` is the line between the things of the container and those of the player.
    pub shelves: Vec<Option<Shelf>>,
    /// The place of the open one.
    pub at: usize,
    pub stacks: Vec<Stack>,
    pub marked: usize,
    /// Whether the keys move through the shelves, and not through the things.
    pub on_shelves: bool,
}

/// The stacks that the player may see, by kind and name.
pub fn listed(things: &Things, holds: &Inventory) -> Vec<Stack> {
    let named = |stack: &&Stack| {
        let item = things.item(stack.form);
        item.is_some_and(|item| !item.name.is_empty())
    };
    let mut stacks: Vec<_> = holds.stacks().iter().filter(named).copied().collect();
    stacks.sort_by(|a, b| {
        let order = |stack: &Stack| {
            let item = things.item(stack.form);
            item.map(|item| (item.kind, item.name.as_str()))
        };
        order(a).cmp(&order(b)).then(a.form.cmp(&b.form))
    });
    stacks
}

impl View {
    pub fn new(shows: &Shows, things: &Things, holders: &Holders) -> Self {
        if shows.shelf.magic {
            return Self::of_spells(shows, things, holders);
        }
        let owners: &[bool] = match shows.container {
            Some(_) if shows.craft.is_some() => &[false],
            Some(_) => &[false, true],
            None => &[true],
        };
        let has = |shelf: Shelf, stack: &Stack| {
            let belongs = KINDS.get(shelf.kind).map(|(_, belongs)| belongs);
            let item = things.item(stack.form);
            belongs
                .zip(item)
                .is_some_and(|(belongs, item)| belongs(item))
        };
        let mut shelves = Vec::new();
        let mut stacks = Vec::new();
        for own in owners {
            if !shelves.is_empty() {
                shelves.push(None);
            }
            let list = shows.list(*own, holders);
            // silent-ok: a container that has gone is empty.
            let mut all = list.map(|list| listed(things, list)).unwrap_or_default();
            if let Some(deal) = &shows.deal {
                all.retain(|stack| deal.has(things, stack, *own));
            }
            if shows.pocket.is_some() && !*own {
                all.retain(|stack| things.is_loose(stack.form));
            }
            for kind in 0..KINDS.len() {
                let shelf = Shelf {
                    magic: false,
                    own: *own,
                    kind,
                };
                if kind == 0 || all.iter().any(|stack| has(shelf, stack)) {
                    shelves.push(Some(shelf));
                }
            }
            if *own == shows.shelf.own {
                stacks = all;
            }
        }
        let place = |wanted| shelves.iter().position(|shelf| *shelf == Some(wanted));
        // A shelf goes away with the last thing on it.
        let (shelf, at) = match place(shows.shelf) {
            Some(at) => (shows.shelf, at),
            None => {
                let all = Shelf::all(shows.shelf.own);
                (all, place(all).unwrap_or(0)) // silent-ok: everybody has this one.
            }
        };
        stacks.retain(|stack| has(shelf, stack));
        Self {
            shelves,
            at,
            marked: shows.marked.min(stacks.len().saturating_sub(1)),
            on_shelves: shows.on_shelves || stacks.is_empty(),
            stacks,
        }
    }

    /// The spells that the player can cast, each as one thing.
    fn of_spells(shows: &Shows, things: &Things, holders: &Holders) -> Self {
        let all = things.castable(PLAYER_BASE, holders.learned.iter().copied());
        let shelves = (0..SCHOOLS.len()).map(|kind| Shelf {
            kind,
            ..Shelf::spells()
        });
        let used = |shelf: &Shelf| all.iter().any(|form| shelf.has_spell(things, *form));
        let shelves: Vec<_> = shelves
            .filter(|shelf| shelf.kind == 0 || used(shelf))
            .collect();
        let at = shelves.iter().position(|shelf| *shelf == shows.shelf);
        let at = at.unwrap_or(0); // silent-ok: everybody has the first one.
        let shelf = shelves[at];
        let forms = all.iter().filter(|form| shelf.has_spell(things, **form));
        let stacks: Vec<_> = (forms.copied())
            .map(|form| Stack {
                form,
                count: 1,
                owner: None,
            })
            .collect();
        Self {
            shelves: shelves.into_iter().map(Some).collect(),
            at,
            marked: shows.marked.min(stacks.len().saturating_sub(1)),
            on_shelves: shows.on_shelves || stacks.is_empty(),
            stacks,
        }
    }

    pub fn shelf(&self) -> Shelf {
        let shelf = self.shelves.get(self.at).copied().flatten();
        shelf.unwrap_or(Shelf::all(true)) // silent-ok: `at` is the place of a shelf.
    }

    pub fn stack(&self) -> Option<Stack> {
        self.stacks.get(self.marked).copied()
    }

    /// The next shelf up or down, if there is one.
    pub fn neighbour(&self, step: isize) -> Option<Shelf> {
        let mut at = self.at;
        loop {
            at = at.checked_add_signed(step)?;
            if let Some(shelf) = self.shelves.get(at)? {
                return Some(*shelf);
            }
        }
    }
}
