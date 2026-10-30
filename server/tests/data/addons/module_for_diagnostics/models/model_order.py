# The `_order` scenarios. Every test of `_order` reads this file, and finds its statements by text:
# - tests/diagnostics/ols03029.rs: `case_failures`, by the statement of the line. Each statement
#   must stay unique, and ASCII-only.
# - tests/odoo/test_completion.rs: `test_order_completion_*`.
# - tests/odoo/test_semantic_tokens.rs: `check_model_order_tokens`.
# - tests/odoo/test_get_symbol.rs: `test_model_order_fields`.
# These find a line by an anchor that must be on one line only, or on one line of a class when the
# same statement is written in several classes. They need ASCII-only lines too. Anything below
# the `_order` validation cases may have diagnostics: only the cases of ols03029.rs are asserted.
from odoo import fields, models


class OrderCheckOwner(models.Model):
    _name = 'order_check.owner'
    _description = 'Order Check Owner'

    owner_name = fields.Char()


class OrderCheck(models.Model):
    _name = 'order_check.record'
    _description = 'Order Check'
    _order = 'name desc, id'

    name = fields.Char()
    parent_id = fields.Many2one('order_check.record')
    owner_id = fields.Many2one('order_check.owner')


class OrderCheckUpperCase(models.Model):
    _inherit = 'order_check.record'
    _order = 'name DESC NULLS LAST'


class OrderCheckIdProperty(models.Model):
    _inherit = 'order_check.record'
    _order = 'parent_id.id desc'


class OrderCheckConcatenated(models.Model):
    _inherit = 'order_check.record'
    _order = 'na' 'me'


class OrderCheckEscape(models.Model):
    _inherit = 'order_check.record'
    _order = "name,\tid"


class OrderCheckEmpty(models.Model):
    _inherit = 'order_check.record'
    _order = ''


class OrderCheckUnknownField(models.Model):
    _inherit = 'order_check.record'
    _order = 'unknown_field'


class OrderCheckQuotedField(models.Model):
    _inherit = 'order_check.record'
    _order = '"name"'


class OrderCheckFunc(models.Model):
    _inherit = 'order_check.record'
    _order = 'name:month desc'


class OrderCheckWrongDirection(models.Model):
    _inherit = 'order_check.record'
    _order = 'name dsc'


class OrderCheckNullsAlone(models.Model):
    _inherit = 'order_check.record'
    _order = 'name nulls'


class OrderCheckWrongNulls(models.Model):
    _inherit = 'order_check.record'
    _order = 'name nulls firts'


class OrderCheckDirectionAfterNulls(models.Model):
    _inherit = 'order_check.record'
    _order = 'name nulls first desc'


class OrderCheckNullsSpaces(models.Model):
    _inherit = 'order_check.record'
    _order = 'name nulls  first'


class OrderCheckEmptyItem(models.Model):
    _inherit = 'order_check.record'
    _order = 'name,,id'


class OrderCheckTrailingComma(models.Model):
    _inherit = 'order_check.record'
    _order = 'name,'


class OrderCheckOnlyComma(models.Model):
    _inherit = 'order_check.record'
    _order = ','


class OrderCheckBlank(models.Model):
    _inherit = 'order_check.record'
    _order = ' '


class OrderCheckNotMany2one(models.Model):
    _inherit = 'order_check.record'
    _order = 'name.id'


class OrderCheckNotId(models.Model):
    _inherit = 'order_check.record'
    _order = 'parent_id.name'


class OrderCheckMissingField(models.Model):
    _inherit = 'order_check.record'
    _order = '.id desc'


class OrderCheckTrailingDot(models.Model):
    _inherit = 'order_check.record'
    _order = 'parent_id.'


class OrderCheckTrailingDotDirection(models.Model):
    _inherit = 'order_check.record'
    _order = 'parent_id. desc'


class OrderCheckTrailingDotNotMany2one(models.Model):
    _inherit = 'order_check.record'
    _order = 'name.'


class OrderCheckAnnotated(models.Model):
    _inherit = 'order_check.record'
    _order: str = 'unknown_field'


ORDER = 'unknown_field'


class OrderCheckConstant(models.Model):
    _inherit = 'order_check.record'
    # Not a string written here: not validated, neither here nor where `ORDER` is defined
    _order = ORDER


class OrderCheckAlternatives(models.Model):
    _inherit = 'order_check.record'
    if ORDER:
        _order = 'unknown_if_field'
    else:
        _order = 'unknown_else_field'


# noqa: OLS03014
class OrderCheckClassNoqa(models.Model):
    _inherit = 'order_check.record'
    # The class's noqa silences the unknown field, not the wrong direction
    _order = 'unknown_noqa_field dsc'


# What the other tests read: `_order` as it is completed, coloured, hovered and followed.

class OrderCheckControls(models.Model):
    _inherit = 'order_check.record'

    # Where a field of the comodel leads from a path
    owner_label = fields.Char(related='owner_id.owner_name')

    def controls(self):
        # Where `self.<field>` and a model name lead, to compare with where `_order` leads
        _ = self.name
        _ = self.owner_id
        _ = self.env['order_check.owner']


class OrderCheckKeywords(models.Model):
    _inherit = 'order_check.record'
    # What is completed depends on the word of the item under the cursor
    _order = "name desc nulls last, parent_id.id, name.id, id"


class OrderCheckWhileTyping(models.Model):
    _inherit = 'order_check.record'
    # An annotated assignment, as the string looks while typing
    _order: str = "name, "


class OrderCheckFields(models.Model):
    _inherit = 'order_check.record'
    # A model's `_order`. Each item's field gets a token, its direction none.
    # The trailing comma is how the string looks while typing.
    _order = 'owner_id desc, name, id,'


class OrderCheckSplit(models.Model):
    _inherit = 'order_check.record'
    # Field split between the parts of an implicitly concatenated string
    _order = 'owner_' 'id'


class OrderCheckProperty(models.Model):
    _inherit = 'order_check.record'

    owner_record = fields.Many2one('order_check.owner')
    # `.id` is a property of the field `owner_record`: the `id` field of its comodel
    _order = 'owner_record.id desc, name'


class OrderCheckComodelProperty(models.Model):
    _inherit = 'order_check.record'
    # Only the comodel has `owner_name`, so it is looked up there. Odoo refuses a property other
    # than `id` on a many2one.
    _order = 'owner_id.owner_name'


class OrderCheckAnnotatedOwner(models.Model):
    _inherit = 'order_check.record'
    # Annotated assignment: same as `_order = ...`
    _order: str = 'owner_id desc'


class OrderCheckPlain:
    # Not a model: `_order` is a plain attribute, so no field, and a model name is a model
    _order = "name "
    _order = 'owner_id'
    _order = 'order_check.owner'


class OrderCheckLocal(models.Model):
    _inherit = 'order_check.record'

    def local_order(self):
        # Local variables, not the model's `_order`: no field, and a model name is a model
        _order = "name "
        _order = 'owner_id'
        _order = 'order_check.owner'


class OrderCheckModelName(models.Model):
    _inherit = 'order_check.record'
    # The model's `_order` only holds fields: a model name is not resolved as a model
    _order = 'order_check.owner'
