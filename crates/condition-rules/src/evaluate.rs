//! Evaluation of a condition list over a source of facts.

use std::fmt;

use crate::item::{Comparison, ConditionItem, Flags, FormId, RunOn};
use crate::verdict::{Verdict, combine};

/// What a condition list is about. `None` means that there is none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Scope {
    /// The quest that owns the conditions. Alias numbers belong to it.
    pub quest: Option<FormId>,
    /// The reference that the conditions are checked for.
    pub subject: Option<FormId>,
    /// The other reference, for example the one that a spell hits.
    pub target: Option<FormId>,
    /// The package that owns the conditions. The numbers of package data belong to it.
    pub package: Option<FormId>,
}

/// One question to the game: the answer of a condition function.
#[derive(Clone, Copy, Debug)]
pub struct Call<'a> {
    /// The condition. Its flags tell how to read the parameters: a provider that does not handle
    /// [`Flags::USE_ALIASES`] or [`Flags::USE_PACKAGE_DATA`] must answer with an
    /// [`UnknownReason`] when one is set.
    pub item: &'a ConditionItem,
    /// The references after run-on and swap. What a missing one means depends on the function.
    pub scope: Scope,
}

/// Source of game facts. The engine implements it, and tests use a fake one.
///
/// An implementation that has no answer returns an [`UnknownReason`]. It must not make up a number.
pub trait Facts {
    /// Answer a condition function. Return [`UnknownReason::Function`] for one that is not
    /// implemented.
    fn function(&self, call: Call<'_>) -> Result<f32, UnknownReason>;

    /// Read the current value of a global. `None` when it cannot be read.
    fn global(&self, global: FormId) -> Option<f32>;

    /// Find the reference for a run-on other than subject, target and reference, which the
    /// evaluator resolves itself. `Ok(None)` states that there is none, for example that the
    /// subject has no combat target. The default finds nothing and says so.
    fn run_on(&self, call: Call<'_>) -> Result<Option<FormId>, UnknownReason> {
        Err(UnknownReason::RunOn(call.item.run_on))
    }

    /// Whether the condition fails when its run-on is known to find nothing. The default is that the
    /// function is asked without a subject.
    fn needs_subject(&self, _function: u16) -> bool {
        false
    }
}

/// Why a condition has no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum UnknownReason {
    /// No provider implements the function.
    Function,
    /// The function is implemented, but this fact is not available. The text names the fact.
    Fact(&'static str),
    /// The function needs a subject, but there is none. The retail result is unverified, so none is
    /// assumed.
    NoSubject,
    /// The function needs the quest that owns the conditions, but there is none.
    NoQuest,
    /// This parameter, 0 or 1, did not survive conversion.
    ParameterMissing(usize),
    /// The facts are available, but the rule for this case is unverified. The text names the open
    /// question.
    Unsettled(&'static str),
    /// A global, in the comparison or asked for by the function, cannot be read.
    Global(FormId),
    /// The authored comparison value did not survive conversion.
    ComparisonMissing,
    /// The reference that the condition runs on cannot be determined.
    RunOn(RunOn),
    /// The condition names a reference that did not survive conversion.
    ReferenceMissing,
}

impl fmt::Display for UnknownReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Function => write!(f, "the function is not implemented"),
            Self::Fact(fact) => write!(f, "{fact} is not available"),
            Self::NoSubject => write!(f, "there is no subject"),
            Self::NoQuest => write!(f, "there is no quest that owns the conditions"),
            Self::ParameterMissing(slot) => write!(f, "parameter {slot} is missing"),
            Self::Unsettled(question) => write!(f, "it is not settled {question}"),
            Self::Global(FormId(id)) => write!(f, "global {id:08X} cannot be read"),
            Self::ComparisonMissing => write!(f, "the comparison value is missing"),
            Self::RunOn(run_on) => write!(f, "run-on {run_on:?} cannot be resolved"),
            Self::ReferenceMissing => write!(f, "the named reference is missing"),
        }
    }
}

/// One condition that could not be answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Unknown {
    /// Position of the condition in its list, from 0.
    pub position: usize,
    /// Number of the condition function.
    pub function: u16,
    /// What was missing.
    pub reason: UnknownReason,
}

/// Result of a condition list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Evaluation {
    /// Whether the list passes.
    pub verdict: Verdict,
    /// Every condition without an answer, also when the others decide the verdict.
    pub unknowns: Vec<Unknown>,
}

/// Error of [`Evaluation::strict`]: a list with conditions that could not be answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Strict(pub Vec<Unknown>);

impl fmt::Display for Strict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "conditions without an answer:")?;
        for unknown in &self.0 {
            write!(
                f,
                " [{}] function {}: {};",
                unknown.position, unknown.function, unknown.reason
            )?;
        }
        Ok(())
    }
}

impl std::error::Error for Strict {}

impl Evaluation {
    /// The plain answer, for tests. Fails on any unanswered condition, also on one that did not
    /// change the verdict.
    pub fn strict(self) -> Result<bool, Strict> {
        match self.verdict {
            Verdict::True if self.unknowns.is_empty() => Ok(true),
            Verdict::False if self.unknowns.is_empty() => Ok(false),
            Verdict::True | Verdict::False | Verdict::Unknown => Err(Strict(self.unknowns)),
        }
    }
}

/// Evaluate a condition list. An empty list passes.
///
/// Every condition is asked, also when an earlier one already decides the list, so that the report
/// of unknown conditions is complete.
pub fn evaluate(list: &[ConditionItem], scope: Scope, facts: &(impl Facts + ?Sized)) -> Evaluation {
    evaluate_block(list, scope, facts, 0, 0, &mut |_| {})
}

/// One step of the actual short-circuit evaluation. The item at `position`
/// contains the authored operator, arguments and run-on.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ConditionTrace {
    /// Zero-based index in the original list.
    pub position: usize,
    /// Zero-based group of alternatives.
    pub group: usize,
    /// Effective subjects after resolving the run-on. Absent if unresolved or skipped.
    pub scope: Option<Scope>,
    /// Raw provider answer, if available.
    pub answer: Option<f32>,
    /// Right-hand side, if read.
    pub expected: Option<f32>,
    /// Absent when an earlier group failed. An error explains an unknown result.
    pub result: Option<Result<bool, UnknownReason>>,
}

fn evaluate_block(
    list: &[ConditionItem],
    scope: Scope,
    facts: &(impl Facts + ?Sized),
    offset: usize,
    group: usize,
    trace: &mut impl FnMut(ConditionTrace),
) -> Evaluation {
    let mut unknowns = Vec::new();
    let verdict = combine(list.iter().enumerate().map(|(position, item)| {
        let mut step = ConditionTrace {
            position: offset + position,
            group,
            ..Default::default()
        };
        let result = check(item, scope, facts, &mut step);
        step.result = Some(result);
        trace(step);
        let verdict = match result {
            Ok(passes) => Verdict::from(passes),
            Err(reason) => {
                unknowns.push(Unknown {
                    position,
                    function: item.function,
                    reason,
                });
                Verdict::Unknown
            }
        };
        (verdict, item.flags.contains(Flags::OR))
    }));
    Evaluation { verdict, unknowns }
}

/// Evaluate a condition list up to the first block that certainly fails.
///
/// The verdict is the one of [`evaluate`]. A list that fails has an incomplete report: it is for
/// callers that ask many lists, most of which fail.
pub fn evaluate_until_failed(
    list: &[ConditionItem],
    scope: Scope,
    facts: &(impl Facts + ?Sized),
) -> Evaluation {
    evaluate_groups::<false>(list, scope, facts, |_| {})
}

/// Like [evaluate_until_failed], reporting each position once without replaying providers.
pub fn evaluate_traced(
    list: &[ConditionItem],
    scope: Scope,
    facts: &(impl Facts + ?Sized),
    trace: impl FnMut(ConditionTrace),
) -> Evaluation {
    evaluate_groups::<true>(list, scope, facts, trace)
}

fn evaluate_groups<const REPORT_SKIPPED: bool>(
    list: &[ConditionItem],
    scope: Scope,
    facts: &(impl Facts + ?Sized),
    mut trace: impl FnMut(ConditionTrace),
) -> Evaluation {
    let mut whole = Evaluation {
        verdict: Verdict::True,
        unknowns: Vec::new(),
    };
    let mut asked = 0;
    for (group, block) in list
        .split_inclusive(|item| !item.flags.contains(Flags::OR))
        .enumerate()
    {
        if whole.verdict == Verdict::False {
            for position in asked..asked + block.len() {
                trace(ConditionTrace {
                    position,
                    group,
                    ..Default::default()
                });
            }
            asked += block.len();
            continue;
        }
        let Evaluation { verdict, unknowns } =
            evaluate_block(block, scope, facts, asked, group, &mut trace);
        whole.verdict = whole.verdict.and(verdict);
        whole
            .unknowns
            .extend(unknowns.into_iter().map(|unknown| Unknown {
                position: asked + unknown.position,
                ..unknown
            }));
        if !REPORT_SKIPPED && verdict == Verdict::False {
            break;
        }
        asked += block.len();
    }
    whole
}

/// Answer one condition.
fn check(
    item: &ConditionItem,
    scope: Scope,
    facts: &(impl Facts + ?Sized),
    step: &mut ConditionTrace,
) -> Result<bool, UnknownReason> {
    let scope = resolve_scope(item, scope, facts)?;
    step.scope = Some(scope);
    // The function comes first, so that one without a provider is always reported as that.
    let answer = facts.function(Call { item, scope });
    // silent-ok: the reason comes back as the error below.
    step.answer = answer.ok();
    // Whatever the comparison is: `== 0` fails too.
    if found_nothing(item, scope)
        && answer != Err(UnknownReason::Function)
        && facts.needs_subject(item.function)
    {
        return Ok(false);
    }
    let answer = answer?;
    let expected = match item.comparison {
        Comparison::Value(value) => value,
        Comparison::Global(global) => facts.global(global).ok_or(UnknownReason::Global(global))?,
        Comparison::Missing => return Err(UnknownReason::ComparisonMissing),
    };
    step.expected = Some(expected);
    // A script can store NaN or infinity in a global. NaN differs from every number, so comparing it
    // would give a definite answer that nobody wrote.
    if !answer.is_finite() {
        return Err(UnknownReason::Fact("a finite answer"));
    }
    if !expected.is_finite() {
        return Err(UnknownReason::Fact("a finite comparison value"));
    }
    Ok(item.operator.compare(answer, expected))
}

/// Whether the run-on looked for the subject and there is none. A caller without a subject may just
/// not know it, so that does not count.
pub(crate) fn found_nothing(item: &ConditionItem, scope: Scope) -> bool {
    scope.subject.is_none()
        && matches!(
            item.run_on,
            RunOn::CombatTarget
                | RunOn::LinkedReference
                | RunOn::QuestAlias
                | RunOn::PackageData
                | RunOn::EventData
        )
}

/// Apply run-on and swap.
///
/// Run-on target makes the target the subject and the subject the target. A named reference replaces
/// only the subject. For the combat target, the target is the original subject. What a link, an
/// alias, package data or event data gives has no target.
///
/// The swap comes last. When one of the two is missing, nothing changes places and the condition goes
/// on as it is.
fn resolve_scope(
    item: &ConditionItem,
    scope: Scope,
    facts: &(impl Facts + ?Sized),
) -> Result<Scope, UnknownReason> {
    let resolved = match item.run_on {
        RunOn::Subject => scope,
        RunOn::Target => Scope {
            subject: scope.target,
            target: scope.subject,
            ..scope
        },
        RunOn::Reference => Scope {
            subject: Some(item.reference.ok_or(UnknownReason::ReferenceMissing)?),
            ..scope
        },
        RunOn::CombatTarget => Scope {
            subject: facts.run_on(Call { item, scope })?,
            target: scope.subject,
            ..scope
        },
        RunOn::LinkedReference | RunOn::QuestAlias | RunOn::PackageData | RunOn::EventData => {
            Scope {
                subject: facts.run_on(Call { item, scope })?,
                target: None,
                ..scope
            }
        }
        RunOn::Unrecognized(_) => return Err(UnknownReason::RunOn(item.run_on)),
    };
    Ok(match (resolved.subject, resolved.target) {
        (Some(subject), Some(target)) if item.flags.contains(Flags::SWAP_SUBJECT_TARGET) => Scope {
            subject: Some(target),
            target: Some(subject),
            ..resolved
        },
        _ => resolved,
    })
}

#[cfg(test)]
mod trace_tests {
    use super::*;
    use crate::{Operator, Parameter};
    use std::cell::Cell;

    struct Counting(Cell<usize>);
    impl Facts for Counting {
        fn function(&self, call: Call<'_>) -> Result<f32, UnknownReason> {
            self.0.set(self.0.get() + 1);
            match call.item.function {
                0 => Err(UnknownReason::Function),
                n => Ok(f32::from(n)),
            }
        }
        fn global(&self, _: FormId) -> Option<f32> {
            Some(1.0)
        }
    }

    #[test]
    fn tracing_keeps_unknowns_resolved_targets_and_skipped_groups_without_replaying() {
        let item = |function, flags| ConditionItem {
            function,
            flags,
            parameters: [Parameter::default(), Parameter::default()],
            comparison: Comparison::Global(FormId(9)),
            operator: Operator::Equal,
            run_on: RunOn::Target,
            reference: None,
            run_on_argument: 0,
        };
        let list = [
            item(0, Flags::OR),
            item(1, Flags(0)),
            item(2, Flags(0)),
            item(1, Flags(0)),
        ];
        let scope = Scope {
            target: Some(FormId(7)),
            ..Default::default()
        };
        let facts = Counting(Cell::new(0));
        let mut steps = Vec::new();
        let answer = evaluate_traced(&list, scope, &facts, |step| steps.push(step));
        assert_eq!(facts.0.get(), 3);
        assert_eq!(
            answer,
            evaluate_until_failed(&list, scope, &Counting(Cell::new(0)))
        );
        assert_eq!(answer.verdict, Verdict::False);
        assert_eq!(steps.len(), 4);
        assert_eq!(steps[0].result, Some(Err(UnknownReason::Function)));
        assert_eq!(steps[1].scope.unwrap().subject, scope.target);
        assert_eq!(
            (steps[2].position, steps[2].group, steps[2].result),
            (2, 1, Some(Ok(false)))
        );
        assert_eq!((steps[2].answer, steps[2].expected), (Some(2.0), Some(1.0)));
        assert_eq!((steps[3].group, steps[3].result), (2, None));
    }
}
