use odoo_ls_server::threads::SessionInfo;

use crate::common::case_failures;

/// Edge cases of OLS03030, each a statement of `selection_edge_cases.py`, found by its line:
/// - a record of either of two models: a value of either model is valid;
/// - a related field declared twice: the second `related` doesn't make the values incomplete, so
///   they are still checked;
/// - a field of the model shadowing a Selection field of the model it `_inherits`: they aren't
///   merged.
pub fn test_ols03030_selection_edge_cases(mut session: SessionInfo) {
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        // A record of either model: a value of one of them is valid
        ("is_union_open = record.state == 'open'", None),
        ("record.state = 'closed'", None),
        ("record.write({'state': 'open'})", None),
        ("is_union_unknown = record.state == 'unknown_union'", Some(("OLS03030", "'unknown_union'"))),
        ("record.write({'state': 'unknown_union_write'})", Some(("OLS03030", "'unknown_union_write'"))),
        ("record.search([('state', '=', 'open')])", None),
        ("record.search([('state', 'in', ['draft', 'unknown_union_domain'])])", Some(("OLS03030", "'unknown_union_domain'"))),
        // One diagnostic wherever the comparison is
        ("print(self.state == 'unknown_call_arg')", Some(("OLS03030", "'unknown_call_arg'"))),
        ("if self.state == 'unknown_if':", Some(("OLS03030", "'unknown_if'"))),
        ("elif self.state == 'unknown_elif':", Some(("OLS03030", "'unknown_elif'"))),
        ("records = [r for r in self if self.state == 'unknown_comprehension']", Some(("OLS03030", "'unknown_comprehension'"))),
        ("assert self.state == 'unknown_assert'", Some(("OLS03030", "'unknown_assert'"))),
        ("while self.state == 'unknown_while':", Some(("OLS03030", "'unknown_while'"))),
        ("value = 1 if self.state == 'unknown_ifexp' else 2", Some(("OLS03030", "'unknown_ifexp'"))),
        ("both = self.state == 'unknown_boolop' and self.name", Some(("OLS03030", "'unknown_boolop'"))),
        ("return self.state == 'unknown_return'", Some(("OLS03030", "'unknown_return'"))),
        // A related field declared twice
        ("self.write({'other_state': 'open'})", None),
        ("self.write({'other_state': 'unknown_related_twice'})", Some(("OLS03030", "'unknown_related_twice'"))),
        // A Char field of the model shadows the Selection field of the model it delegates to
        ("self.write({'state': 'free_text_write'})", None),
        ("is_free_text = self.state == 'free_text_compare'", None),
        ("self.search([('state', '=', 'free_text_domain')])", None),
    ];
    let failures = case_failures(&mut session, "selection_edge_cases.py", cases);
    assert!(failures.is_empty(), "selection edge cases:\n{}", failures.join("\n"));
}
