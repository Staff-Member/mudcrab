//! Health, magicka or stamina of one actor as they go down and come back.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Pool {
    pub most: f32,
    /// How much is gone. Like this a higher `most` also gives more at once, as in the game.
    missing: f32,
    /// Seconds until it comes back.
    waits: f32,
}

impl Pool {
    pub const fn full(most: f32) -> Self {
        Self {
            most,
            missing: 0.0,
            waits: 0.0,
        }
    }

    pub fn left(&self) -> f32 {
        (self.most - self.missing).max(0.0)
    }

    /// What is left, from 0 to 1.
    pub fn part(&self) -> f32 {
        if self.most > 0.0 {
            (self.left() / self.most).min(1.0)
        } else {
            0.0
        }
    }

    pub fn is_empty(&self) -> bool {
        self.left() <= 0.0
    }

    /// Takes something away, and lets it wait for some seconds before it comes back.
    pub fn take(&mut self, amount: f32, wait: f32) {
        if amount > 0.0 {
            self.missing = (self.missing + amount).min(self.most.max(0.0));
            self.waits = self.waits.max(wait);
        }
    }

    /// Takes what a blow costs. What is not there anymore has to come back before anything else
    /// does, which takes `most` seconds at most. `heals` is as in [`Self::pass`].
    pub fn pay(&mut self, amount: f32, heals: f32, (wait, most): (f32, f32)) {
        let lacks = amount - self.left();
        let second = self.most * heals * 0.01;
        let wait = match lacks >= 0.0 {
            true if second > 0.0 => (lacks / second).max(wait).min(most),
            true => most,
            false => wait,
        };
        self.take(amount, wait);
    }

    pub fn give(&mut self, amount: f32) {
        self.missing = (self.missing - amount.max(0.0)).max(0.0);
    }

    /// Lets time go by. `heals` is the part of the whole, in hundredths, that comes back in a
    /// second. Answers whether anything has changed.
    pub fn pass(&mut self, seconds: f32, heals: f32) -> bool {
        let rest = (seconds - self.waits).max(0.0);
        self.waits = (self.waits - seconds).max(0.0);
        let back = self.most * heals * 0.01 * rest;
        if self.missing <= 0.0 || back <= 0.0 {
            return false;
        }
        self.give(back);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_comes_back_after_a_while() {
        let mut pool = Pool::full(200.0);
        assert!(!pool.pass(1.0, 5.0));
        pool.take(50.0, 0.5);
        assert!(!pool.pass(0.5, 5.0));
        assert_eq!((pool.left(), pool.part()), (150.0, 0.75));
        assert!(pool.pass(1.0, 5.0));
        assert_eq!(pool.left(), 160.0);
        assert!(pool.pass(60.0, 5.0));
        assert_eq!(pool.left(), 200.0);
    }

    #[test]
    fn who_pays_with_the_last_waits_longer() {
        let mut pool = Pool::full(100.0);
        pool.pay(60.0, 5.0, (0.5, 5.0));
        assert_eq!((pool.left(), pool.waits), (40.0, 0.5));
        // 10 are lacking, and 5 come back in a second.
        pool.pay(50.0, 5.0, (0.5, 5.0));
        assert_eq!((pool.left(), pool.waits), (0.0, 2.0));
        pool.pay(90.0, 5.0, (0.5, 5.0));
        assert_eq!(pool.waits, 5.0);
    }

    #[test]
    fn nothing_is_taken_twice() {
        let mut pool = Pool::full(20.0);
        pool.take(500.0, 0.0);
        assert!(pool.is_empty());
        pool.give(5.0);
        assert_eq!(pool.left(), 5.0);
        pool.take(-5.0, 0.0);
        pool.give(-5.0);
        assert_eq!(pool.left(), 5.0);
        assert_eq!(Pool::full(0.0).part(), 0.0);
    }
}
