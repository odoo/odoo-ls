use itertools::Itertools;
use ruff_python_ast::ExprStringLiteral;
use ruff_text_size::TextRange;
use crate::constants::OYarn;
use crate::core::odoo::SyncOdoo;
use crate::core::selection::{MergedSelection, SelectionValue};
use crate::core::symbols::symbol_keys::{ModelSymbolKey, ModuleKey, SourceFileKey, SymbolKey, XmlId};
use crate::features::ast_utils::StringContext;
use crate::oyarn;
use crate::threads::SessionInfo;

use super::attribute_values::{resolve_assigned_value, resolve_compared_value};
use super::call_args::resolve_call_argument;
use super::order::{find_order_fields, order_model_class};

/// What a model-related string literal resolves to. Shared by go-to-definition and
/// semantic tokens.
pub enum StringResolution {
    /// Field/method symbols with the sub-range each covers (dotted paths → one per segment)
    Members(Vec<(SymbolKey, TextRange)>),
    Model(Vec<ModelSymbolKey>),
    Module(ModuleKey),
    XmlId(Vec<XmlId>),
    /// A value of the Selection field at the path `field` of `model`
    SelectionValue {
        label: OYarn,
        field: OYarn,
        model: ModelSymbolKey,
        /// Each declaration of the value: the symbol whose file holds it, and its range there
        declarations: Vec<(SymbolKey, TextRange)>,
    },
}

impl StringResolution {
    /// Construct a `StringResolution` from a list of member symbols.
    /// Returns `None` if the list is empty.
    pub(super) fn from_members(members: Vec<(SymbolKey, TextRange)>) -> Option<Self> {
        (!members.is_empty()).then_some(StringResolution::Members(members))
    }

    /// The value `key` of `selection`, the values of the field at the path `field` of `model`.
    /// Returns `None` if `key` isn't one of them.
    pub(super) fn from_merged_selection(
        selection: MergedSelection,
        model: ModelSymbolKey,
        field: &str,
        key: &str,
    ) -> Option<Self> {
        // Get the final merged label
        let SelectionValue(_, label, _) = selection
            .values
            .into_iter()
            .find(|SelectionValue(value_key, _, _)| value_key == key)?;
        // But all the declaration values with their positions
        let declarations = selection
            .declarations
            .into_iter()
            .filter(|(_, SelectionValue(value_key, _, _))| value_key == key)
            .map(|(holder, SelectionValue(_, _, range))| (holder, range))
            .collect();
        Some(StringResolution::SelectionValue {
            label,
            field: oyarn!("{}", field),
            model,
            declarations,
        })
    }

    /// Merge the resolution of another callable for the same string.
    /// If the two resolutions are of different variants, keep the first one.
    pub(super) fn merge(self, other: Self) -> Self {
        match (self, other) {
            (StringResolution::Members(members), StringResolution::Members(others)) => {
                StringResolution::Members(members.into_iter().chain(others).unique().collect())
            }
            (StringResolution::Model(models), StringResolution::Model(others)) => {
                StringResolution::Model(models.into_iter().chain(others).unique().collect())
            }
            (resolution, _) => resolution,
        }
    }
}

/// Which dotted segments of a field path to return: the one under a byte offset
/// (definition/hover) or every segment (semantic tokens).
#[derive(Clone, Copy)]
pub enum SegmentPick {
    Cursor(usize),
    All,
}

/// Resolve a string using its syntactic context, e.g. a call argument.
/// Returns the fields/methods with the sub-range each covers, a model, or a Selection value.
pub(super) fn resolve_string_in_context(
    session: &mut SessionInfo,
    file_symbol: SourceFileKey,
    string: &ExprStringLiteral,
    string_ctx: &StringContext,
    pick: SegmentPick,
) -> Option<StringResolution> {
    let from_module = session.st().find_module(file_symbol);
    // Get the scope from an offset inside the string, after the opening quote
    let offset = string.range.start().to_usize() + 1;
    let scope = session.st().get_scope_symbol(file_symbol, offset as u32, false);
    match string_ctx {
        StringContext::CallArgument(call_expr) => {
            resolve_call_argument(session, scope, from_module, string, call_expr, pick)
        },
        StringContext::ModelOrder => {
            let model_class = order_model_class(session, scope)?;
            StringResolution::from_members(find_order_fields(
                session,
                model_class.into(),
                from_module,
                string,
                pick,
            ))
        }
        StringContext::Comparison(compare) => {
            resolve_compared_value(session, file_symbol, from_module, string, compare)
        }
        StringContext::AssignedValue { target, value } => {
            resolve_assigned_value(session, file_symbol, from_module, string, target, value)
        }
    }
}

/// The symbols of the model `name`, as seen from `from_module`.
pub(super) fn find_model_symbols(
    session: &SessionInfo,
    name: &str,
    from_module: Option<ModuleKey>,
) -> Vec<ModelSymbolKey> {
    let Some(model) = session.model_mgr().get_model_key(name) else {
        return vec![];
    };
    session.model_mgr()[model]
        .get_model_symbols(session.st(), from_module)
        .collect()
}

/// Resolve a model-related string to its symbols/category, in this order:
/// its context (field/method or model) → module → model → xml id.
/// `SegmentPick::All` returns every dotted segment (tokens) instead of just
/// the one under the cursor.
pub fn resolve_string_symbols(
    session: &mut SessionInfo,
    file_symbol: SourceFileKey,
    file_path: &str,
    string: &ExprStringLiteral,
    string_ctx: Option<&StringContext>,
    pick: SegmentPick,
) -> Option<StringResolution> {
    let from_module = session.st().find_module(file_symbol);
    let string_val = string.value.to_str();
    if let Some(string_ctx) = string_ctx {
        if let Some(resolution) = resolve_string_in_context(session, file_symbol, string, string_ctx, pick) {
            return Some(resolution);
        }
        // The `_order` of a model only holds fields, never a module, a model or an XML id.
        // Anywhere else, `_order` is a variable like any other.
        if matches!(string_ctx, StringContext::ModelOrder) {
            let scope = session.st().get_scope_symbol(
                file_symbol,
                string.range.start().to_u32() + 1,
                false,
            );
            if order_model_class(session, scope).is_some() {
                return None;
            }
        }
    }
    if let SourceFileKey::Module(module_key) = file_symbol && file_path.ends_with("__manifest__.py") {
        let dir_alias = {
            let module_symbol = &session.st()[module_key];
            (module_symbol.module_name.as_str() == string_val).then(|| module_symbol.dir_name.clone())
        };
        let lookup = dir_alias.as_ref().map(|d| d.as_str()).unwrap_or(string_val);
        if let Some(module) = session.sync_odoo.modules.get(lookup).copied().and_then(|m| m.upgrade(session.st())) {
            return Some(StringResolution::Module(module));
        }
    }
    let model_syms = find_model_symbols(session, string_val, from_module);
    if !model_syms.is_empty() {
        return Some(StringResolution::Model(model_syms));
    }
    let xml_ids = SyncOdoo::get_xml_ids(session, file_symbol, string_val, &std::ops::Range{start: 0, end: 0}, &mut vec![]);
    let xml_syms: Vec<_> = xml_ids.iter_valid(session.st()).collect();
    if !xml_syms.is_empty() {
        return Some(StringResolution::XmlId(xml_syms));
    }
    None
}
