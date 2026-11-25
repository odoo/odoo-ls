use lsp_types::Diagnostic;
use ruff_python_ast::{CmpOp, Expr, ExprCompare, ExprStringLiteral};
use ruff_text_size::{Ranged, TextSize};

use crate::core::diagnostics::{DiagnosticCode, create_diagnostic};
use crate::core::evaluation::Evaluation;
use crate::core::file_mgr::FileMgr;
use crate::core::python_utils;
use crate::core::selection::MergedSelection;
use crate::core::symbols::symbol_keys::{ModelSymbolKey, ModuleKey, SourceFileKey, SymbolKey};
use crate::features::features_utils::models_of_members;
use crate::threads::SessionInfo;

/// Validate the strings compared to a Selection field in `compare`, e.g. `'draft'` in
/// `rec.state == 'draft'`.
/// `operand_evaluations` holds the evaluations of each operand, from left to right.
pub(crate) fn validate_compared_values(
    session: &mut SessionInfo,
    compare: &ExprCompare,
    operand_evaluations: &[Vec<Evaluation>],
    from_module: Option<ModuleKey>,
) -> Vec<Diagnostic> {
    let mut diagnostics = vec![];
    for (index, operand) in compare.operands.iter().enumerate() {
        let Some((field, attribute, op)) = python_utils::compared_attribute(compare, index) else {
            continue;
        };
        let string_exprs = compared_strings(op, operand);
        if !string_exprs.is_empty() {
            let models = models_of_members(session, &operand_evaluations[field]);
            diagnostics.extend(invalid_values(
                session,
                &models,
                attribute.attr.as_str(),
                &string_exprs,
                from_module,
            ));
        }
    }
    diagnostics
}

/// Validate the string assigned to `target`, e.g. `'draft'` in `rec.state = 'draft'`.
pub(super) fn validate_assigned_value(
    session: &mut SessionInfo,
    target: &Expr,
    value: &ExprStringLiteral,
    parent: SymbolKey,
    max_infer: &TextSize,
    from_module: Option<ModuleKey>,
    required_dependencies: &mut Vec<Vec<SourceFileKey>>,
) -> Vec<Diagnostic> {
    let Expr::Attribute(attribute) = target else {
        return vec![];
    };
    let (evaluations, _) = Evaluation::eval_from_ast(
        session,
        target,
        parent,
        max_infer,
        false,
        required_dependencies,
    );
    let models = models_of_members(session, &evaluations);
    invalid_values(
        session,
        &models,
        attribute.attr.as_str(),
        &[value],
        from_module,
    )
}

/// Returns the string literal expressions `op` compares a field to in `operand`:
/// the string itself for `==` and `!=`, the strings of a list, tuple or set for `in` and `not in`.
fn compared_strings(op: CmpOp, operand: &Expr) -> Vec<&ExprStringLiteral> {
    let items = match (op, operand) {
        (CmpOp::Eq | CmpOp::NotEq, Expr::StringLiteral(string)) => return vec![string],
        (CmpOp::In | CmpOp::NotIn, Expr::List(list)) => &list.elts,
        (CmpOp::In | CmpOp::NotIn, Expr::Tuple(tuple)) => &tuple.elts,
        (CmpOp::In | CmpOp::NotIn, Expr::Set(set)) => &set.elts,
        _ => return vec![],
    };
    items
        .iter()
        .filter_map(Expr::as_string_literal_expr)
        .collect()
}

/// Returns an OLS03030 for each of `string_exprs` that isn't a value of the Selection field
/// `field_name` of any of `models`, when all their values are known.
/// e.g. a value of either model is valid for a record of either of two models.
fn invalid_values(
    session: &mut SessionInfo,
    models: &[ModelSymbolKey],
    field_name: &str,
    string_exprs: &[&ExprStringLiteral],
    from_module: Option<ModuleKey>,
) -> Vec<Diagnostic> {
    let Some(selections) = models
        .iter()
        .map(|&model| {
            MergedSelection::from_field_path(session, model, field_name, from_module)
                .filter(|selection| selection.complete)
        })
        .collect::<Option<Vec<_>>>()
        .filter(|selections| !selections.is_empty())
    else {
        return vec![];
    };
    string_exprs
        .iter()
        .filter_map(|value| {
            let key = value.value.to_str();
            if selections.iter().any(|selection| selection.contains(key)) {
                return None;
            }
            let diagnostic =
                create_diagnostic(session, DiagnosticCode::OLS03030, &[key, field_name])?;
            Some(Diagnostic {
                range: FileMgr::textRange_to_temporary_Range(&value.range()),
                ..diagnostic
            })
        })
        .collect()
}
