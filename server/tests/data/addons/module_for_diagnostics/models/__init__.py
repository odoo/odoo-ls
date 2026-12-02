from . import bike_parts_wheel
from . import access_operator
from . import compute_sql
from . import magic_fields
from . import domain_operators
from . import model_order
from . import search_order
from . import search_domain
from . import record_values
from . import selection_values
from . import selection_edge_cases

from odoo import fields, models


class InitPackageUnknownModels(models.Model):
    _name = 'init.package.unknown.models'
    _inherit = ['init.unknown.inherited'] # OLS03002

    partner_id = fields.Many2one('init.unknown.comodel') # OLS03016

    def use_unknown_model(self):
        return self.env['init.unknown.env'] # OLS03002
