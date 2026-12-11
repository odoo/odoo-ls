use std::ops::Range;

use itertools::Itertools;
use ruff_python_ast::ExprStringLiteral;
use ruff_text_size::Ranged;
use crate::core::diagnostics::{Diag, DiagnosticCode, create_diag};
use crate::core::evaluation_utils::DeepFieldEvalWalker;
use crate::core::symbols::symbol_keys::{ModelSymbolKey, ModuleKey};
use crate::features::ast_utils::AstUtils;
use crate::features::features_utils::OrderItem;
use crate::threads::SessionInfo;

pub(crate) struct OrderValidator<'o> {
    model: ModelSymbolKey,
    maybe_from_module: Option<ModuleKey>,
    order_string: &'o ExprStringLiteral,
    reported_comma: Option<usize>,
    diagnostics: Vec<Diag>,
}

impl<'o> OrderValidator<'o> {
    pub(crate) fn validate(
        session: &mut SessionInfo,
        model: ModelSymbolKey,
        maybe_from_module: Option<ModuleKey>,
        order_string: &'o ExprStringLiteral,
    ) -> Vec<Diag> {
        let order = order_string.value.to_str();
        if order.is_empty() {
            return vec![];
        }
        let mut validator = OrderValidator { model, maybe_from_module, order_string, reported_comma: None, diagnostics: vec![] };
        for item in OrderItem::split_order(order) {
            validator.check_item(session, &item);
        }
        validator.diagnostics
    }

    fn check_item(&mut self, session: &mut SessionInfo, item: &OrderItem) {
        if item.text.trim().is_empty() {
            // Point at the comma after the empty item, or before it for the last one: once for `','`.
            // A blank order (`' '`) has no comma: point at its first byte.
            let order_len = self.order_string.value.to_str().len();
            let comma = if item.end() < order_len { item.end() } else { item.start.saturating_sub(1) };
            if self.reported_comma != Some(comma) {
                self.push(session, DiagnosticCode::OLS03029, &["empty item"], comma..comma + 1);
                self.reported_comma = Some(comma);
            }
            return;
        }
        self.check_keywords(session, item);
        let Some((field_name, field_range)) = item.field() else {
            if let Some((word, range)) = item.first_word() {
                self.push(session, DiagnosticCode::OLS03029, &[&format!("missing field before `{word}`")], range);
            }
            return;
        };
        if let Some((word, range)) = item.first_word()
            && word.ends_with('.')
        {
            self.push(session, DiagnosticCode::OLS03029, &["missing property after `.`"], range.end - 1..range.end);
        }
        let mut walker = DeepFieldEvalWalker::new(self.model.into(), self.maybe_from_module);
        if walker.get_model_fields(session, self.model.into(), field_name).is_empty() {
            self.push(session, DiagnosticCode::OLS03014, &[], field_range);
        } else if let Some((property_name, property_range)) = item.property()
            // Other field types may accept properties (e.g. Properties fields), so they are not checked
            && walker.last_field_is_many2one(session)
            && property_name != "id"
        {
            let detail = format!("only `.id` is allowed, not `.{property_name}`");
            self.push(session, DiagnosticCode::OLS03029, &[&detail], property_range);
        }
    }

    fn check_keywords(&mut self, session: &SessionInfo, item: &OrderItem) {
        let keywords = item.keywords();
        let words: Vec<&str> = keywords.iter().map(|(keyword, _)| *keyword).collect();
        for (index, (keyword, range)) in keywords.iter().enumerate() {
            let allowed = OrderItem::next_keywords(&words[..index]);
            if !allowed.iter().any(|allowed| allowed.eq_ignore_ascii_case(keyword)) {
                let detail = match allowed {
                    [] => format!("unexpected `{keyword}`"),
                    _ => {
                        let expected = allowed.iter().map(|allowed| format!("`{allowed}`")).join(" or ");
                        format!("expected {expected}, got `{keyword}`")
                    }
                };
                self.push(session, DiagnosticCode::OLS03029, &[&detail], range.clone());
                return;
            }
            if let Some((previous, previous_range)) = index.checked_sub(1).map(|previous| &keywords[previous])
                && previous.eq_ignore_ascii_case("nulls")
                && &self.order_string.value.to_str()[previous_range.end..range.start] != " "
            {
                let detail = format!("`nulls {keyword}` takes a single space");
                self.push(session, DiagnosticCode::OLS03029, &[&detail], previous_range.start..range.end);
                return;
            }
        }
        if let Some((keyword, range)) = keywords.last()
            && keyword.eq_ignore_ascii_case("nulls")
        {
            let detail = format!("`{keyword}` must be followed by `first` or `last`");
            self.push(session, DiagnosticCode::OLS03029, &[&detail], range.clone());
        }
    }

    /// Pushes a `code` diagnostic on the bytes `range` of the order's value, or on the whole string
    /// when they are not in the source as written (escapes, implicit concatenation).
    fn push(&mut self, session: &SessionInfo, code: DiagnosticCode, params: &[&str], range: Range<usize>) {
        let range = AstUtils::range_in_file(self.order_string, range.start, range.end)
            .unwrap_or(self.order_string.range());
        self.diagnostics.extend(create_diag(session, code, params, range));
    }
}
