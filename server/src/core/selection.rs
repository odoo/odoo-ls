use crate::{
    constants::OYarn,
    core::{
        evaluation::{Evaluation, EvaluationValue},
        evaluation_context::{Context, ContextKey, ContextValue},
        evaluation_utils::DeepFieldEvalWalker,
        python_arch_eval::PythonArchEval,
        symbols::{
            SymbolTable,
            storage::{FileContentParent, xml::xml_field_symbol::XmlFieldName},
            symbol_keys::{
                ClassKey, ModelSymbolKey, ModuleKey, SymbolKey, VariableKey, Wk, XmlRecordKey,
            },
        },
    },
    oyarn,
    threads::SessionInfo,
    utils::HashSet,
};

use ruff_python_ast::{Arguments, Expr, ExprStringLiteral};
use ruff_text_size::{Ranged, TextRange, TextSize};
use std::sync::Arc;

/// Domain operators testing whether a field equals one of the values, e.g. `('state', 'in', ['draft'])`.
pub const EQUALITY_OPERATORS: [&str; 4] = ["=", "!=", "in", "not in"];

/// `(key, label, range)`, `range` being the one of the `(key, label)` tuple in the file declaring it,
/// or of the whole list for an XML field.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SelectionValue(pub OYarn, pub OYarn, pub TextRange);

/// The values of one `selection` or `selection_add` argument.
#[derive(Debug, Clone, PartialEq, Hash)]
pub enum DeclaredSelection {
    /// The values, and the constant holding them, `None` when they are written in the call or in XML.
    /// Shared, as the context holding them is cloned each time the field is evaluated
    Known(Arc<[SelectionValue]>, Option<Wk<SymbolKey>>),
    /// A method, a lambda, or a list odoo-ls can't read
    Unknown,
}

impl DeclaredSelection {
    /// Reads a literal list, or a constant holding one.
    pub fn from_argument(
        session: &mut SessionInfo,
        argument: &Expr,
        parent: SymbolKey,
        max_infer: &TextSize,
    ) -> Self {
        // Literals don't need an evaluation
        if let Some(items) = sequence_items(argument) {
            return Self::from_items(items, None);
        }
        match Evaluation::expr_to_value_with_holder(
            session,
            argument,
            parent,
            max_infer,
            false,
            &mut vec![],
        ) {
            Some((EvaluationValue::LIST(items) | EvaluationValue::TUPLE(items), holder)) => {
                Self::from_items(&items, holder)
            }
            _ => Self::Unknown,
        }
    }

    /// Reads a list written as Python source, in XML.
    /// The text is parsed on its own, so every value gets `range`, the range of the text in its file.
    fn from_text(text: &str, range: TextRange) -> Self {
        let parsed = ruff_python_parser::parse_expression(text.trim()).ok();
        let declared = parsed
            .as_ref()
            .and_then(|parsed| sequence_items(parsed.expr()))
            .map(|items| Self::from_items(items, None));
        match declared {
            Some(Self::Known(values, _)) => Self::Known(
                values
                    .iter()
                    .map(|SelectionValue(key, label, _)| SelectionValue(key.clone(), label.clone(), range))
                    .collect(),
                None,
            ),
            _ => Self::Unknown,
        }
    }

    /// `holder` is the constant holding `items`,
    /// `None` when they are written in the call (as a constant literal) or in XML.
    fn from_items(items: &[Expr], holder: Option<SymbolKey>) -> Self {
        let mut values = vec![];
        for item in items {
            match sequence_items(item) {
                // `selection_add` 1-tuples only reorder the values
                Some([Expr::StringLiteral(_)]) => {}
                Some([Expr::StringLiteral(key), Expr::StringLiteral(label)]) => {
                    values.push(SelectionValue(
                        oyarn!("{}", key.value),
                        oyarn!("{}", label.value),
                        item.range(),
                    ))
                }
                _ => return Self::Unknown,
            }
        }
        Self::Known(values.into(), holder.map(Wk::from))
    }
}

/// Returns the `selection` and `selection_add` arguments of a `fields.Selection(...)` call.
pub fn call_arguments(arguments: &Arguments) -> [Option<&Expr>; 2] {
    [
        arguments.find_argument_value("selection", 0),
        arguments
            .find_keyword("selection_add")
            .map(|keyword| &keyword.value),
    ]
}

/// Returns the values a `fields.Selection(...)` call declares.
pub fn call_values(
    session: &mut SessionInfo,
    arguments: &Arguments,
    parent: SymbolKey,
) -> Vec<SelectionValue> {
    let mut merge = SelectionMerge::default();
    for argument in call_arguments(arguments).into_iter().flatten() {
        let declared =
            DeclaredSelection::from_argument(session, argument, parent, &arguments.range.start());
        merge.add(session, &declared, None);
    }
    merge.values
}

/// Returns the field path (nested field name) of the leaf of `domain`.
/// If `string` is the compared value (right side), and the operator is one of
/// `EQUALITY_OPERATORS`.
/// The value of the leaf is `string`, or a list or tuple holding it.
/// e.g. `state` for `'draft'` in `[('state', 'in', ['draft'])]`
pub fn find_compared_field_path<'a>(
    domain: &'a Expr,
    string: &ExprStringLiteral,
) -> Option<&'a ExprStringLiteral> {
    sequence_items(domain)?.iter().find_map(|leaf| {
        let [
            Expr::StringLiteral(path),
            Expr::StringLiteral(operator),
            value,
        ] = sequence_items(leaf)?
        else {
            return None;
        };
        let values = sequence_items(value).unwrap_or(std::slice::from_ref(value));
        (EQUALITY_OPERATORS.contains(&operator.value.to_str())
            && values.iter().any(|value| value.range() == string.range))
        .then_some(path)
    })
}

/// Returns the selection declared value (`(key, label)` tuple of the list or tuple `argument`) whose key is `string`.
/// e.g. `('draft', 'Draft')` for `'draft'` in `[('draft', 'Draft')]`
pub fn declared_value<'a>(argument: &'a Expr, string: &ExprStringLiteral) -> Option<&'a Expr> {
    sequence_items(argument)?.iter().find(|item| {
        matches!(sequence_items(item), Some([Expr::StringLiteral(key), _]) if key.range == string.range)
    })
}

/// Returns the Selection field of `class` whose call holds the expression at `range`:
/// where this expression is its `default`, or a `(key, label)` tuple of its `selection` or `selection_add`.
pub fn field_declaring_at(
    session: &mut SessionInfo,
    class: ClassKey,
    range: TextRange,
) -> Option<VariableKey> {
    let st = session.st();
    let variables = st
        .all_symbols(class.into())
        .into_iter()
        .filter_map(|symbol| match symbol {
            SymbolKey::Variable(variable) => Some(variable),
            _ => None,
        })
        // The field's evaluation has the range of its call, so only follow the variables holding it
        .filter(|&variable| {
            st[variable].evaluations.iter().any(|evaluation| {
                evaluation
                    .range
                    .is_some_and(|call_range| call_range.contains_range(range))
            })
        })
        .collect::<Vec<_>>();
    variables.into_iter().find(|&variable| {
        let contexts = selection_field_contexts(session, variable);
        contexts
            .iter()
            .flat_map(Context::iter)
            .any(|entry| match entry {
                (ContextKey::SelectionDefaultArgRange, ContextValue::RANGE(default_range)) => {
                    *default_range == range
                }
                // The values of a constant have their ranges in its file
                (
                    ContextKey::SelectionValues | ContextKey::SelectionAdd,
                    ContextValue::SELECTION(DeclaredSelection::Known(values, None)),
                ) => values
                    .iter()
                    .any(|SelectionValue(_, _, value_range)| *value_range == range),
                _ => false,
            })
    })
}

/// The values of a Selection field, merged from all its declarations.
#[derive(Debug, Clone)]
pub struct MergedSelection {
    /// One per key, from the last declaration giving it
    pub values: Vec<SelectionValue>,
    /// Whether `values` holds all possible values
    pub complete: bool,
    /// Every declared value, with the symbol whose file holds its range: a field, a constant or an
    /// XML record. The values of a constant that is gone have none.
    pub declarations: Vec<(SymbolKey, SelectionValue)>,
}

impl MergedSelection {
    /// Returns `None` if `path` (e.g. `state` or `partner_id.state`) isn't a Selection field.
    pub fn from_field_path(
        session: &mut SessionInfo,
        model: ModelSymbolKey,
        path: &str,
        from_module: Option<ModuleKey>,
    ) -> Option<Self> {
        let mut walker = DeepFieldEvalWalker::new(model.into(), from_module);
        let mut declarations = vec![];
        for name in path.split('.') {
            let model = walker.get_model_symbol(session)?;
            declarations = walker.get_model_fields(session, model, name);
        }
        Self::from_fields(session, &declarations, from_module)
    }

    /// The values of the declarations of one field, as found on a model, e.g. by
    /// `DeepFieldEvalWalker::get_model_fields`.
    /// Returns `None` if none is a Selection field.
    pub fn from_fields(
        session: &mut SessionInfo,
        declarations: &[SymbolKey],
        from_module: Option<ModuleKey>,
    ) -> Option<Self> {
        Self::from_declarations(session, declarations, from_module, &mut HashSet::default())
    }

    pub fn contains(&self, key: &str) -> bool {
        self.values
            .iter()
            .any(|SelectionValue(known, _, _)| known.as_str() == key)
    }

    /// Merges all `declarations`, as their runtime order is unknown.
    /// `visited` holds the declarations being merged, to stop `related` loops.
    fn from_declarations(
        session: &mut SessionInfo,
        declarations: &[SymbolKey],
        from_module: Option<ModuleKey>,
        visited: &mut HashSet<SymbolKey>,
    ) -> Option<Self> {
        declarations
            .iter()
            .fold(SelectionMerge::default(), |merge, &declaration| {
                merge.add_declaration(session, declaration, from_module, visited)
            })
            .finish()
    }
}

#[derive(Default)]
struct SelectionMerge {
    values: Vec<SelectionValue>,
    declarations: Vec<(SymbolKey, SelectionValue)>,
    is_selection: bool,
    /// Has `selection` or `related`, not only `selection_add`
    has_base: bool,
    /// Has values odoo-ls can't read
    has_unknown: bool,
    /// Has a declaration that isn't a Selection field, e.g. a field of the model shadowing the
    /// Selection field of a model it `_inherits`
    has_other_type: bool,
}

impl SelectionMerge {
    fn add_declaration(
        mut self,
        session: &mut SessionInfo,
        declaration: SymbolKey,
        from_module: Option<ModuleKey>,
        visited: &mut HashSet<SymbolKey>,
    ) -> Self {
        if visited.insert(declaration) {
            match declaration {
                SymbolKey::XmlRecord(record) => self.add_xml_field(session, record),
                SymbolKey::Variable(variable) => {
                    self.add_python_field(session, variable, from_module, visited)
                }
                _ => {}
            }
            visited.remove(&declaration);
        }
        self
    }

    fn add_xml_field(&mut self, session: &SessionInfo, record_key: XmlRecordKey) {
        let record = &session.st()[record_key];
        if record
            .get_field_text(XmlFieldName::Type, session.st())
            .as_deref()
            != Some("selection")
        {
            self.has_other_type = true;
            return;
        }
        self.is_selection = true;
        // `ir.model.fields.selection` records can add values
        self.has_unknown = true;
        if let Some(field) = record
            .fields()
            .get(XmlFieldName::Selection.as_str())
            .map(|&field| &session.st()[field])
            && let Some(text) = &field.text
        {
            let declared =
                DeclaredSelection::from_text(text, field.text_range.unwrap_or(field.range));
            self.add(session, &declared, Some(record_key.into()));
        }
    }

    fn add_python_field(
        &mut self,
        session: &mut SessionInfo,
        variable: VariableKey,
        from_module: Option<ModuleKey>,
        visited: &mut HashSet<SymbolKey>,
    ) {
        let FileContentParent::Class(class) = session.st()[variable].parent() else {
            return;
        };
        let contexts = selection_field_contexts(session, variable);
        if contexts.is_empty() {
            self.has_other_type = true;
            return;
        }
        self.is_selection = true;
        for entry in contexts.iter().flat_map(Context::iter) {
            match entry {
                (ContextKey::SelectionValues, ContextValue::SELECTION(declared)) => {
                    self.has_base = true;
                    self.add(session, declared, Some(variable.into()));
                }
                (ContextKey::SelectionAdd, ContextValue::SELECTION(declared)) => {
                    self.add(session, declared, Some(variable.into()))
                }
                (ContextKey::Related, ContextValue::STRING(related)) => {
                    self.has_base = true;
                    let targets =
                        PythonArchEval::get_nested_sub_field(session, related, class, from_module);
                    match MergedSelection::from_declarations(
                        session,
                        &targets,
                        from_module,
                        visited,
                    ) {
                        Some(target) => {
                            self.has_unknown |= !target.complete;
                            self.add_values(target.values, None);
                            for declaration in target.declarations {
                                self.keep_declaration(declaration);
                            }
                        }
                        None => self.has_unknown = true,
                    }
                }
                _ => {}
            }
        }
    }

    /// `declaration` is the symbol declaring `declared`: a field or an XML record. `None` keeps no
    /// declarations for values written in the call.
    fn add(
        &mut self,
        session: &SessionInfo,
        declared: &DeclaredSelection,
        declaration: Option<SymbolKey>,
    ) {
        match declared {
            DeclaredSelection::Known(values, constant) => {
                // The ranges are in the file of the constant, or else of the declaration
                let holder = match constant {
                    Some(constant) => constant.upgrade(session.st()),
                    None => declaration,
                };
                self.add_values(values.iter().cloned(), holder);
            }
            DeclaredSelection::Unknown => self.has_unknown = true,
        }
    }

    /// Replaces the label and range of known keys.
    /// `holder` is the symbol whose file holds the ranges of `values`, `None` to keep no declarations.
    fn add_values(
        &mut self,
        values: impl IntoIterator<Item = SelectionValue>,
        holder: Option<SymbolKey>,
    ) {
        for value in values {
            if let Some(holder) = holder {
                self.keep_declaration((holder, value.clone()));
            }
            match self.values.iter_mut().find(|known| known.0 == value.0) {
                Some(known) => *known = value,
                None => self.values.push(value),
            }
        }
    }

    /// Keeps `declaration` once, e.g. a constant given to several declarations, or the target of a
    /// field declared twice as related to it.
    fn keep_declaration(&mut self, declaration: (SymbolKey, SelectionValue)) {
        if !self.declarations.contains(&declaration) {
            self.declarations.push(declaration);
        }
    }

    /// Returns `None` if no declaration is a Selection field.
    fn finish(self) -> Option<MergedSelection> {
        self.is_selection.then(|| MergedSelection {
            values: self.values,
            complete: self.has_base && !self.has_unknown && !self.has_other_type,
            declarations: self.declarations,
        })
    }
}

/// Returns the items of a list or tuple literal.
fn sequence_items(expr: &Expr) -> Option<&[Expr]> {
    match expr {
        Expr::List(list) => Some(&list.elts),
        Expr::Tuple(tuple) => Some(&tuple.elts),
        _ => None,
    }
}

/// Returns the contexts (arguments) of the `fields.Selection(...)` calls `variable` evaluates to.
fn selection_field_contexts(session: &mut SessionInfo, variable: VariableKey) -> Vec<Context> {
    let mut contexts = vec![];
    for evaluation in session.st()[variable].evaluations.clone() {
        let symbol = evaluation
            .symbol
            .get_symbol(session, None, &mut vec![], None);
        for field in SymbolTable::follow_ref(&symbol, session, None, true, false, None, None) {
            if let Some(field_key) = field.upgrade_weak(session.st())
                && SymbolTable::is_specific_field_class(session, field_key, &["Selection"])
            {
                contexts.push(field.get_weak().context.clone());
            }
        }
    }
    contexts
}
