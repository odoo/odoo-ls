use crate::core::diagnostics::{Diag, DiagnosticCode, create_diag};
use crate::core::selection::MergedSelection;
use crate::core::symbols::SymbolTable;
use crate::core::symbols::symbol_keys::{ModelSymbolKey, ModuleKey};
use crate::core::symbols::symbol_table_impl::MemberFlag;
use crate::features::features_utils::SpecialArg;
use crate::threads::SessionInfo;
use ruff_python_ast::Expr;
use ruff_text_size::Ranged;

/// Validate the values given to `create`, `write` or `update` called on `model`, if it is known.
/// Each string key of a dict of values must be a field of the model.
/// Each string value of a Selection field must be one of its values.
pub(crate) fn validate_record_values_arg(
    session: &mut SessionInfo<'_>,
    special_arg: SpecialArg,
    model: Option<ModelSymbolKey>,
    from_module: Option<ModuleKey>,
    value: &Expr,
) -> Vec<Diag> {
    let Some(model) = model else {
        return vec![];
    };
    let mut diagnostics = vec![];
    for dict in special_arg.values_dicts(value) {
        for item in dict.iter() {
            let Some(Expr::StringLiteral(field_name)) = &item.key else {
                continue;
            };

            let is_empty = SymbolTable::get_member_symbol(
                session,
                model.into(),
                field_name.value.to_str(),
                from_module,
                MemberFlag::OnlyFields
            )
            .0
            .is_empty();
            if is_empty {
                diagnostics.extend(create_diag(
                    session,
                    DiagnosticCode::OLS03014,
                    &[],
                    field_name.range(),
                ));
                continue;
            }
            // A string value of a Selection field must be one of its values, when they're all known
            if let Expr::StringLiteral(value) = &item.value
                && let Some(selection) = MergedSelection::from_model_field(
                    session,
                    model,
                    field_name.value.to_str(),
                    from_module,
                )
                && selection.complete
                && !selection.contains(value.value.to_str())
            {
                diagnostics.extend(create_diag(
                    session,
                    DiagnosticCode::OLS03030,
                    &[value.value.to_str(), field_name.value.to_str()],
                    value.range(),
                ));
            }
        }
    }
    diagnostics
}
