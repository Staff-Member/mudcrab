//! Buying and selling: when a shop is open, what it deals in, and the prices.

use crate::item::long;

/// Where a shop is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// Within the radius around this reference.
    Near(u32),
    Cell(u32),
    /// Wherever the merchant is.
    Everywhere,
}

/// What a faction of merchants deals in, and when and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shop {
    /// The list of the keywords of things. `None` for everything.
    list: Option<u32>,
    /// The things on the list are those that it does not deal in.
    all_but: bool,
    /// The container with its goods and its gold.
    pub chest: Option<u32>,
    opens: u16,
    closes: u16,
    pub radius: u16,
    /// It also buys what was stolen.
    pub buys_stolen: bool,
    /// A faction without one never trades.
    pub place: Option<Place>,
}

impl Shop {
    /// Reads the fields of a `FACT` record. `None` if it is no faction of merchants.
    pub fn read<'a>(fields: impl IntoIterator<Item = (&'a [u8], &'a [u8])>) -> Option<Self> {
        const SELLS: u32 = 0x4000;
        let mut sells = false;
        let mut shop = Self {
            list: None,
            all_but: false,
            chest: None,
            opens: 0,
            closes: 24,
            radius: 0,
            buys_stolen: false,
            place: None,
        };
        let form = |field: &[u8], at| long(field, at).filter(|form| *form != 0);
        for (tag, field) in fields {
            match tag {
                b"DATA" => sells = long(field, 0).is_some_and(|flags| flags & SELLS != 0),
                b"VEND" => shop.list = form(field, 0),
                b"VENC" => shop.chest = form(field, 0),
                b"VENV" => {
                    let short = |at: usize| {
                        let bytes = field.get(at..)?.first_chunk()?;
                        Some(u16::from_le_bytes(*bytes))
                    };
                    let flag = |at: usize| field.get(at).is_some_and(|flag| *flag != 0);
                    shop.opens = short(0)?;
                    shop.closes = short(2)?;
                    shop.radius = short(4)?;
                    shop.buys_stolen = flag(8);
                    shop.all_but = flag(9);
                }
                b"PLVD" => {
                    shop.place = match (long(field, 0), form(field, 4)) {
                        (Some(0), Some(form)) => Some(Place::Near(form)),
                        (Some(1), Some(form)) => Some(Place::Cell(form)),
                        (Some(12), _) => Some(Place::Everywhere),
                        _ => None,
                    }
                }
                _ => {}
            }
        }
        sells.then_some(shop)
    }

    /// A shop that closes after midnight never opens, as in the original.
    pub fn is_open(&self, hour: f32) -> bool {
        f32::from(self.opens) < hour && hour < f32::from(self.closes)
    }

    /// Whether it deals in a thing with these keywords. `list` has the keywords of a list.
    pub fn deals_in<'a>(
        &self,
        keywords: &[u32],
        is_key: bool,
        list: impl Fn(u32) -> Option<&'a [u32]>,
    ) -> bool {
        if is_key {
            return false;
        }
        let Some(wanted) = self.list else {
            return true;
        };
        let wanted = list(wanted).unwrap_or_default(); // silent-ok: a list that is missing is empty.
        // What has no keywords at all is refused either way.
        !keywords.is_empty() && keywords.iter().any(|word| wanted.contains(word)) != self.all_but
    }
}

/// The settings of the game for prices.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Prices {
    /// `fBarterMax`, the factor of somebody without practice.
    pub worst: f32,
    /// `fBarterMin`, the one at 100.
    pub best: f32,
    /// `fBarterBuyMin`, below which the player buys nothing.
    pub buys: f32,
    /// `fBarterSellMax`, above which the player sells nothing.
    pub sells: f32,
    /// What perks make of both.
    pub buying: f32,
    pub selling: f32,
}

impl Default for Prices {
    fn default() -> Self {
        Self {
            worst: 3.3,
            best: 2.0,
            buys: 1.05,
            sells: 0.95,
            buying: 1.0,
            selling: 1.0,
        }
    }
}

impl Prices {
    fn factor(&self, speech: f32) -> f32 {
        let practice = speech.clamp(0.0, 100.0) * 0.01;
        self.worst + (self.best - self.worst) * practice
    }

    /// What the player pays for one thing of this value.
    ///
    /// STAND-IN(#563): how the game rounds both prices is unverified.
    pub fn to_buy(&self, value: u32, speech: f32) -> u32 {
        whole(value, (self.factor(speech) * self.buying).max(self.buys)).max(1)
    }

    /// What the player gets for it.
    pub fn to_sell(&self, value: u32, speech: f32) -> u32 {
        whole(value, (self.selling / self.factor(speech)).min(self.sells))
    }
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "a value is a small number that is not below zero"
)]
fn whole(value: u32, factor: f32) -> u32 {
    (value as f32 * factor).round() as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: u32 = 0x6CB48;

    /// The fields of Belethor's shop as the game has them.
    fn belethor(flags: u32) -> Option<Shop> {
        let flags = flags.to_le_bytes();
        let fields: [(&[u8], &[u8]); 5] = [
            (b"DATA", &flags),
            (b"VEND", &[0x48, 0xCB, 6, 0]),
            (b"VENC", &[0xF9, 0xCA, 9, 0]),
            (b"VENV", &[8, 0, 20, 0, 0, 0, 0, 0, 0, 1, 0, 0]),
            (b"PLVD", &[1, 0, 0, 0, 0xB3, 0x65, 1, 0, 0, 0, 0, 0]),
        ];
        Shop::read(fields)
    }

    #[test]
    fn a_shop_is_read_from_its_faction() {
        assert_eq!(belethor(0x1), None, "no merchants");
        let shop = belethor(0x4000).unwrap();
        assert_eq!(shop.chest, Some(0x9_CAF9));
        assert_eq!(shop.place, Some(Place::Cell(0x1_65B3)));
        assert!(!shop.is_open(7.9) && shop.is_open(8.1) && !shop.is_open(20.0));
        assert!(!shop.buys_stolen);
    }

    #[test]
    fn it_deals_in_what_its_list_lets_it() {
        const NO_SALE: u32 = 1;
        const FOOD: u32 = 2;
        let words = [NO_SALE];
        let list = |form| (form == LIST).then_some(&words[..]);
        let mut shop = belethor(0x4000).unwrap();
        // This list says what is refused.
        assert!(shop.deals_in(&[FOOD], false, list));
        assert!(!shop.deals_in(&[FOOD, NO_SALE], false, list));
        assert!(!shop.deals_in(&[FOOD], true, list), "keys are never sold");
        assert!(!shop.deals_in(&[], false, list));
        shop.all_but = false;
        assert!(!shop.deals_in(&[FOOD], false, list));
        assert!(shop.deals_in(&[NO_SALE], false, list));
        shop.list = None;
        assert!(shop.deals_in(&[], false, list));
    }

    #[test]
    fn practice_makes_better_prices() {
        let prices = Prices::default();
        let both = |speech| (prices.to_buy(100, speech), prices.to_sell(100, speech));
        assert_eq!(both(0.0), (330, 30));
        assert_eq!(both(15.0), (311, 32));
        assert_eq!(both(100.0), (200, 50));
        assert_eq!(prices.to_buy(0, 50.0), 1);
    }
}
