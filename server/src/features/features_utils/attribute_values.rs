use itertools::Itertools;
use ruff_python_ast::{ExprAttribute, ExprCompare, ExprStringLiteral};
use ruff_text_size::Ranged;

use crate::constants::BuildSteps;
use crate::core::build_scheduler::BuildScheduler;
use crate::core::evaluation::Evaluation;
use crate::core::evaluation_context::{Context, ContextKey, ContextValue};
use crate::core::python_utils;
use crate::core::selection::MergedSelection;
use crate::core::symbols::storage::SymbolTable;
use crate::core::symbols::symbol_keys::{ModelSymbolKey, ModuleKey, SourceFileKey};
use crate::core::symbols::symbol_table_impl::MemberFlag;
use crate::features::ast_utils::AstUtils;
use crate::threads::SessionInfo;

use super::string_resolution::StringResolution;

/// Resolve `string`, compared in `compare` to the attribute of a model/recordset, as a value of the
/// Selection field it reads, e.g. `'draft'` in `rec.state == 'draft'` or `rec.state in ('draft',)`.
pub(super) fn resolve_compared_value(
    session: &mut SessionInfo,
    file_symbol: SourceFileKey,
    from_module: Option<ModuleKey>,
    string: &ExprStringLiteral,
    compare: &ExprCompare,
) -> Option<StringResolution> {
    let (index, operand) = compare
        .operands
        .iter()
        .enumerate()
        .find(|(_, operand)| operand.range().contains_range(string.range))?;
    let (_, attribute, op) = python_utils::compared_attribute(compare, index)?;
    if !python_utils::compared_strings(op, operand)
        .iter()
        .any(|compared| compared.range == string.range)
    {
        return None;
    }
    selection_value(session, file_symbol, from_module, attribute, string)
}

/// Resolve `string`, the `value` assigned to the attribute `target`, as a (`StringResolution`) value of the Selection
/// field it sets, e.g. `'draft'` in `rec.state = 'draft'`.
pub(super) fn resolve_assigned_value(
    session: &mut SessionInfo,
    file_symbol: SourceFileKey,
    from_module: Option<ModuleKey>,
    string: &ExprStringLiteral,
    target: &ExprAttribute,
    value: &ExprStringLiteral,
) -> Option<StringResolution> {
    if value.range != string.range {
        return None;
    }
    selection_value(session, file_symbol, from_module, target, string)
}

/// The value `string` of the Selection field `attribute` reads, e.g. `state` in `rec.state`.
fn selection_value(
    session: &mut SessionInfo,
    file_symbol: SourceFileKey,
    from_module: Option<ModuleKey>,
    attribute: &ExprAttribute,
    string: &ExprStringLiteral,
) -> Option<StringResolution> {
    let field = attribute.attr.as_str();
    // The first model it is a value of, e.g. of a record of either of two models
    attribute_models(session, file_symbol, attribute, false)
        .into_iter()
        .find_map(|model| {
            let selection = MergedSelection::from_field_path(session, model, field, from_module)?;
            StringResolution::from_merged_selection(selection, model, field, string.value.to_str())
        })
}

/// Returns the models `attribute` is read on, evaluating its base where it is written,
/// e.g. the model of `rec` in `rec.state`.
/// Of several possible bases, those that have the attribute, as when evaluating `attribute`.
///
/// This basically mimics running `eval_from_ast` on the whole attribute then getting the base back
/// from the context, however, that was wasteful, so here we evaluate the base of the attribute directly.
pub fn attribute_models(
    session: &mut SessionInfo,
    file: SourceFileKey,
    attribute: &ExprAttribute,
    is_param: bool,
) -> Vec<ModelSymbolKey> {
    let offset = attribute.range().start();
    let scope = session
        .st()
        .get_scope_symbol(file, offset.to_u32(), is_param);
    AstUtils::build_scope(session, scope);
    let from_module = session.st().find_module(scope);
    // The context the base gets when evaluating `attribute`, e.g. to pick the comodel's class
    // among the dependencies of `from_module`
    let module_value = from_module.map_or(ContextValue::BOOLEAN(false), |module| {
        ContextValue::MODULE(module.into())
    });
    let context = Context::from_iter([
        (ContextKey::Module, module_value),
        (ContextKey::Range, ContextValue::RANGE(attribute.range())),
    ]);
    let (evaluations, _) = Evaluation::eval_from_ast(
        session,
        &attribute.value,
        scope,
        &offset,
        false,
        &mut vec![],
    );
    let mut bases = vec![];
    for evaluation in evaluations {
        let base = evaluation
            .symbol
            .get_symbol(session, Some(&context), &mut vec![], Some(scope));
        if base.is_expired_if_weak(session.st()) {
            continue;
        }
        for followed in
            SymbolTable::follow_ref(&base, session, Some(&context), false, false, None, None)
        {
            let model = followed
                .upgrade_weak(session.st())
                .and_then(|key| key.as_model_symbol_key());
            if let Some(model) = model {
                bases.push((model, followed.get_weak().is_super));
            }
        }
    }
    let single_base = bases.len() == 1;
    // Keep the bases that have the attribute, as when evaluating `attribute`.
    bases.into_iter().filter_map(|(model, is_super)| {
        if let Some(model_file) = session.st().get_file(model.into()) {
            BuildScheduler::build_now(session, model_file, BuildSteps::ARCH_EVAL);
        }
        let has_attribute = single_base
            || !SymbolTable::get_member_symbol(
                session,
                model.into(),
                attribute.attr.as_str(),
                from_module,
                MemberFlag::All | if is_super { MemberFlag::IsSuper } else { MemberFlag::empty() },
            )
            .0
            .is_empty();
        has_attribute.then_some(model)
    })
    .unique()
    .collect()
}
