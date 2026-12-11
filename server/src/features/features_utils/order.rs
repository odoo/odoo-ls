use ruff_python_ast::ExprStringLiteral;
use ruff_text_size::TextRange;
use crate::core::symbols::symbol_keys::{ClassKey, ModelSymbolKey, ModuleKey, SymbolKey};
use crate::threads::SessionInfo;

use super::field_paths::find_fields_by_path;
use super::order_item::OrderItem;
use super::string_resolution::SegmentPick;

/// Returns `scope` if it is the body of a model class, the only place where `_order` is the model's
/// `_order`: in a method it is a local variable. Unlike `enclosing_model`, it doesn't look in the
/// parent scopes.
pub fn order_model_class(session: &SessionInfo, scope: SymbolKey) -> Option<ClassKey> {
    let SymbolKey::Class(class) = scope else {
        return None;
    };
    session.st()[class]._model.is_some().then_some(class)
}

pub(super) fn find_order_fields(
    session: &mut SessionInfo,
    model: ModelSymbolKey,
    from_module: Option<ModuleKey>,
    string: &ExprStringLiteral,
    pick: SegmentPick,
) -> Vec<(SymbolKey, TextRange)> {
    OrderItem::split_order(string.value.to_str())
        .filter_map(|item| item.first_word())
        .flat_map(|(path, range)| find_fields_by_path(session, model, from_module, string, path, range.start, pick))
        .collect()
}
