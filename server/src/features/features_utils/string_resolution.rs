use itertools::Itertools;
use ruff_python_ast::ExprStringLiteral;
use ruff_text_size::TextRange;
use crate::constants::OYarn;
use crate::core::model::ModelKey;
use crate::core::odoo::SyncOdoo;
use crate::core::selection::{MergedSelection, SelectionValue};
use crate::core::symbols::symbol_keys::{ModelSymbolKey, ModuleKey, SourceFileKey, SymbolKey, XmlId};
use crate::features::ast_utils::StringContext;
use crate::oyarn;
use crate::threads::SessionInfo;

use super::attribute_values::{resolve_assigned_value, resolve_compared_value};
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
            (resolution, _) => resolution,
        }
    }
}

/// What a string resolves to in its context.
pub(super) enum StringResolutionLookup {
    /// The context says what the string names, e.g. the fields of a domain
    ResolvedWithValue(StringResolution),
    /// The context says what the string names, and it names nothing, e.g. a `related` path naming no field
    ResolvedWithoutValue,
    /// The context says nothing about the string, e.g. an argument that means nothing special to the callable
    NotResolved,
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

/// Resolve a model-related string to its symbols. A context that says what the string names
/// resolves it alone, even to nothing: an order (a model's `_order`, or the `order` of a search
/// method) names fields, and a call argument names what its parameter expects, e.g. fields or a
/// model. Only a string where a name can appear is looked up by name (a module, a model or an XML
/// id), e.g. `self.env['res.partner']`.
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
    let by_name = |session: &mut SessionInfo| {
        find_symbols_by_name(session, file_symbol, file_path, from_module, string.value.to_str())
    };
    let Some(string_ctx) = string_ctx else {
        return by_name(session);
    };
    // Get the scope from an offset inside the string, after the opening quote
    let offset = string.range.start().to_usize() + 1;
    let scope = session.st().get_scope_symbol(file_symbol, offset as u32, false);
    match string_ctx {
        StringContext::ModelOrder => match order_model_class(session, scope) {
            Some(model_class) => {
                StringResolution::from_members(find_order_fields(session, model_class.into(), from_module, string, pick))
            },
            None => by_name(session),
        },
        StringContext::CallArgument(call_expr) => match resolve_call_argument(
            session,
            file_symbol,
            scope,
            from_module,
            string,
            call_expr,
            pick,
        ) {
            StringResolutionLookup::ResolvedWithValue(resolution) => Some(resolution),
            StringResolutionLookup::ResolvedWithoutValue => None,
            StringResolutionLookup::NotResolved => by_name(session),
        },
        StringContext::Comparison(compare) => {
            resolve_compared_value(session, file_symbol, from_module, string, compare).or_else(|| by_name(session))
        },
        StringContext::AssignedValue { target, value } => {
            resolve_assigned_value(session, file_symbol, from_module, string, target, value).or_else(|| by_name(session))
        },
    }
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
    find_xml_id(session, file_symbol, name)
}

pub(super) fn find_xml_id(
    session: &mut SessionInfo,
    file_symbol: SourceFileKey,
    name: &str,
) -> Option<StringResolution> {
    let xml_ids = SyncOdoo::get_xml_ids(session, file_symbol, name, TextRange::default(), &mut vec![]);
    let xml_syms: Vec<_> = xml_ids.iter_valid(session.st()).collect();
    (!xml_syms.is_empty()).then_some(StringResolution::XmlId(xml_syms))
}
