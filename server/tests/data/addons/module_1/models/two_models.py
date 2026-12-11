# A record of either of two models, for `test_call_argument_two_models_completion` and
# `test_domain_item_expression_completion` (tests/odoo/test_completion.rs), each case found by its text.
from odoo import fields, models


class TwoModelsFirst(models.Model):
    _name = "pygls.tests.two_models_first"
    _description = "The first of two models a record can be"

    name = fields.Char()
    second_id = fields.Many2one("pygls.tests.two_models_second")

    def _complete_both(self, flag):
        # `record` is a record of either model
        record = self if flag else self.second_id
        record.write({"name": False, "second_only": False})
        record.create([{"second_only": False}])
        record.search([("second_only", "=", False)])
        record.search([], order="second_only")
        # An expression as an item of a domain
        self.search([self._complete_both(flag)])
        self.search([flag])


class TwoModelsSecond(models.Model):
    _name = "pygls.tests.two_models_second"
    _description = "The second of two models a record can be"

    name = fields.Char()
    second_only = fields.Char()
