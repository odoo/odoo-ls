//! Shared vocabulary for the two build phases, which derive every narrowing anchor from here.

use ruff_python_ast::{BoolOp, Expr, ExprBoolOp, Operator, Stmt, UnaryOp};
use ruff_text_size::{Ranged, TextRange, TextSize};

/// What the `isinstance` calls of one test prove about one plain name.
pub struct IsinstanceCheck<'a> {
    pub target_name: &'a str,
    /// The last checked occurrence of the name, which both build phases key on.
    pub target_range: TextRange,
    /// One entry per call the test `and`s together on this name, each listing what it accepts.
    pub accepted: Vec<Vec<&'a Expr>>,
}

/// Which way a test went, by Python truthiness rather than by `bool`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TestOutcome {
    Truthy,
    Falsy,
}

impl std::ops::Not for TestOutcome {
    type Output = Self;

    fn not(self) -> Self {
        match self {
            TestOutcome::Truthy => TestOutcome::Falsy,
            TestOutcome::Falsy => TestOutcome::Truthy,
        }
    }
}

/// Anchor for a narrowing covering everything after a statement, in the dead space past it.
pub fn narrowing_anchor_after(stmt_end: TextSize) -> TextSize {
    stmt_end + TextSize::new(1)
}

/// Anchor for a loop's normal exit: before `orelse` if there is one, else past the loop.
pub fn loop_exit_anchor(orelse: &[Stmt], loop_end: TextSize) -> TextSize {
    orelse.first().map_or_else(|| narrowing_anchor_after(loop_end), |stmt| stmt.range().start())
}

/// The checks that apply on the path where `test` evaluated `outcome`.
pub fn match_narrowing_checks(test: &Expr, outcome: TestOutcome) -> Vec<IsinstanceCheck<'_>> {
    let mut checks = Vec::new();
    collect_narrowing_checks(test, outcome, &mut checks);
    merge_checks_on_one_name(checks)
}

/// Gathers the calls that are truthy together into one check per name.
fn merge_checks_on_one_name(checks: Vec<IsinstanceCheck<'_>>) -> Vec<IsinstanceCheck<'_>> {
    let mut merged: Vec<IsinstanceCheck<'_>> = Vec::new();
    for check in checks {
        match merged.iter_mut().find(|kept| kept.target_name == check.target_name) {
            Some(kept) => {
                kept.target_range = check.target_range;
                kept.accepted.extend(check.accepted);
            },
            None => merged.push(check),
        }
    }
    merged
}

fn collect_narrowing_checks<'a>(test: &'a Expr, outcome: TestOutcome, out: &mut Vec<IsinstanceCheck<'a>>) {
    if let Expr::UnaryOp(unary) = test
        && matches!(unary.op, UnaryOp::Not) {
            collect_narrowing_checks(&unary.operand, !outcome, out);
            return;
        }
    if let Expr::BoolOp(bool_op) = test {
        let every_operand_decided = matches!(
            (bool_op.op, outcome),
            (BoolOp::And, TestOutcome::Truthy) | (BoolOp::Or, TestOutcome::Falsy)
        );
        if every_operand_decided {
            for value in bool_op.values.iter() {
                collect_narrowing_checks(value, outcome, out);
            }
        } else {
            checks_shared_by_every_operand(bool_op, outcome, out);
        }
        return;
    }
    if outcome == TestOutcome::Truthy
        && let Some(check) = match_isinstance_call(test) {
            out.push(check);
        }
}

/// What every operand narrows, to the union of what they allow.
fn checks_shared_by_every_operand<'a>(bool_op: &'a ExprBoolOp, outcome: TestOutcome, out: &mut Vec<IsinstanceCheck<'a>>) {
    let per_operand: Vec<Vec<IsinstanceCheck<'a>>> = bool_op.values.iter().map(|value| {
        let mut checks = Vec::new();
        collect_narrowing_checks(value, outcome, &mut checks);
        merge_checks_on_one_name(checks)
    }).collect();
    let Some((first, rest)) = per_operand.split_first() else { return };
    for check in first.iter() {
        let Some(same_name) = rest.iter()
            .map(|operand| operand.iter().find(|other| other.target_name == check.target_name))
            .collect::<Option<Vec<_>>>() else { continue };
        out.push(IsinstanceCheck {
            target_name: check.target_name,
            target_range: check.target_range,
            accepted: vec![std::iter::once(check).chain(same_name)
                .flat_map(|operand| operand.accepted.iter().flatten().copied())
                .collect()],
        });
    }
}

fn match_isinstance_call(expr: &Expr) -> Option<IsinstanceCheck<'_>> {
    let Expr::Call(call) = expr else { return None };
    let Expr::Name(func_name) = call.func.as_ref() else { return None };
    if func_name.id.as_str() != "isinstance" {
        return None;
    }
    if call.arguments.args.len() != 2 || !call.arguments.keywords.is_empty() {
        return None;
    }
    let Expr::Name(target) = &call.arguments.args[0] else { return None };
    let mut type_exprs = Vec::new();
    collect_type_exprs(&call.arguments.args[1], &mut type_exprs);
    Some(IsinstanceCheck {
        target_name: target.id.as_str(),
        target_range: target.range(),
        accepted: vec![type_exprs],
    })
}

/// The types `isinstance` will accept: a tuple or a `X | Y` union, nested either way.
fn collect_type_exprs<'a>(expr: &'a Expr, out: &mut Vec<&'a Expr>) {
    match expr {
        Expr::Tuple(tuple) => tuple.elts.iter().for_each(|elt| collect_type_exprs(elt, out)),
        Expr::BinOp(bin_op) if matches!(bin_op.op, Operator::BitOr) => {
            collect_type_exprs(&bin_op.left, out);
            collect_type_exprs(&bin_op.right, out);
        },
        other => out.push(other),
    }
}
