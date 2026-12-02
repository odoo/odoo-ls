# Edge cases of the values of Selection fields, asserted by
# tests/diagnostics/ols03030_selection_edge_cases.rs: one case per statement, found by its line, which must
# stay unique and ASCII-only.
from odoo import fields, models


class SelectionEdgeOther(models.Model):
    _name = 'selection_edge.other'
    _description = 'Selection Edge Other'

    state = fields.Selection([('open', 'Open'), ('closed', 'Closed')])


class SelectionEdgeRecord(models.Model):
    _name = 'selection_edge.record'
    _description = 'Selection Edge Record'

    name = fields.Char()
    state = fields.Selection([('draft', 'Draft'), ('done', 'Done')])
    other_id = fields.Many2one('selection_edge.other')
    other_state = fields.Selection(related='other_id.state')

    def union_of_models(self, flag):
        # `record` is a record of either model: 'open' is a value of `selection_edge.other`
        record = self if flag else self.other_id
        is_union_open = record.state == 'open'
        record.state = 'closed'
        record.write({'state': 'open'})
        is_union_unknown = record.state == 'unknown_union'
        record.write({'state': 'unknown_union_write'})
        record.search([('state', '=', 'open')])
        record.search([('state', 'in', ['draft', 'unknown_union_domain'])])

    def compare_places(self):
        # One diagnostic wherever the comparison is
        print(self.state == 'unknown_call_arg')
        if self.state == 'unknown_if':
            pass
        elif self.state == 'unknown_elif':
            pass
        records = [r for r in self if self.state == 'unknown_comprehension']
        assert self.state == 'unknown_assert'
        while self.state == 'unknown_while':
            break
        value = 1 if self.state == 'unknown_ifexp' else 2
        both = self.state == 'unknown_boolop' and self.name
        return self.state == 'unknown_return'

    def related_values(self):
        self.write({'other_state': 'open'})
        self.write({'other_state': 'unknown_related_twice'})


class SelectionEdgeRecordExtension(models.Model):
    _inherit = 'selection_edge.record'

    # Declared again, e.g. to store it
    other_state = fields.Selection(related='other_id.state', store=True)


class SelectionEdgeDelegating(models.Model):
    _name = 'selection_edge.delegating'
    _description = 'Selection Edge Delegating'
    _inherits = {'selection_edge.other': 'other_id'}

    other_id = fields.Many2one('selection_edge.other', required=True, ondelete='cascade')
    # Shadows the Selection field of `selection_edge.other`
    state = fields.Char()

    def shadowed_field(self):
        self.write({'state': 'free_text_write'})
        is_free_text = self.state == 'free_text_compare'
        self.search([('state', '=', 'free_text_domain')])
