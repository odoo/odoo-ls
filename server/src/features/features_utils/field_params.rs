use crate::core::selection::{self, MergedSelection};
use crate::core::symbols::symbol_keys::{ModuleKey, SymbolKey};
use ruff_python_ast::{Expr, ExprCall, ExprStringLiteral};
use ruff_text_size::{Ranged, TextRange};

use crate::threads::SessionInfo;

use super::field_paths;
use super::model_members;
use super::string_resolution::{SegmentPick, StringResolution, find_model};

/// Special type of parameter of a model field, indicating what kind of value it expects in odoo context.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldParam {
    /// The model of a relational field, e.g. `comodel_name='res.partner'`
    Comodel,
    /// The field path the field is related to, e.g. `related='partner_id.name'`
    Related,
    /// A field path the field depends on, e.g. `depends=['partner_id.name']`
    Depends,
    /// The inverse field of a One2many on its comodel, e.g. `inverse_name='partner_id'`
    InverseField,
    /// A method of the model, e.g. `compute='_compute_name'`
    ModelMethod,
    /// The default of a Selection field, one of its values, e.g. `default='draft'`
    SelectionDefault,
    /// The values of a Selection field: `(key, label)` tuples, e.g.
    /// `selection=[('draft', 'Draft')]`, or the name of a method returning them, e.g.
    /// `selection='_get_states'`
    SelectionValues,
    /// The values of a Reference field: `(model, label)` tuples, e.g.
    /// `selection=[('res.partner', 'Partner')]`, or the name of a method returning them, e.g.
    /// `selection='_get_models'`
    ReferenceSelection,
}

impl FieldParam {
    /// Whether `string` is in the correct expected position in the `arg_value` expression.
    /// e.g. for `depends=['partner_id']`, the string `'partner_id'` is in the correct position.
    pub(super) fn is_in_value(self, arg_value: &Expr, string: &ExprStringLiteral) -> bool {
        match self {
            FieldParam::Depends => match arg_value {
                Expr::List(list) => list.elts.iter().any(|item| item.range() == string.range),
                Expr::Tuple(tuple) => tuple.elts.iter().any(|item| item.range() == string.range),
                _ => false,
            },
            // A key, or the name of a method
            FieldParam::SelectionValues | FieldParam::ReferenceSelection => {
                selection::declared_value(arg_value, string).is_some()
                    || is_value(arg_value, string)
            }
            // Otherwise the value is the string itself
            _ => is_value(arg_value, string),
        }
    }
}

/// Whether `arg_value` is `string` itself.
fn is_value(arg_value: &Expr, string: &ExprStringLiteral) -> bool {
    matches!(arg_value, Expr::StringLiteral(value_string) if value_string.range == string.range)
}

/// The comodel given to a relational field class.
/// It is its first argument, or its `comodel_name` keyword argument.
/// e.g. `res.partner` in `fields.One2many('res.partner', 'parent_id')`
pub fn field_comodel_name(call_expr: &ExprCall) -> Option<&str> {
    match call_expr.arguments.args.first() {
        Some(Expr::StringLiteral(expr)) => Some(expr.value.to_str()),
        _ => call_expr
            .arguments
            .keywords
            .iter()
            .find(|kw| kw.arg.as_ref().is_some_and(|arg| arg.id == "comodel_name"))
            .and_then(|kw| match &kw.value {
                Expr::StringLiteral(expr) => Some(expr.value.to_str()),
                _ => None,
            }),
    }
}

fn find_inverse_name_field_symbol(
    session: &mut SessionInfo,
    from_module: Option<ModuleKey>,
    field_value: &str,
    call_expr: &ExprCall,
) -> Vec<SymbolKey> {
    let Some(model_name) = field_comodel_name(call_expr) else {
        return vec![];
    };
    let Some(model) = session.model_mgr().get_model_key(model_name) else {
        return vec![];
    };
    let main_syms = session.model_mgr()[model]
        .get_main_symbols(session, from_module)
        .collect::<Vec<_>>();
    main_syms
        .iter()
        .flat_map(|&main_sym| {
            model_members::find_fields(session, main_sym, from_module, field_value)
        })
        .collect()
}

/// The methods of the enclosing model named `string`.
fn model_methods_by_name(
    session: &mut SessionInfo,
    scope: SymbolKey,
    from_module: Option<ModuleKey>,
    string: &ExprStringLiteral,
) -> Option<Vec<(SymbolKey, TextRange)>> {
    let model = model_members::enclosing_model(session, scope)?;
    Some(
        model_members::find_methods(session, model, from_module, string.value.to_str())
            .into_iter()
            .map(|symbol| (symbol, string.range))
            .collect(),
    )
}

/// Resolve `string`, the value of the Selection field of the enclosing model whose call holds the
/// expression at `range`, see `selection::field_declaring_at`.
/// The values are merged over the model, so an extension can default to a base value.
fn declared_selection_value(
    session: &mut SessionInfo,
    scope: SymbolKey,
    from_module: Option<ModuleKey>,
    range: TextRange,
    string: &ExprStringLiteral,
) -> Option<StringResolution> {
    let model = model_members::enclosing_model(session, scope)?;
    let field = selection::field_declaring_at(session, model.as_class_key()?, range)?;
    let field_name = session.st()[field].name.clone();
    let selection = MergedSelection::from_field_path(session, model, &field_name, from_module)?;
    StringResolution::from_merged_selection(selection, model, &field_name, string.value.to_str())
}

/// Resolve `string` given to the field class parameter `field_param`, in the argument `arg_value`.
pub(super) fn resolve_field_param(
    session: &mut SessionInfo,
    scope: SymbolKey,
    from_module: Option<ModuleKey>,
    string: &ExprStringLiteral,
    call_expr: &ExprCall,
    arg_value: &Expr,
    field_param: FieldParam,
    pick: SegmentPick,
) -> Option<StringResolution> {
    let member_results = match field_param {
        FieldParam::Comodel => {
            // A model, not members, returned directly.
            return find_model(session, string.value.to_str(), from_module).map(StringResolution::Model);
        }
        FieldParam::Related | FieldParam::Depends => {
            let model = model_members::enclosing_model(session, scope)?;
            field_paths::find_nested_fields(session, model, from_module, string, pick)
        }
        FieldParam::InverseField => {
            find_inverse_name_field_symbol(session, from_module, string.value.to_str(), call_expr)
                .into_iter()
                .map(|symbol| (symbol, string.range))
                .collect()
        }
        FieldParam::ModelMethod => model_methods_by_name(session, scope, from_module, string)?,
        FieldParam::SelectionDefault => {
            return declared_selection_value(session, scope, from_module, string.range, string);
        }
        FieldParam::SelectionValues => match selection::declared_value(arg_value, string) {
            Some(declared) => {
                // Declared selection value found
                return declared_selection_value(
                    session,
                    scope,
                    from_module,
                    declared.range(),
                    string,
                );
            }
            // Not a selection value, check if it is a model method
            None => model_methods_by_name(session, scope, from_module, string)?,
        },
        FieldParam::ReferenceSelection => match selection::declared_value(arg_value, string) {
            Some(_) => {
                return find_model(session, string.value.to_str(), from_module)
                    .map(StringResolution::Model);
            }
            None => model_methods_by_name(session, scope, from_module, string)?,
        }
    };
    StringResolution::from_members(member_results)
}
