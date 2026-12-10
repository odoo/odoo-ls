use ruff_python_ast::{Expr, ExprDict, ExprStringLiteral};
use ruff_text_size::Ranged;

use crate::core::symbols::storage::{FileContentParent, SymbolTable};
use crate::core::symbols::symbol_keys::{ClassKey, SymbolKey, VariableKey};
use crate::odoo_version::OdooVersion;
use crate::threads::SessionInfo;

use super::field_params::FieldParam;
use FieldParam::{
    Comodel, Depends, InverseField, ModelMethod, ReferenceSelection, Related, SelectionDefault,
    SelectionValues,
};
use SpecialArg::{Domain, Field, Order, RecordValues, RecordValuesList, XmlId};

/// A call argument with a special meaning in odoo context, e.g. a domain or a field parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpecialArg {
    /// A domain on the model the method is called on
    Domain,
    /// An order on the model the method is called on, e.g. `search(order='name desc')`
    Order,
    /// A list of field values for the model the method is called on, e.g. `create([{'name': 'x'}])`
    RecordValuesList,
    /// The field values for the model the method is called on, e.g. `write({'name': 'x'})`
    RecordValues,
    /// A parameter of a field class, e.g. `fields.Char(related='partner_id.name')`
    Field(FieldParam),
    /// An xml_id, of a record of the given model if any, e.g. `groups='base.group_user'`
    XmlId(Option<&'static str>),
}

impl SpecialArg {
    /// Classifies the call argument as a special argument, based on the parameter and keyword name.
    pub fn classify_call_argument(
        session: &SessionInfo,
        callable_sym: SymbolKey,
        param: Option<VariableKey>,
        keyword_name: Option<&str>,
    ) -> Option<Self> {
        // A method's declared parameter belongs to the function declaring it, e.g. `BaseModel.search`.
        // A class constructor's parameter belongs to the constructed class, even when its
        // `__init__` is inherited. A keyword in `**kwargs` belongs to the callable too.
        let (name, owner) = match param {
            Some(param) => {
                let FileContentParent::Function(function) = session.st()[param].parent() else {
                    return None;
                };
                let owner = if matches!(callable_sym, SymbolKey::Class(_)) {
                    callable_sym
                } else {
                    function.into()
                };
                (session.st()[param].name.as_str(), owner)
            }
            None => (keyword_name?, callable_sym),
        };
        special_params_named(session.sync_odoo.version, name)
            .find(|special_param| special_param.owner.matches(session, owner))
            .map(|special_param| special_param.kind)
    }

    /// Whether `string` is in the correct expected position in the `arg_value` expression.
    pub(super) fn is_in_value(self, arg_value: &Expr, string: &ExprStringLiteral) -> bool {
        match self {
            // Any string inside the domain, e.g. the field path of a leaf
            SpecialArg::Domain => true,
            // The order is the string itself, not an item of it
            SpecialArg::Order => {
                matches!(arg_value, Expr::StringLiteral(value_string) if value_string.range == string.range)
            }
            SpecialArg::Field(field_param) => field_param.is_in_value(arg_value, string),
            // A key of a dict of values, or the value of a field given by its name
            SpecialArg::RecordValuesList | SpecialArg::RecordValues => {
                self.values_dicts(arg_value).iter().any(|dict| {
                    dict.iter_keys().flatten().any(|key| {
                        matches!(key, Expr::StringLiteral(key_string) if key_string.range == string.range)
                    })
                }) || self.try_get_key_from_value(arg_value, string).is_some() // For selection values
            }
            SpecialArg::XmlId(_) => {
                matches!(arg_value, Expr::StringLiteral(value_string) if value_string.range == string.range)
            }
        }
    }

    /// Returns the name of the key in the dict(s) in the expression `arg_value`
    /// where `string` is the value of that key.
    /// e.g. `state` for `'draft'` in `write({'state': 'draft'})`
    pub(super) fn try_get_key_from_value<'a>(
        self,
        arg_value: &'a Expr,
        string: &ExprStringLiteral,
    ) -> Option<&'a ExprStringLiteral> {
        self.values_dicts(arg_value)
            .into_iter()
            .flat_map(|dict| dict.iter())
            .find(|item| item.value.range() == string.range)?
            .key
            .as_ref()?
            .as_string_literal_expr()
    }

    /// The dicts of field values in `arg_value`, for `RecordValuesList` and `RecordValues`.
    pub fn values_dicts(self, arg_value: &Expr) -> Vec<&ExprDict> {
        let items: Vec<&Expr> = match (self, arg_value) {
            (SpecialArg::RecordValuesList, Expr::List(list)) => list.elts.iter().collect(),
            (SpecialArg::RecordValuesList, Expr::ListComp(list_comp)) => vec![&list_comp.elt],
            (SpecialArg::RecordValuesList | SpecialArg::RecordValues, _) => vec![arg_value],
            _ => vec![],
        };
        items
            .into_iter()
            .filter_map(|item| match item {
                Expr::Dict(dict) => Some(dict),
                _ => None,
            })
            .collect()
    }

    /// Cheap check if the given `name` can be a keyword argument with a special value in odoo context.
    pub(super) fn can_be_special_keyword(
        session: &SessionInfo,
        name: &str,
        arg_value: &Expr,
        string: &ExprStringLiteral,
    ) -> bool {
        special_params_named(session.sync_odoo.version, name)
            .any(|special_param| special_param.kind.is_in_value(arg_value, string))
    }
}

/// The relational field classes, taking a comodel.
const RELATIONAL_FIELDS: &[&str] = &["Many2one", "One2many", "Many2many"];

/// The methods taking a domain on the model they are called on.
const DOMAIN_METHODS: &[&str] = &[
    "search",
    "search_count",
    "search_fetch",
    "search_read",
    "_search",
    "_name_search",
    "name_search",
    "filtered_domain",
    "read_group",
    "_read_group",
    "_where_calc",
];

/// The methods the `web` module adds to all the models, taking a domain on the model they are
/// called on.
const WEB_DOMAIN_METHODS: &[&str] = &[
    "web_search_read",
    "web_name_search",
    "web_read_group",
    "formatted_read_group",
    "read_progress_bar",
];

/// The search methods taking an order (`_name_search` up to 17.x).
const SEARCH_METHODS: &[&str] = &[
    "search",
    "search_fetch",
    "search_read",
    "_search",
    "_name_search",
];

/// The special parameters, each with its owner, as the same name can mean different things.
const SPECIAL_PARAMS: &[SpecialParam] = &[
    model_methods(DOMAIN_METHODS, "domain", Domain),
    web_base_methods(WEB_DOMAIN_METHODS, "domain", Domain),
    // `name_search` names its domain `args` up to 18.x, `_name_search` in 16.0
    model_methods(&["name_search", "_name_search"], "args", Domain),
    // Not the group methods: their order also takes aggregates, e.g. `amount:sum desc`
    model_methods(SEARCH_METHODS, "order", Order),
    web_base_methods(&["web_search_read"], "order", Order),
    model_methods(&["create"], "vals_list", RecordValuesList),
    model_methods(&["write"], "vals", RecordValues),
    model_methods(&["update"], "values", RecordValues),
    field_classes(RELATIONAL_FIELDS, "comodel_name", Field(Comodel)),
    field_classes(&["One2many"], "inverse_name", Field(InverseField)),
    field_classes(&["Selection"], "selection", Field(SelectionValues)),
    field_classes(&["Reference"], "selection", Field(ReferenceSelection)),
    field_classes(&["Selection"], "selection_add", Field(SelectionValues)),
    field_classes(&["Selection"], "default", Field(SelectionDefault)),
    any_field_class("related", Field(Related)),
    any_field_class("depends", Field(Depends)),
    any_field_class("compute", Field(ModelMethod)),
    any_field_class("group_expand", Field(ModelMethod)),
    any_field_class("inverse", Field(ModelMethod)),
    any_field_class("search", Field(ModelMethod)),
    any_field_class("compute_sql", Field(ModelMethod)).since(19, 1),
    any_field_class("init_storage", Field(ModelMethod)).since(20, 0),
    any_field_class("groups", XmlId(Some("res.groups"))),
    model_methods(&["user_has_groups"], "groups", XmlId(Some("res.groups"))),
    env_methods(&["ref"], "xml_id", XmlId(None)),
    user_methods(&["has_group"], "group_ext_id", XmlId(Some("res.groups"))),
    user_methods(&["has_groups"], "group_spec", XmlId(Some("res.groups"))),
];

/// Returns the special parameters named `name` in `version`, whatever their owner.
pub(super) fn special_params_named(
    version: OdooVersion,
    name: &str,
) -> impl Iterator<Item = &'static SpecialParam> {
    SPECIAL_PARAMS
        .iter()
        .filter(move |special_param| special_param.name == name && version >= special_param.since)
}

/// A parameter with a special meaning in odoo context, for its owner only.
/// e.g. the `domain` of `BaseModel.search`, not of an override or of another method.
pub(super) struct SpecialParam {
    owner: ParamOwner,
    name: &'static str,
    /// The first Odoo version taking it
    since: (u32, u32),
    pub(super) kind: SpecialArg,
}

impl SpecialParam {
    const fn new(owner: ParamOwner, name: &'static str, kind: SpecialArg) -> Self {
        SpecialParam {
            owner,
            name,
            since: (0, 0),
            kind,
        }
    }

    const fn since(self, major: u32, minor: u32) -> Self {
        SpecialParam {
            since: (major, minor),
            ..self
        }
    }
}

/// Returns the special parameter `name` of the `BaseModel` methods in `methods`.
const fn model_methods(
    methods: &'static [&'static str],
    name: &'static str,
    kind: SpecialArg,
) -> SpecialParam {
    SpecialParam::new(ParamOwner::ModelMethods(methods), name, kind)
}

/// Returns the special parameter `name` of the `Environment` methods in `methods`.
const fn env_methods(
    methods: &'static [&'static str],
    name: &'static str,
    kind: SpecialArg,
) -> SpecialParam {
    SpecialParam::new(ParamOwner::EnvMethods(methods), name, kind)
}

/// Returns the special parameter `name` of the `res.users` methods in `methods`.
const fn user_methods(
    methods: &'static [&'static str],
    name: &'static str,
    kind: SpecialArg,
) -> SpecialParam {
    SpecialParam::new(ParamOwner::UserMethods(methods), name, kind)
}
/// Returns the special parameter `name` of the methods in `methods` that the `web` module adds to
/// all the models.
const fn web_base_methods(
    methods: &'static [&'static str],
    name: &'static str,
    kind: SpecialArg,
) -> SpecialParam {
    SpecialParam::new(ParamOwner::WebBaseMethods(methods), name, kind)
}

/// Returns the special parameter `name` of the field classes in `classes`.
const fn field_classes(
    classes: &'static [&'static str],
    name: &'static str,
    kind: SpecialArg,
) -> SpecialParam {
    SpecialParam::new(ParamOwner::FieldClasses(classes), name, kind)
}

/// Returns the special parameter `name` of all the field classes.
const fn any_field_class(name: &'static str, kind: SpecialArg) -> SpecialParam {
    SpecialParam::new(ParamOwner::AnyFieldClass, name, kind)
}

/// What owns a special parameter: the function declaring it, or the class taking it in `**kwargs`.
#[derive(Clone, Copy)]
enum ParamOwner {
    /// Methods of Odoo's `BaseModel`, not their overrides, e.g. `search`
    ModelMethods(&'static [&'static str]),
    /// Methods of Odoo's `Environment`, e.g. `ref`
    EnvMethods(&'static [&'static str]),
    /// Methods of the `res.users` class of `base`, not their overrides, e.g. `has_group`
    UserMethods(&'static [&'static str]),
    /// Methods the `web` module adds to all the models (its `Base`), not their overrides,
    /// e.g. `web_search_read`
    WebBaseMethods(&'static [&'static str]),
    /// Some field classes, e.g. `Selection`
    FieldClasses(&'static [&'static str]),
    /// All the field classes, e.g. for the parameters in `**kwargs`
    AnyFieldClass,
}

impl ParamOwner {
    /// Whether the given `owner` matches this `ParamOwner`.
    fn matches(self, session: &SessionInfo, owner: SymbolKey) -> bool {
        match self {
            ParamOwner::ModelMethods(methods) => {
                let models: &[&str] = if session.sync_odoo.version >= (18, 1) {
                    &["odoo", "orm", "models"]
                } else {
                    &["odoo", "models"]
                };
                is_method_of(session, owner, methods, models, "BaseModel")
            }
            ParamOwner::EnvMethods(methods) => {
                let environments: &[&str] = if session.sync_odoo.version >= (18, 1) {
                    &["odoo", "orm", "environments"]
                } else {
                    &["odoo", "api"]
                };
                is_method_of(session, owner, methods, environments, "Environment")
            }
            ParamOwner::UserMethods(methods) => {
                let users = if session.sync_odoo.version >= (18, 1) {
                    "ResUsers"
                } else {
                    "Users"
                };
                let res_users: &[&str] = &["odoo", "addons", "base", "models", "res_users"];
                is_method_of(session, owner, methods, res_users, users)
            }
            ParamOwner::WebBaseMethods(methods) => {
                let web_models: &[&str] = &["odoo", "addons", "web", "models", "models"];
                is_method_of(session, owner, methods, web_models, "Base")
            }
            ParamOwner::FieldClasses(classes) => owner_class(session, owner).is_some_and(|class| {
                SymbolTable::is_specific_field_class(session, class.into(), classes)
            }),
            ParamOwner::AnyFieldClass => owner_class(session, owner)
                .is_some_and(|class| SymbolTable::is_field_class(session, class.into())),
        }
    }
}

/// Whether `owner` is one of the `methods` of `class` in `module`, not an override.
fn is_method_of(
    session: &SessionInfo,
    owner: SymbolKey,
    methods: &[&str],
    module: &[&str],
    class: &str,
) -> bool {
    let SymbolKey::Function(function) = owner else {
        return false;
    };
    let method = session.st()[function].name.as_str();
    // The tree excludes the overrides
    methods.contains(&method)
        && session.sync_odoo.get_main_entry_tree(function) == (module, [class, method].as_slice())
}

/// Returns `owner` if it is a class, or its class if it is a constructor.
fn owner_class(session: &SessionInfo, owner: SymbolKey) -> Option<ClassKey> {
    match owner {
        SymbolKey::Class(class) => Some(class),
        SymbolKey::Function(function) if session.st()[function].name.as_str() == "__init__" => {
            match session.st()[function].parent() {
                FileContentParent::Class(class) => Some(class),
                _ => None,
            }
        }
        _ => None,
    }
}
