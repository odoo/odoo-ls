use odoo_ls_server::threads::SessionInfo;

use crate::common::case_failures;

/// Test OLS03030 on the values of Selection fields given to `create`, `write` and `update`, compared in
/// domains, given as `default`, compared or assigned.
/// Each case is a statement of `selection_values.py`, found by its line.
pub fn test_ols03030_selection_values(mut session: SessionInfo) {
    // (the call as written, then the expected code and the text it points at, if invalid)
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("self.write({'state': 'draft'})", None),
        ("self.write({'state': 'unknown_state'})", Some(("OLS03030", "'unknown_state'"))),
        ("self.create({'constant_state': 'unknown_constant'})", Some(("OLS03030", "'unknown_constant'"))),
        ("self.create([{'state': 'done'}, {'state': 'unknown_list'}])", Some(("OLS03030", "'unknown_list'"))),
        // Odoo builds the values of a method at runtime
        ("self.write({'method_state': 'unknown_method'})", None),
        // A related field has the values of its target
        ("self.write({'related_state': 'done'})", None),
        ("self.write({'related_state': 'unknown_related'})", Some(("OLS03030", "'unknown_related'"))),
        // An extension adds values
        ("self.write({'added_state': 'extra'})", None),
        ("self.write({'added_state': 'unknown_added'})", Some(("OLS03030", "'unknown_added'"))),
        // Only string values are checked
        ("self.write({'state': False, 'added_state': value})", None),
        // Not a Selection field
        ("self.write({'name': 'unknown_name'})", None),
        // Domains
        ("self.search([('state', '=', 'draft')])", None),
        ("self.search([('state', '=', 'unknown_domain')])", Some(("OLS03030", "'unknown_domain'"))),
        ("self.search([('state', 'in', ['done', 'unknown_in'])])", Some(("OLS03030", "'unknown_in'"))),
        ("self.search([('state', 'not in', ('draft', 'unknown_not_in'))])", Some(("OLS03030", "'unknown_not_in'"))),
        ("self.search([('parent_id.state', '!=', 'unknown_path')])", Some(("OLS03030", "'unknown_path'"))),
        ("self.search([('state.name', '=', 'unknown_after_selection')])", Some(("OLS03013", "'state.name'"))),
        ("self.search([('state', 'ilike', 'unknown_ilike')])", None),
        ("self.search([('method_state', '=', 'unknown_method_domain')])", None),
        // Defaults
        ("default_state = fields.Selection([('draft', 'Draft')], default='draft')", None),
        ("wrong_default_state = fields.Selection([('draft', 'Draft')], default='unknown_default')", Some(("OLS03030", "'unknown_default'"))),
        ("method_default_state = fields.Selection('_get_states', default='unknown_method_default')", None),
        // An extension's default can be a value it adds
        ("added_state = fields.Selection(selection_add=[('extra', 'Extra'), ('draft',)], default='extra')", None),
        // Comparisons
        ("is_draft = self.state == 'draft'", None),
        ("is_unknown = self.state == 'unknown_equal'", Some(("OLS03030", "'unknown_equal'"))),
        ("is_reversed = 'unknown_reversed' == self.state", Some(("OLS03030", "'unknown_reversed'"))),
        ("is_not_equal = self.state != 'unknown_not_equal'", Some(("OLS03030", "'unknown_not_equal'"))),
        ("is_in = self.state in ('done', 'unknown_in_tuple')", Some(("OLS03030", "'unknown_in_tuple'"))),
        ("is_not_in = self.state not in ['draft', 'unknown_not_in_list']", Some(("OLS03030", "'unknown_not_in_list'"))),
        ("is_in_set = self.state in {'unknown_in_set'}", Some(("OLS03030", "'unknown_in_set'"))),
        ("is_parent = self.parent_id.state == 'unknown_parent'", Some(("OLS03030", "'unknown_parent'"))),
        ("records = self.filtered(lambda record: self.state == 'unknown_lambda')", Some(("OLS03030", "'unknown_lambda'"))),
        // The parameters of a lambda have no type, e.g. the records of `filtered`
        ("records = self.filtered(lambda record: record.state == 'unknown_lambda_parameter')", None),
        ("is_chain = 'draft' == self.state != 'unknown_chain'", Some(("OLS03030", "'unknown_chain'"))),
        ("is_less = self.state < 'unknown_less'", None),
        ("is_substring = 'unknown_substring' in self.state", None),
        ("is_method = self.method_state == 'unknown_method_compare'", None),
        ("is_name = self.name == 'unknown_name_compare'", None),
        ("is_value = value == 'unknown_value_compare'", None),
        // Assignments
        ("self.state = 'draft'", None),
        ("self.state = 'unknown_assign'", Some(("OLS03030", "'unknown_assign'"))),
        ("self.parent_id.state = 'unknown_parent_assign'", Some(("OLS03030", "'unknown_parent_assign'"))),
        ("record.state = 'unknown_loop_assign'", Some(("OLS03030", "'unknown_loop_assign'"))),
        ("self.method_state = 'unknown_method_assign'", None),
        ("self.name = 'unknown_name_assign'", None),
        ("self.state = self.name", None),
        ("self.state: str = 'unknown_annotated'", Some(("OLS03030", "'unknown_annotated'"))),
        ("self.state = self.name = 'unknown_chained'", None),
    ];
    let failures = case_failures(&mut session, "selection_values.py", cases);
    assert!(
        failures.is_empty(),
        "selection values diagnostics:\n{}",
        failures.join("\n")
    );
}
