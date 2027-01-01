//! Reads AI packages: what an actor does, where, and when.
//!
//! Most packages say only which template they follow and fill in its inputs, such as a place. The
//! template holds the steps, as a tree: a sequence walks to the place first and then sits down.

use color_eyre::eyre::{Result, bail, ensure, eyre};
use std::collections::HashMap;

/// Turns a form ID of the file into one of the whole load order.
pub type Forms<'a> = &'a dyn Fn(u32) -> u32;
pub type Field<'a> = ([u8; 4], &'a [u8]);

/// How deep the steps of a package may lie in each other. Skyrim's go to a handful.
const DEEPEST: usize = 32;
/// The package chooses how fast to walk. Without it the value in the file means nothing.
const HAS_SPEED: u32 = 0x2000;

#[derive(Debug, Clone, PartialEq)]
pub struct Package {
    pub name: String,
    pub flags: u32,
    /// Of the packages for special cases, such as combat; see the file format's documentation.
    pub interrupt_flags: u16,
    /// `None` leaves it to the step.
    pub speed: Option<Speed>,
    pub schedule: Schedule,
    /// Whether the package has conditions of its own. The converted data holds them.
    pub conditions: usize,
    pub owner_quest: u32,
    pub template: u32,
    /// By the number that the steps use for them.
    pub inputs: HashMap<u8, Input>,
    /// Only a template has steps of its own.
    pub steps: Option<Step>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Speed {
    Walk,
    Jog,
    Run,
    FastWalk,
}

/// When a package may run. Every `None` means any time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Schedule {
    /// From 0.
    pub month: Option<u8>,
    pub day: Option<Day>,
    /// The day of the month, from 1.
    pub date: Option<u8>,
    pub hour: Option<u8>,
    pub minute: Option<u8>,
    pub minutes: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Day {
    /// From 0 for Sundas.
    Week(u8),
    Weekdays,
    Weekends,
    MondayWednesdayFriday,
    TuesdayThursday,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    Bool(bool),
    Int(i32),
    Float(f32),
    /// How far to look for things.
    Objects(f32),
    Place(Place),
    Target(Target),
    /// What to say; the steps that talk look it up by themselves.
    Topic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub at: At,
    pub radius: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum At {
    Reference(u32),
    Cell(u32),
    /// Where the actor is when the package begins.
    Here,
    /// Where the actor was placed.
    Editor,
    Object(u32),
    Kind(u32),
    /// The reference that the actor links to with this keyword, or without one.
    Linked(u32),
    /// The place of the package itself.
    Package,
    Alias(u32),
    AliasPlace(u32),
    /// Around the actor, wherever it is.
    Myself,
    /// Another way to say where, by its number in the file.
    Other(i32, u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    pub what: What,
    pub count: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    Reference(u32),
    Object(u32),
    Kind(u32),
    Linked(u32),
    Alias(u32),
    Myself,
    Other(i32, u32),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    /// As the file has them.
    pub conditions: Vec<[u8; 32]>,
    pub does: Does,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Does {
    /// One after the other.
    Sequence(Vec<Step>, bool),
    /// All at the same time.
    Together(Vec<Step>),
    /// The first whose conditions hold, looked at again all the time.
    First(Vec<Step>),
    /// One of them by chance.
    Random(Vec<Step>),
    Procedure(Procedure),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Procedure {
    pub name: String,
    /// The package has done its work once this step is over.
    pub completes: bool,
    pub inputs: Vec<u8>,
}

impl Package {
    pub fn read<'a>(fields: impl Iterator<Item = Result<Field<'a>>>, forms: Forms) -> Result<Self> {
        let fields = fields.collect::<Result<Vec<_>>>()?;
        let mut fields = Fields(&fields);
        let mut package = Self {
            name: String::new(),
            flags: 0,
            interrupt_flags: 0,
            speed: None,
            schedule: Schedule::default(),
            conditions: 0,
            owner_quest: 0,
            template: 0,
            inputs: HashMap::new(),
            steps: None,
        };
        let inputs = loop {
            let (kind, value) = fields.next()?;
            match &kind {
                b"EDID" => package.name = text(value),
                b"PKDT" => {
                    package.flags = u32_at(value, 0)?;
                    let speed = byte(value, 6)?;
                    package.speed = match speed {
                        _ if package.flags & HAS_SPEED == 0 => None,
                        0 => Some(Speed::Walk),
                        1 => Some(Speed::Jog),
                        2 => Some(Speed::Run),
                        3 => Some(Speed::FastWalk),
                        other => bail!("the speed {other} is unknown"),
                    };
                    package.interrupt_flags = u32_at(value, 8)? as u16;
                }
                b"PSDT" => package.schedule = Schedule::read(value)?,
                b"CTDA" => package.conditions += 1,
                b"QNAM" => package.owner_quest = forms(u32_at(value, 0)?),
                b"PKCU" => {
                    package.template = forms(u32_at(value, 4)?);
                    break u32_at(value, 0)? as usize;
                }
                _ => {}
            }
        };
        let mut values: Vec<Option<Input>> = Vec::new();
        let mut kind_of_input = None;
        let mut numbers = Vec::new();
        loop {
            let (kind, value) = fields.next()?;
            match &kind {
                b"ANAM" => {
                    kind_of_input = Some(text(value));
                    values.push(None);
                }
                b"UNAM" => numbers.push(byte(value, 0)?),
                b"XNAM" => break,
                _ => {
                    let (Some(kind_of_input), Some(last)) = (&kind_of_input, values.last_mut())
                    else {
                        bail!("{} stands before the inputs", name(&kind));
                    };
                    if let Some(input) = Input::read(kind_of_input, &kind, value, forms)? {
                        *last = Some(input);
                    }
                }
            }
        }
        ensure!(
            values.len() == inputs && numbers.len() == inputs,
            "{inputs} inputs are announced, {} given and {} numbered",
            values.len(),
            numbers.len()
        );
        let given = numbers.into_iter().zip(values);
        package.inputs = given
            .filter_map(|(number, value)| Some((number, value?)))
            .collect();
        if fields.peek() == Some(*b"ANAM") {
            package.steps = Some(Step::read(&mut fields, 0)?);
        }
        Ok(package)
    }
}

impl Schedule {
    fn read(value: &[u8]) -> Result<Self> {
        let at = |at| -> Result<Option<u8>> {
            let value = byte(value, at)?;
            Ok((value < 0x80).then_some(value))
        };
        let day = match at(1)? {
            None | Some(127) => None,
            Some(day @ 0..=6) => Some(Day::Week(day)),
            Some(7) => Some(Day::Weekdays),
            Some(8) => Some(Day::Weekends),
            Some(9) => Some(Day::MondayWednesdayFriday),
            Some(10) => Some(Day::TuesdayThursday),
            Some(other) => bail!("the day {other} is unknown"),
        };
        Ok(Self {
            month: at(0)?,
            day,
            date: at(2)?.filter(|date| *date != 0),
            hour: at(3)?,
            minute: at(4)?,
            minutes: u32_at(value, 8)?,
        })
    }
}

impl Input {
    fn read(input: &str, field: &[u8; 4], value: &[u8], forms: Forms) -> Result<Option<Self>> {
        let number = || u32_at(value, 0);
        Ok(Some(match (input, field) {
            ("Bool", b"CNAM") => Self::Bool(byte(value, 0)? != 0),
            ("Int", b"CNAM") => Self::Int(number()? as i32),
            ("Float", b"CNAM") => Self::Float(f32::from_bits(number()?)),
            ("ObjectList", b"CNAM") => Self::Objects(f32::from_bits(number()?)),
            (_, b"PLDT") => Self::Place(Place::read(value, forms)?),
            (_, b"PTDA") => Self::Target(Target::read(value, forms)?),
            ("Topic", _) => Self::Topic,
            // The older files repeat some values in a field that the game does not need.
            (_, b"BNAM") => return Ok(None),
            _ => bail!("the input {input} is given by {}", name(field)),
        }))
    }
}

impl Place {
    fn read(value: &[u8], forms: Forms) -> Result<Self> {
        let (kind, id) = (u32_at(value, 0)? as i32, u32_at(value, 4)?);
        let at = match kind {
            0 => At::Reference(forms(id)),
            1 => At::Cell(forms(id)),
            2 => At::Here,
            3 => At::Editor,
            4 => At::Object(forms(id)),
            5 => At::Kind(id),
            6 => At::Linked(forms(id)),
            7 => At::Package,
            8 => At::Alias(id),
            9 => At::AliasPlace(id),
            12 => At::Myself,
            other => At::Other(other, id),
        };
        Ok(Self {
            at,
            radius: u32_at(value, 8)?,
        })
    }
}

impl Target {
    fn read(value: &[u8], forms: Forms) -> Result<Self> {
        let (kind, id) = (u32_at(value, 0)? as i32, u32_at(value, 4)?);
        let what = match kind {
            0 => What::Reference(forms(id)),
            1 => What::Object(forms(id)),
            2 => What::Kind(id),
            3 => What::Linked(forms(id)),
            4 => What::Alias(id),
            6 => What::Myself,
            other => What::Other(other, id),
        };
        Ok(Self {
            what,
            count: u32_at(value, 8)? as i32,
        })
    }
}

impl Step {
    fn read(fields: &mut Fields, depth: usize) -> Result<Self> {
        ensure!(depth < DEEPEST, "the steps lie too deep in each other");
        let (kind, value) = fields.next()?;
        ensure!(&kind == b"ANAM", "a step begins with {}", name(&kind));
        let step = text(value);
        let (kind, value) = fields.next()?;
        ensure!(&kind == b"CITC", "{step} goes on with {}", name(&kind));
        let count = u32_at(value, 0)? as usize;
        let mut conditions = Vec::new();
        while let Some(condition) = fields.take(b"CTDA") {
            let condition = condition.try_into();
            conditions.push(condition.map_err(|_| eyre!("a condition of {step} is cut"))?);
            while fields.take(b"CIS1").is_some() || fields.take(b"CIS2").is_some() {}
        }
        ensure!(
            conditions.len() == count,
            "{step} has not all of its {count} conditions"
        );
        if step == "Procedure" {
            return Ok(Self {
                conditions,
                does: Does::Procedure(Procedure::read(fields)?),
            });
        }
        let Some(branch) = fields.take(b"PRCB") else {
            bail!("{step} does not say how many steps it has");
        };
        let (count, flags) = (u32_at(branch, 0)?, u32_at(branch, 4)?);
        let steps = (0..count)
            .map(|_| Self::read(fields, depth + 1))
            .collect::<Result<Vec<_>>>()?;
        let does = match step.as_str() {
            "Sequence" => Does::Sequence(steps, flags & 1 != 0),
            "Simultaneous" => Does::Together(steps),
            "Stacked" => Does::First(steps),
            "Random" => Does::Random(steps),
            other => bail!("the step {other} is unknown"),
        };
        Ok(Self { conditions, does })
    }

    /// Every procedure of the step and of the steps in it.
    pub fn procedures(&self) -> Vec<&Procedure> {
        match &self.does {
            Does::Procedure(procedure) => vec![procedure],
            Does::Sequence(steps, _)
            | Does::Together(steps)
            | Does::First(steps)
            | Does::Random(steps) => steps.iter().flat_map(Self::procedures).collect(),
        }
    }
}

impl Procedure {
    fn read(fields: &mut Fields) -> Result<Self> {
        let Some(name) = fields.take(b"PNAM") else {
            bail!("a procedure has no name");
        };
        let flags = fields
            .take(b"FNAM")
            .map_or(Ok(0), |flags| u32_at(flags, 0))?;
        let mut inputs = Vec::new();
        while let Some(input) = fields.take(b"PKC2") {
            inputs.push(byte(input, 0)?);
        }
        // Packages that run with other flags while this step does.
        while fields.take(b"PFO2").is_some() || fields.take(b"PFOR").is_some() {}
        Ok(Self {
            name: text(name),
            completes: flags & 1 != 0,
            inputs,
        })
    }
}

struct Fields<'a, 'b>(&'a [Field<'b>]);

impl<'b> Fields<'_, 'b> {
    fn next(&mut self) -> Result<Field<'b>> {
        let (first, left) = self
            .0
            .split_first()
            .ok_or_else(|| eyre!("it ends too early"))?;
        self.0 = left;
        Ok(*first)
    }

    fn peek(&self) -> Option<[u8; 4]> {
        self.0.first().map(|field| field.0)
    }

    fn take(&mut self, kind: &[u8; 4]) -> Option<&'b [u8]> {
        let (field, left) = self.0.split_first().filter(|(field, _)| field.0 == *kind)?;
        self.0 = left;
        Some(field.1)
    }
}

fn name(kind: &[u8; 4]) -> String {
    String::from_utf8_lossy(kind).into_owned()
}

fn text(value: &[u8]) -> String {
    let end = value
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(value.len());
    String::from_utf8_lossy(&value[..end]).into_owned()
}

fn byte(value: &[u8], at: usize) -> Result<u8> {
    value
        .get(at)
        .copied()
        .ok_or_else(|| eyre!("a field is only {} bytes long", value.len()))
}

fn u32_at(value: &[u8], at: usize) -> Result<u32> {
    let bytes = value
        .get(at..at + 4)
        .and_then(|bytes| bytes.try_into().ok());
    let bytes = bytes.ok_or_else(|| eyre!("a field is only {} bytes long", value.len()))?;
    Ok(u32::from_le_bytes(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(fields: &[(&[u8; 4], &[u8])]) -> Result<Package> {
        let fields = fields.iter().map(|(kind, value)| Ok((**kind, *value)));
        Package::read(fields, &|id| id + 0x0500_0000)
    }

    const DATA: [u8; 12] = [0, 0x20, 0, 0, 18, 0, 2, 0, 0, 0, 0, 0];
    const NIGHT: [u8; 12] = [255, 7, 0, 22, 255, 0, 0, 0, 224, 1, 0, 0];
    const TWO_INPUTS: [u8; 12] = [2, 0, 0, 0, 9, 0, 0, 0, 0, 0, 0, 0];

    #[test]
    fn a_package_fills_in_its_template() {
        let package = read(&[
            (b"EDID", b"Night\0"),
            (b"PKDT", &DATA),
            (b"PSDT", &NIGHT),
            (b"CTDA", &[0; 32]),
            (b"PKCU", &TWO_INPUTS),
            (b"ANAM", b"Location\0"),
            (b"PLDT", &[0, 0, 0, 0, 7, 0, 0, 0, 0, 1, 0, 0]),
            (b"ANAM", b"Bool\0"),
            (b"CNAM", &[1]),
            (b"UNAM", &[4]),
            (b"UNAM", &[2]),
            (b"XNAM", &[5]),
            (b"POBA", b""),
        ])
        .unwrap();
        assert_eq!(
            (package.name.as_str(), package.template),
            ("Night", 0x0500_0009)
        );
        assert_eq!((package.speed, package.conditions), (Some(Speed::Run), 1));
        let night = Schedule {
            day: Some(Day::Weekdays),
            hour: Some(22),
            minutes: 480,
            ..Default::default()
        };
        assert_eq!(package.schedule, night);
        let place = Place {
            at: At::Reference(0x0500_0007),
            radius: 256,
        };
        assert_eq!(package.inputs[&4], Input::Place(place));
        assert_eq!(package.inputs[&2], Input::Bool(true));
        assert!(package.steps.is_none());
    }

    #[test]
    fn a_template_has_a_tree_of_steps() {
        let none: (&[u8; 4], &[u8]) = (b"CITC", &[0; 4]);
        let template = |children: u8| {
            read(&[
                (b"PKCU", &[0; 12]),
                (b"XNAM", &[0]),
                (b"ANAM", b"Sequence\0"),
                none,
                (b"PRCB", &[children, 0, 0, 0, 1, 0, 0, 0]),
                (b"ANAM", b"Procedure\0"),
                (b"CITC", &[1, 0, 0, 0]),
                (b"CTDA", &[3; 32]),
                (b"PNAM", b"Travel\0"),
                (b"FNAM", &[0; 4]),
                (b"PKC2", &[6]),
                (b"ANAM", b"Simultaneous\0"),
                none,
                (b"PRCB", &[1, 0, 0, 0, 0, 0, 0, 0]),
                (b"ANAM", b"Procedure\0"),
                none,
                (b"PNAM", b"Sit\0"),
                (b"FNAM", &[1, 0, 0, 0]),
                (b"UNAM", &[6]),
            ])
        };
        let steps = template(2).unwrap().steps.unwrap();
        let found: Vec<_> = steps
            .procedures()
            .iter()
            .map(|step| (step.name.clone(), step.completes, step.inputs.clone()))
            .collect();
        assert_eq!(
            found,
            [
                ("Travel".into(), false, vec![6]),
                ("Sit".into(), true, vec![])
            ]
        );
        let Does::Sequence(steps, true) = steps.does else {
            panic!("{steps:?}");
        };
        assert_eq!(
            (steps[0].conditions.len(), steps[1].conditions.len()),
            (1, 0)
        );
        assert!(matches!(steps[1].does, Does::Together(_)));
        assert!(template(3).is_err());
    }

    #[test]
    fn an_input_without_a_number_is_refused() {
        let input = (b"ANAM", &b"Bool\0"[..]);
        let fields = [
            (b"PKCU", &[1; 12][..]),
            input,
            (b"CNAM", &[1]),
            (b"XNAM", &[0]),
        ];
        assert!(read(&fields).is_err());
    }
}
