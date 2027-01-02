//! What quests want their people to do. A reference in an alias gets the packages of the alias, and
//! they come before its own.

use color_eyre::eyre::{Result, eyre};

/// The packages that an alias gives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Order {
    pub quest: u32,
    /// The order of the quest with the higher number comes first.
    pub priority: u8,
    pub alias: u16,
    pub packages: Vec<u32>,
}

/// Reads the orders of a quest record.
pub fn orders<'a>(
    quest: u32,
    fields: impl Iterator<Item = Result<([u8; 4], &'a [u8])>>,
    form: &dyn Fn(u32) -> u32,
) -> Result<Vec<Order>> {
    let mut priority = 0;
    let mut orders: Vec<Order> = Vec::new();
    let mut inside = false;
    for field in fields {
        let (kind, value) = field?;
        let number = || {
            let value = value.first_chunk().ok_or_else(|| eyre!("a link is cut"))?;
            Ok::<_, color_eyre::Report>(u32::from_le_bytes(*value))
        };
        match &kind {
            b"DNAM" if !inside => priority = value.get(2).copied().unwrap_or(0), // silent-ok: a short one has the lowest.
            b"ALST" => {
                inside = true;
                orders.push(Order {
                    quest,
                    priority,
                    alias: u16::try_from(number()?)?,
                    packages: Vec::new(),
                });
            }
            b"ALLS" | b"ALED" => inside = false,
            b"ALPC" if inside => {
                if let Some(order) = orders.last_mut() {
                    order.packages.push(form(number()?));
                }
            }
            _ => {}
        }
    }
    orders.retain(|order| !order.packages.is_empty());
    Ok(orders)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_alias_with_packages_gives_orders() {
        let fields: [(&[u8; 4], &[u8]); 9] = [
            (b"DNAM", &[1, 0, 60, 0]),
            (b"ALST", &[0, 0, 0, 0]),
            (b"ALED", &[]),
            (b"ALST", &[3, 0, 0, 0]),
            (b"ALPC", &[7, 0, 0, 0]),
            (b"ALPC", &[8, 0, 0, 0]),
            (b"ALED", &[]),
            (b"ALLS", &[4, 0, 0, 0]),
            (b"ALED", &[]),
        ];
        let fields = fields.into_iter().map(|(kind, value)| Ok((*kind, value)));
        let read = orders(5, fields, &|id| id + 0x100).unwrap();
        let order = Order {
            quest: 5,
            priority: 60,
            alias: 3,
            packages: vec![0x107, 0x108],
        };
        assert_eq!(read, [order]);
    }
}
