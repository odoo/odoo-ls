# Values of the Selection fields given to `create`, `write` and `update`, compared in domains, given as
# `default`, compared or assigned, asserted by
# tests/diagnostics/ols03030_selection_values.rs: one case per call, found by its line, which must stay unique
# and ASCII-only.
from odoo import fields, models

STATES = [('draft', 'Draft'), ('done', 'Done')]


class SelectionValuesRecord(models.Model):
    _name = 'selection_values.record'
    _description = 'Selection Values Record'

    name = fields.Char()
    parent_id = fields.Many2one('selection_values.record')
    state = fields.Selection([('draft', 'Draft'), ('done', 'Done')])
    constant_state = fields.Selection(STATES)
    method_state = fields.Selection('_get_states')
    related_state = fields.Selection(related='parent_id.state')
    added_state = fields.Selection([('draft', 'Draft')])
    default_state = fields.Selection([('draft', 'Draft')], default='draft')
    wrong_default_state = fields.Selection([('draft', 'Draft')], default='unknown_default')
    method_default_state = fields.Selection('_get_states', default='unknown_method_default')

    def _get_states(self):
        return [('draft', 'Draft')]

    def selection_values(self, value):
        self.write({'state': 'draft'})
        self.write({'state': 'unknown_state'})
        self.create({'constant_state': 'unknown_constant'})
        self.create([{'state': 'done'}, {'state': 'unknown_list'}])
        # Odoo builds the values of a method at runtime
        self.write({'method_state': 'unknown_method'})
        # A related field has the values of its target
        self.write({'related_state': 'done'})
        self.write({'related_state': 'unknown_related'})
        # An extension adds values
        self.write({'added_state': 'extra'})
        self.write({'added_state': 'unknown_added'})
        # Only string values are checked
        self.write({'state': False, 'added_state': value})
        # Not a Selection field
        self.write({'name': 'unknown_name'})

    def selection_domains(self):
        self.search([('state', '=', 'draft')])
        self.search([('state', '=', 'unknown_domain')])
        self.search([('state', 'in', ['done', 'unknown_in'])])
        self.search([('state', 'not in', ('draft', 'unknown_not_in'))])
        # A path through a relational field
        self.search([('parent_id.state', '!=', 'unknown_path')])
        # A path through a non relational field
        self.search([('state.name', '=', 'unknown_after_selection')])
        # Only the operators comparing values are checked
        self.search([('state', 'ilike', 'unknown_ilike')])
        # Odoo builds the values of a method at runtime
        self.search([('method_state', '=', 'unknown_method_domain')])

    def selection_comparisons(self, value):
        is_draft = self.state == 'draft'
        is_unknown = self.state == 'unknown_equal'
        is_reversed = 'unknown_reversed' == self.state
        is_not_equal = self.state != 'unknown_not_equal'
        is_in = self.state in ('done', 'unknown_in_tuple')
        is_not_in = self.state not in ['draft', 'unknown_not_in_list']
        is_in_set = self.state in {'unknown_in_set'}
        # Through a relational field
        is_parent = self.parent_id.state == 'unknown_parent'
        # In a lambda, whose parameters have no type
        records = self.filtered(lambda record: self.state == 'unknown_lambda')
        records = self.filtered(lambda record: record.state == 'unknown_lambda_parameter')
        # Each pair of a chain
        is_chain = 'draft' == self.state != 'unknown_chain'
        # Only the operators comparing values
        is_less = self.state < 'unknown_less'
        # A substring of the value, not a value
        is_substring = 'unknown_substring' in self.state
        # Odoo builds the values of a method at runtime
        is_method = self.method_state == 'unknown_method_compare'
        # Not a Selection field, or not a field
        is_name = self.name == 'unknown_name_compare'
        is_value = value == 'unknown_value_compare'

    def selection_assignments(self):
        self.state = 'draft'
        self.state = 'unknown_assign'
        self.parent_id.state = 'unknown_parent_assign'
        for record in self:
            record.state = 'unknown_loop_assign'
        # Odoo builds the values of a method at runtime
        self.method_state = 'unknown_method_assign'
        # Not a Selection field, or not a string
        self.name = 'unknown_name_assign'
        self.state = self.name
        # An annotated assignment
        self.state: str = 'unknown_annotated'
        # Only an assignment to a single target is checked, as for hover and completion
        self.state = self.name = 'unknown_chained'


class SelectionValuesExtension(models.Model):
    _inherit = 'selection_values.record'

    added_state = fields.Selection(selection_add=[('extra', 'Extra'), ('draft',)], default='extra')
