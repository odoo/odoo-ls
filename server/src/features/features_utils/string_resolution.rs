use itertools::Itertools;
use ruff_python_ast::ExprStringLiteral;
use ruff_text_size::TextRange;
use crate::core::model::ModelKey;
use crate::core::odoo::SyncOdoo;
use crate::core::symbols::symbol_keys::{ModuleKey, SourceFileKey, SymbolKey, XmlId};
use crate::features::ast_utils::StringContext;
use crate::threads::SessionInfo;

use super::call_args::resolve_call_argument;
use super::order::{find_order_fields, order_model_class};

/// What a model-related string literal resolves to. Shared by go-to-definition, hover and
/// semantic tokens.
pub enum StringResolution {
    /// Field/method symbols with the sub-range each covers (dotted paths → one per segment)
    Members(Vec<(SymbolKey, TextRange)>),
    Model(ModelKey),
    Module(ModuleKey),
    XmlId(Vec<XmlId>),
}

impl StringResolution {
    /// Construct a `StringResolution` from a list of member symbols.
    /// Returns `None` if the list is empty.
    pub(super) fn from_members(members: Vec<(SymbolKey, TextRange)>) -> Option<Self> {
        (!members.is_empty()).then_some(StringResolution::Members(members))
    }

    /// Merge the resolution of another callable for the same string.
    /// If the two resolutions are of different variants, keep the first one.
    pub(super) fn merge(self, other: Self) -> Self {
        match (self, other) {
            (StringResolution::Members(members), StringResolution::Members(others)) => {
                StringResolution::Members(members.into_iter().chain(others).unique().collect())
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

/// Returns the model `name` if one of its symbols is visible from `from_module`.
pub(super) fn find_model(
    session: &SessionInfo,
    name: &str,
    from_module: Option<ModuleKey>,
) -> Option<ModelKey> {
    let model = session.model_mgr().get_model_key(name)?;
    session.model_mgr()[model].get_model_symbols(session.st(), from_module).next().is_some().then_some(model)
}

/// Resolve a model-related string to its symbols. A context that names the string's symbols
/// decides alone: a model's `_order` names only fields, and a call argument names what its
/// parameter expects, e.g. fields or a model. Any other string is looked up by name.
/// `SegmentPick::All` returns every dotted segment (tokens) instead of just the one under the
/// cursor.
pub fn resolve_string_symbols(
    session: &mut SessionInfo,
    file_symbol: SourceFileKey,
    file_path: &str,
    string: &ExprStringLiteral,
    string_ctx: Option<&StringContext>,
    pick: SegmentPick,
) -> Option<StringResolution> {
    let from_module = session.st().find_module(file_symbol);
    if let Some(string_ctx) = string_ctx {
        // Get the scope from an offset inside the string, after the opening quote
        let offset = string.range.start().to_usize() + 1;
        let scope = session.st().get_scope_symbol(file_symbol, offset as u32, false);
        match string_ctx {
            StringContext::ModelOrder => {
                if let Some(model_class) = order_model_class(session, scope) {
                    let fields = find_order_fields(session, model_class.into(), from_module, string, pick);
                    return StringResolution::from_members(fields);
                }
            },
            StringContext::CallArgument(call_expr) => {
                if let Some(resolution) = resolve_call_argument(session, scope, from_module, string, call_expr, pick) {
                    return Some(resolution);
                }
            },
        }
    }
    find_symbols_by_name(session, file_symbol, file_path, from_module, string.value.to_str())
}

fn find_symbols_by_name(
    session: &mut SessionInfo,
    file_symbol: SourceFileKey,
    file_path: &str,
    from_module: Option<ModuleKey>,
    name: &str,
) -> Option<StringResolution> {
    if let SourceFileKey::Module(module_key) = file_symbol && file_path.ends_with("__manifest__.py") {
        let dir_alias = {
            let module_symbol = &session.st()[module_key];
            (module_symbol.module_name.as_str() == name).then(|| module_symbol.dir_name.clone())
        };
        let lookup = dir_alias.as_ref().map(|d| d.as_str()).unwrap_or(name);
        if let Some(module) = session.sync_odoo.modules.get(lookup).copied().and_then(|m| m.upgrade(session.st())) {
            return Some(StringResolution::Module(module));
        }
    }
    if let Some(model) = find_model(session, name, from_module) {
        return Some(StringResolution::Model(model));
    }
    let xml_ids = SyncOdoo::get_xml_ids(session, file_symbol, name, TextRange::default(), &mut vec![]);
    let xml_syms: Vec<_> = xml_ids.iter_valid(session.st()).collect();
    if !xml_syms.is_empty() {
        return Some(StringResolution::XmlId(xml_syms));
    }
    None
}
