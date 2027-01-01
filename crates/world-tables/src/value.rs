use std::cmp::Ordering;

/// A value as the converter stored it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Value<'a> {
    Null,
    Integer(i64),
    Real(f64),
    Text(&'a str),
    Blob(&'a [u8]),
}

impl Value<'_> {
    fn rank(&self) -> u8 {
        match self {
            Self::Null => 0,
            Self::Integer(_) | Self::Real(_) => 1,
            Self::Text(_) => 2,
            Self::Blob(_) => 3,
        }
    }

    /// The order of SQLite: missing values, numbers, text, bytes.
    pub fn compare(&self, other: &Value<'_>) -> Ordering {
        match (*self, *other) {
            (Value::Integer(a), Value::Integer(b)) => a.cmp(&b),
            (Value::Real(a), Value::Real(b)) => {
                // Zero is zero with either sign. The other numbers are in order as they are.
                a.partial_cmp(&b).unwrap_or_else(|| a.total_cmp(&b))
            }
            (Value::Integer(a), Value::Real(b)) => compare_mixed(a, b),
            (Value::Real(a), Value::Integer(b)) => compare_mixed(b, a).reverse(),
            (Value::Text(a), Value::Text(b)) => a.as_bytes().cmp(b.as_bytes()),
            (Value::Blob(a), Value::Blob(b)) => a.cmp(b),
            _ => self.rank().cmp(&other.rank()),
        }
    }

    pub(crate) fn describe(&self) -> String {
        match self {
            Self::Null => "nothing".to_owned(),
            Self::Integer(value) => format!("the whole number {value}"),
            Self::Real(value) => format!("the number {value}"),
            Self::Text(value) => format!("a text of {} bytes", value.len()),
            Self::Blob(value) => format!("{} bytes of data", value.len()),
        }
    }
}

/// An integer beside a real number, without rounding the integer: above 2^53 not every whole number
/// is a real one.
fn compare_mixed(integer: i64, real: f64) -> Ordering {
    /// The first real number above every `i64`.
    const ABOVE: f64 = 9_223_372_036_854_775_808.0;
    if real.is_nan() {
        return (integer as f64).total_cmp(&real);
    }
    if real >= ABOVE {
        return Ordering::Less;
    }
    if real < -ABOVE {
        return Ordering::Greater;
    }
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a whole number inside the range of `i64`"
    )]
    let whole = real.floor() as i64;
    let has_more = real > real.floor();
    integer.cmp(&whole).then(if has_more {
        Ordering::Less
    } else {
        Ordering::Equal
    })
}

impl From<u32> for Value<'_> {
    fn from(value: u32) -> Self {
        Self::Integer(value.into())
    }
}

impl From<i32> for Value<'_> {
    fn from(value: i32) -> Self {
        Self::Integer(value.into())
    }
}

impl From<i64> for Value<'_> {
    fn from(value: i64) -> Self {
        Self::Integer(value)
    }
}

impl From<f64> for Value<'_> {
    fn from(value: f64) -> Self {
        Self::Real(value)
    }
}

impl From<bool> for Value<'_> {
    fn from(value: bool) -> Self {
        Self::Integer(value.into())
    }
}

impl<'a> From<&'a str> for Value<'a> {
    fn from(value: &'a str) -> Self {
        Self::Text(value)
    }
}

impl<'a, T: Into<Value<'a>>> From<Option<T>> for Value<'a> {
    fn from(value: Option<T>) -> Self {
        value.map_or(Self::Null, Into::into)
    }
}

/// A type that a stored value can be read as. A value of another kind, or one out of range, is
/// refused. The rules are those of the SQLite library that the converter uses.
pub trait FromValue<'a>: Sized {
    fn from_value(value: Value<'a>) -> Option<Self>;
}

impl<'a> FromValue<'a> for Value<'a> {
    fn from_value(value: Value<'a>) -> Option<Self> {
        Some(value)
    }
}

macro_rules! whole_numbers {
    ($($kind:ty),*) => {$(
        impl FromValue<'_> for $kind {
            fn from_value(value: Value<'_>) -> Option<Self> {
                match value {
                    Value::Integer(value) => value.try_into().ok(), // silent-ok: the caller reports it
                    _ => None,
                }
            }
        }
    )*};
}
whole_numbers!(i8, i16, i32, i64, u8, u16, u32, u64, usize);

impl FromValue<'_> for bool {
    fn from_value(value: Value<'_>) -> Option<Self> {
        i64::from_value(value).map(|value| value != 0)
    }
}

impl FromValue<'_> for f64 {
    fn from_value(value: Value<'_>) -> Option<Self> {
        match value {
            Value::Integer(value) => Some(value as Self),
            Value::Real(value) => Some(value),
            _ => None,
        }
    }
}

impl FromValue<'_> for f32 {
    fn from_value(value: Value<'_>) -> Option<Self> {
        f64::from_value(value).map(|value| value as Self)
    }
}

impl<'a> FromValue<'a> for &'a str {
    fn from_value(value: Value<'a>) -> Option<Self> {
        match value {
            Value::Text(value) => Some(value),
            _ => None,
        }
    }
}

impl FromValue<'_> for String {
    fn from_value(value: Value<'_>) -> Option<Self> {
        <&str>::from_value(value).map(str::to_owned)
    }
}

impl<'a> FromValue<'a> for &'a [u8] {
    fn from_value(value: Value<'a>) -> Option<Self> {
        match value {
            Value::Blob(value) => Some(value),
            _ => None,
        }
    }
}

impl FromValue<'_> for Vec<u8> {
    fn from_value(value: Value<'_>) -> Option<Self> {
        <&[u8]>::from_value(value).map(<[u8]>::to_vec)
    }
}

impl<'a, T: FromValue<'a>> FromValue<'a> for Option<T> {
    fn from_value(value: Value<'a>) -> Option<Self> {
        match value {
            Value::Null => Some(None),
            value => T::from_value(value).map(Some),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_compare_as_in_sqlite() {
        let compare = |a: Value<'_>, b: Value<'_>| {
            assert_eq!(a.compare(&b), b.compare(&a).reverse());
            a.compare(&b)
        };
        let (real, whole) = (Value::Real, Value::Integer);
        assert_eq!(compare(real(-0.0), real(0.0)), Ordering::Equal);
        assert_eq!(compare(real(-0.0), whole(0)), Ordering::Equal);
        // 2^53 is the last of the whole numbers that are all real ones.
        let large = 9_007_199_254_740_993;
        assert_eq!(
            compare(whole(large), real(9_007_199_254_740_992.0)),
            Ordering::Greater
        );
        assert_eq!(compare(whole(-3), real(-2.5)), Ordering::Less);
        assert_eq!(compare(whole(-2), real(-2.5)), Ordering::Greater);
        assert_eq!(compare(whole(i64::MAX), real(9.3e18)), Ordering::Less);
        assert_eq!(compare(whole(i64::MIN), real(-9.3e18)), Ordering::Greater);
        assert_eq!(
            compare(whole(i64::MIN), real(i64::MIN as f64)),
            Ordering::Equal
        );
    }
}
