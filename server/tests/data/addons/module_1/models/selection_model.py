from odoo import fields, models

from .selection_constants import IMPORTED_KEY, IMPORTED_STATES

STATES = [("draft", "Draft"), ("done", "Done")]


class SelectionModel(models.Model):
    _name = "pygls.tests.selection_model"
    _description = "Selection fields giving their values in every way odoo-ls handles"

    literal = fields.Selection([("a", "A"), ("b", "B")])
    keyword = fields.Selection(selection=[("a", "A")])
    constant = fields.Selection(STATES)
    imported_constant = fields.Selection(IMPORTED_STATES)
    method = fields.Selection("_get_values")
    function = fields.Selection(lambda self: [("a", "A")])
    non_string_key = fields.Selection([(1, "One")])
    reference = fields.Reference(selection=[("res.partner", "Partner")])
    parent_id = fields.Many2one("pygls.tests.selection_model")
    literal_default = fields.Selection([("a", "A"), ("b", "B")], default="a")
    constant_default = fields.Selection(STATES, default="draft")

    def _get_values(self):
        return [("a", "A")]

    def _write_values(self):
        # The values of the Selection fields given to create, write or update
        self.write({"literal": "a"})
        self.write({"keyword": "a"})
        self.create({"imported_constant": "imported"})
        self.update({"method": "a"})

    def _search_values(self):
        # The values of the Selection fields compared in domains
        self.search([("literal", "=", "a")])
        self.search([("keyword", "in", ["a", "a"])])
        self.search([("parent_id.literal", "!=", "a")])
        self.search([("literal", "ilike", "a")])

    def _compare_values(self):
        # The values of the Selection fields compared or assigned
        is_literal = self.literal == "a"
        is_keyword = "a" == self.keyword
        is_in = self.literal in ("a", "a")
        is_parent = self.parent_id.literal != "a"
        is_less = self.literal < "a"
        self.literal = "a"
        self.parent_id.keyword = "a"


class SelectionModelExtension(models.Model):
    _inherit = "pygls.tests.selection_model"

    literal = fields.Selection(selection_add=[("c", "C"), ("a",)], default="c")
    keyed = fields.Selection([(IMPORTED_KEY, "Imported key")])

    def _compare_union(self, use_partner):
        # A record of one of two models, only one of which has the field
        record = self.env["res.partner"] if use_partner else self
        is_union = record.literal == "a"


class StateMixin:
    # A plain class, not a model, declaring a Selection field
    state = fields.Selection([("draft", "Draft")])

    def _is_draft(self):
        return self.state == "draft"


class SelectionOther(models.Model):
    _name = "pygls.tests.selection_other"
    _description = "A second model with a Selection field of the same name"

    literal = fields.Selection([("x", "X")])
    selection_id = fields.Many2one("pygls.tests.selection_model")

    def _compare_both(self, flag):
        # A record of either of two models, both of which have the field
        record = self if flag else self.selection_id
        is_both = record.literal == "x"
        is_both_second = record.literal == "b"
        is_both_in = record.literal in ("x", "b")
        # A call on a record of either of two models
        record.write({"literal": "x"})
        record.search([("literal", "=", "x")])
