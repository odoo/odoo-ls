from odoo import api, fields, models


class SemTokensNameLookup(models.Model):
    _name = 'sem.tokens.name.lookup'
    _description = 'Model names where fields, methods or values are expected'

    name = fields.Char()
    related_to_model = fields.Char(related='sem.tokens.other')
    computed_by_model = fields.Char(compute='sem.tokens.other')

    @api.depends('sem.tokens.other')
    def _compute_name(self):
        return self.search([('name', '=', 'sem.tokens.other')])
