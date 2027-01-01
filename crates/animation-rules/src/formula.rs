//! The formulas in behaviour files.
//!
//! A condition is a formula that is true when it is not zero. An expression gives a variable a
//! value, `iIsInSneak = 0`, or sends an event, `runStart if (Speed > 350)`. All numbers are reals:
//! a creature's `(Direction + (1/3)) * 3` would make no sense with whole numbers.

use color_eyre::{
    Result,
    eyre::{WrapErr, bail, ensure, eyre},
};

/// Deeper nesting than any file has; keeps a damaged file from filling the stack.
const DEEPEST: u32 = 64;
/// A row of operators becomes a tree as deep as it is long. The longest of the game has far fewer.
const MOST_TOKENS: usize = 1_000;

#[derive(Debug, Clone, PartialEq)]
pub enum Formula {
    Number(f32),
    /// The number that stands for the variable, as the caller's lookup gave it.
    Variable(u32),
    Negative(Box<Formula>),
    Not(Box<Formula>),
    Pair(Operator, Box<[Formula; 2]>),
    Call(Function, Vec<Formula>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operator {
    Or,
    And,
    Equal,
    Unequal,
    Less,
    AtMost,
    More,
    AtLeast,
    Plus,
    Minus,
    Times,
    Over,
    Remainder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Function {
    /// `cond(test, then, otherwise)`
    Choose,
    /// `clamp(value, lowest, highest)`
    Clamp,
    Absolute,
    Least,
    Most,
    /// Of an angle in radians.
    Cosine,
    /// Of an angle in degrees.
    SineOfDegrees,
}

/// What an expression does.
#[derive(Debug, Clone, PartialEq)]
pub enum Statement {
    Set { variable: String, value: Formula },
    Send { event: String, when: Formula },
}

impl Statement {
    pub fn parse(text: &str, variable: impl Fn(&str) -> Option<u32>) -> Result<Self> {
        let name_end = text
            .trim_start()
            .find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.')))
            .ok_or_else(|| eyre!("{text:?} does nothing"))?;
        let (name, rest) = text.trim_start().split_at(name_end);
        let rest = rest.trim_start();
        ensure!(!name.is_empty(), "{text:?} names nothing");
        if let Some(value) = rest.strip_prefix('=') {
            return Ok(Self::Set {
                variable: name.to_owned(),
                value: Formula::parse(value, variable)?,
            });
        }
        let when = rest
            .strip_prefix("if")
            .ok_or_else(|| eyre!("{text:?} is neither a value nor an event"))?;
        Ok(Self::Send {
            event: name.to_owned(),
            when: Formula::parse(when, variable)?,
        })
    }
}

impl Formula {
    /// `variable` gives the number of a variable by its name.
    pub fn parse(text: &str, variable: impl Fn(&str) -> Option<u32>) -> Result<Self> {
        let mut parser = Parser {
            tokens: tokens(text).wrap_err_with(|| format!("in {text:?}"))?,
            at: 0,
            depth: 0,
            variable,
        };
        let formula = parser.pairs(0).wrap_err_with(|| format!("in {text:?}"))?;
        ensure!(
            parser.at == parser.tokens.len(),
            "{text:?} goes on after its end"
        );
        Ok(formula)
    }

    pub fn is_true(&self, values: &impl Fn(u32) -> f32) -> bool {
        self.value(values) != 0.0
    }

    pub fn value(&self, values: &impl Fn(u32) -> f32) -> f32 {
        let truth = |is: bool| if is { 1.0 } else { 0.0 };
        match self {
            Self::Number(number) => *number,
            Self::Variable(variable) => values(*variable),
            Self::Negative(of) => -of.value(values),
            Self::Not(of) => truth(!of.is_true(values)),
            Self::Pair(operator, pair) => {
                let [left, right] = &**pair;
                let (left, right) = (left.value(values), right.value(values));
                match operator {
                    Operator::Or => truth(left != 0.0 || right != 0.0),
                    Operator::And => truth(left != 0.0 && right != 0.0),
                    Operator::Equal => truth(left == right),
                    Operator::Unequal => truth(left != right),
                    Operator::Less => truth(left < right),
                    Operator::AtMost => truth(left <= right),
                    Operator::More => truth(left > right),
                    Operator::AtLeast => truth(left >= right),
                    Operator::Plus => left + right,
                    Operator::Minus => left - right,
                    Operator::Times => left * right,
                    Operator::Over => left / right,
                    Operator::Remainder => left % right,
                }
            }
            Self::Call(function, given) => {
                let of = |at: usize| given[at].value(values);
                match function {
                    Function::Choose if given[0].is_true(values) => of(1),
                    Function::Choose => of(2),
                    // Files do give a lowest value above the highest, so no `f32::clamp`.
                    Function::Clamp => of(0).max(of(1)).min(of(2)),
                    Function::Absolute => of(0).abs(),
                    Function::Least => of(0).min(of(1)),
                    Function::Most => of(0).max(of(1)),
                    Function::Cosine => of(0).cos(),
                    Function::SineOfDegrees => of(0).to_radians().sin(),
                }
            }
        }
    }
}

impl Function {
    fn named(name: &str) -> Option<(Self, usize)> {
        Some(match name {
            "cond" => (Self::Choose, 3),
            "clamp" => (Self::Clamp, 3),
            "fabs" => (Self::Absolute, 1),
            "min" => (Self::Least, 2),
            "max" => (Self::Most, 2),
            "cos" => (Self::Cosine, 1),
            "sind" => (Self::SineOfDegrees, 1),
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Token<'a> {
    Number(f32),
    Name(&'a str),
    Pair(Operator),
    Not,
    Open,
    Close,
    Comma,
}

fn tokens(text: &str) -> Result<Vec<Token<'_>>> {
    let mut tokens = Vec::new();
    let mut rest = text.trim_start();
    while let Some(first) = rest.chars().next() {
        let is_number = |c: char| c.is_ascii_digit() || c == '.';
        let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let word = |is: fn(char) -> bool| rest.find(|c| !is(c)).unwrap_or(rest.len());
        let (token, length) = if is_number(first) {
            let length = word(|c| c.is_ascii_digit() || c == '.');
            let number = &rest[..length];
            let value = number
                .parse()
                .wrap_err_with(|| format!("{number:?} is no number"))?;
            (Token::Number(value), length)
        } else if is_name(first) {
            let length = word(|c| c.is_ascii_alphanumeric() || c == '_');
            (Token::Name(&rest[..length]), length)
        } else {
            const SIGNS: [(&str, Token); 17] = [
                ("&&", Token::Pair(Operator::And)),
                ("||", Token::Pair(Operator::Or)),
                ("==", Token::Pair(Operator::Equal)),
                ("!=", Token::Pair(Operator::Unequal)),
                ("<=", Token::Pair(Operator::AtMost)),
                (">=", Token::Pair(Operator::AtLeast)),
                ("<", Token::Pair(Operator::Less)),
                (">", Token::Pair(Operator::More)),
                ("+", Token::Pair(Operator::Plus)),
                ("-", Token::Pair(Operator::Minus)),
                ("*", Token::Pair(Operator::Times)),
                ("/", Token::Pair(Operator::Over)),
                ("%", Token::Pair(Operator::Remainder)),
                ("!", Token::Not),
                ("(", Token::Open),
                (")", Token::Close),
                (",", Token::Comma),
            ];
            let sign = SIGNS.iter().find(|(sign, _)| rest.starts_with(sign));
            let (sign, token) = sign.ok_or_else(|| eyre!("{first:?} means nothing"))?;
            (token.clone(), sign.len())
        };
        ensure!(tokens.len() < MOST_TOKENS, "too long");
        tokens.push(token);
        rest = rest[length..].trim_start();
    }
    Ok(tokens)
}

struct Parser<'a, F> {
    tokens: Vec<Token<'a>>,
    at: usize,
    depth: u32,
    variable: F,
}

impl<'a, F: Fn(&str) -> Option<u32>> Parser<'a, F> {
    fn next(&mut self) -> Option<Token<'a>> {
        let token = self.tokens.get(self.at).cloned();
        self.at += 1;
        token
    }

    fn expect(&mut self, token: Token) -> Result<()> {
        let found = self.next();
        ensure!(
            found.as_ref() == Some(&token),
            "{token:?} expected, not {found:?}"
        );
        Ok(())
    }

    /// Operators that bind at least as tightly as `level`, from the left.
    fn pairs(&mut self, level: u32) -> Result<Formula> {
        self.depth += 1;
        ensure!(self.depth <= DEEPEST, "nested too deeply");
        let mut left = self.single()?;
        while let Some(Token::Pair(operator)) = self.tokens.get(self.at) {
            let operator = *operator;
            let binds = match operator {
                Operator::Or => 0,
                Operator::And => 1,
                Operator::Equal | Operator::Unequal => 2,
                Operator::Less | Operator::AtMost | Operator::More | Operator::AtLeast => 3,
                Operator::Plus | Operator::Minus => 4,
                Operator::Times | Operator::Over | Operator::Remainder => 5,
            };
            if binds < level {
                break;
            }
            self.at += 1;
            let right = self.pairs(binds + 1)?;
            left = Formula::Pair(operator, Box::new([left, right]));
        }
        self.depth -= 1;
        Ok(left)
    }

    fn single(&mut self) -> Result<Formula> {
        self.depth += 1;
        ensure!(self.depth <= DEEPEST, "nested too deeply");
        let formula = match self.next() {
            Some(Token::Number(number)) => Formula::Number(number),
            Some(Token::Not) => Formula::Not(Box::new(self.single()?)),
            Some(Token::Pair(Operator::Minus)) => Formula::Negative(Box::new(self.single()?)),
            Some(Token::Open) => {
                let inner = self.pairs(0)?;
                self.expect(Token::Close)?;
                inner
            }
            Some(Token::Name(name)) if self.tokens.get(self.at) == Some(&Token::Open) => {
                let (function, count) =
                    Function::named(name).ok_or_else(|| eyre!("the unknown function {name}"))?;
                self.at += 1;
                let mut given = vec![self.pairs(0)?];
                while given.len() < count {
                    self.expect(Token::Comma)?;
                    given.push(self.pairs(0)?);
                }
                self.expect(Token::Close)?;
                Formula::Call(function, given)
            }
            Some(Token::Name(name)) => Formula::Variable(
                (self.variable)(name).ok_or_else(|| eyre!("the unknown variable {name}"))?,
            ),
            other => bail!("a value expected, not {other:?}"),
        };
        self.depth -= 1;
        Ok(formula)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAMES: [&str; 4] = ["Speed", "Direction", "iWantBlock", "IsNPC"];

    fn variable(name: &str) -> Option<u32> {
        NAMES
            .iter()
            .position(|known| *known == name)
            .map(|at| at as u32)
    }

    fn value(text: &str, values: [f32; 4]) -> f32 {
        let formula = Formula::parse(text, variable).unwrap();
        formula.value(&|variable| values[variable as usize])
    }

    #[test]
    fn operators_bind_as_in_c() {
        for (text, expected) in [
            ("1 + 2 * 3", 7.0),
            ("(1 + 2) * 3", 9.0),
            ("8 - 3 - 2", 3.0),
            ("8 / 4 / 2", 1.0),
            ("1/4", 0.25),
            ("7.5 % 2", 1.5),
            ("-2 * -3", 6.0),
            ("1 || 0 && 0", 1.0),
            ("(1 || 0) && 0", 0.0),
            ("1 + 1 == 2 && 3 > 2", 1.0),
            ("!0 + 1", 2.0),
            (".25 < 0.5", 1.0),
            ("cond(0, 5, clamp(9, 0, 4))", 4.0),
            ("clamp(1, 5, 3)", 3.0),
            ("fabs(-2) + min(1, 2) + max(1, 2)", 5.0),
            ("cos(0)", 1.0),
            ("sind(90)", 1.0),
        ] {
            assert_eq!(value(text, [0.0; 4]), expected, "{text}");
        }
    }

    #[test]
    fn variables_and_statements() {
        let values = [400.0, 0.5, 1.0, 0.0];
        assert_eq!(value("(iWantBlock == 1) && (IsNPC != 1)", values), 1.0);
        let run = Statement::parse("runStart if (Speed > 350)", variable).unwrap();
        let Statement::Send { event, when } = run else {
            panic!("{run:?}")
        };
        assert_eq!(event, "runStart");
        assert!(when.is_true(&|variable| values[variable as usize]));
        let set = Statement::parse("  Speed = (Direction == .5)", variable).unwrap();
        assert!(matches!(set, Statement::Set { variable, .. } if variable == "Speed"));
        let sound = Statement::parse("SoundPlay.WPNBowZoomIn if(1)", variable).unwrap();
        assert!(
            matches!(sound, Statement::Send { event, .. } if event == "SoundPlay.WPNBowZoomIn")
        );
    }

    #[test]
    fn broken_formulas_are_refused() {
        for text in [
            "",
            "Speed >",
            "(Speed",
            "Speed 3",
            "Unknown == 1",
            "sqrt(4)",
            "min(1)",
            "1.2.3",
            "Speed $ 2",
            "Speed > .3 , < .7",
        ] {
            assert!(Formula::parse(text, variable).is_err(), "{text}");
        }
        assert!(Formula::parse(&"(".repeat(100_000), variable).is_err());
        assert!(Formula::parse(&"!".repeat(100_000), variable).is_err());
        let row = |length: usize| format!("1{}", " + 1".repeat(length));
        assert_eq!(value(&row(400), [0.0; 4]), 401.0);
        assert!(Formula::parse(&row(100_000), variable).is_err());
        assert!(Statement::parse("Speed", variable).is_err());
        assert!(Statement::parse("Speed of light", variable).is_err());
    }
}
