//! What somebody or something holds.

use serde::{Deserialize, Serialize};

/// Gold, in every load order.
pub const GOLD: u32 = 0xF;

/// Things of one form that are alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stack {
    pub form: u32,
    pub count: u32,
    /// The person or faction they belong to, if that is not the one who holds them.
    pub owner: Option<u32>,
}

/// The stacks of one holder, in the order they came. No two are alike, and none is empty.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Inventory {
    stacks: Vec<Stack>,
}

impl Inventory {
    pub fn stacks(&self) -> &[Stack] {
        &self.stacks
    }

    /// How many of a form there are, whoever they belong to.
    pub fn count(&self, form: u32) -> u32 {
        let same = self.stacks.iter().filter(|stack| stack.form == form);
        same.fold(0, |sum, stack| sum.saturating_add(stack.count))
    }

    pub fn add(&mut self, form: u32, count: u32, owner: Option<u32>) {
        if count == 0 {
            return;
        }
        let alike = |stack: &&mut Stack| stack.form == form && stack.owner == owner;
        match self.stacks.iter_mut().find(alike) {
            Some(stack) => stack.count = stack.count.saturating_add(count),
            None => self.stacks.push(Stack { form, count, owner }),
        }
    }

    /// Takes up to `count` things that belong to `owner` out, and answers how many there were.
    pub fn take(&mut self, form: u32, count: u32, owner: Option<u32>) -> u32 {
        let alike = |stack: &Stack| stack.form == form && stack.owner == owner;
        let Some(at) = self.stacks.iter().position(alike) else {
            return 0;
        };
        let stack = &mut self.stacks[at];
        let taken = count.min(stack.count);
        stack.count -= taken;
        if stack.count == 0 {
            self.stacks.remove(at);
        }
        taken
    }

    /// Takes up to `count` things out, those of the holder before the stolen ones.
    pub fn remove(&mut self, form: u32, count: u32) -> u32 {
        let mut left = count - self.take(form, count, None);
        while left > 0
            && let Some(stolen) = self.stacks.iter().find(|stack| stack.form == form)
        {
            let owner = stolen.owner;
            left -= self.take(form, left, owner);
        }
        count - left
    }

    /// The weight of all of it. `weight` gives that of one thing.
    pub fn weight(&self, weight: impl Fn(u32) -> f32) -> f32 {
        let stacks = self.stacks.iter();
        stacks
            .map(|stack| weight(stack.form) * stack.count as f32)
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stolen_things_are_a_stack_of_their_own_and_go_last() {
        let mut bag = Inventory::default();
        bag.add(1, 2, Some(9));
        bag.add(1, 3, None);
        bag.add(1, 1, Some(9));
        bag.add(2, 0, None);
        assert_eq!((bag.stacks().len(), bag.count(1)), (2, 6));
        assert_eq!(bag.weight(|form| form as f32 * 0.5), 3.0);
        assert_eq!(bag.remove(1, 4), 4);
        let left = Stack {
            form: 1,
            count: 2,
            owner: Some(9),
        };
        assert_eq!(bag.stacks(), [left]);
        assert_eq!(bag.remove(1, 10), 2);
        assert_eq!(bag, Inventory::default());
        assert_eq!(bag.remove(1, 1), 0);
    }
}
