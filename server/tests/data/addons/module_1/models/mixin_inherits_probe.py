from odoo import fields, models


class InheritsDeepProbe(models.Model):
    _name = "module_1.inherits_deep_probe"
    _description = "Inherits Deep Probe"

    deep_value = fields.Integer()


class InheritsTargetProbe(models.Model):
    _name = "module_1.inherits_target_probe"
    _description = "Inherits Target Probe"
    _inherits = {"module_1.inherits_deep_probe": "deep_id"}

    target_value = fields.Integer()
    deep_id = fields.Many2one("module_1.inherits_deep_probe")

    def target_method(self):
        return self.deep_value


class InheritsMixinProbe(models.AbstractModel):
    _name = "module_1.inherits_mixin_probe"
    _description = "Inherits Mixin Probe"
    _inherits = {"module_1.inherits_target_probe": "target_id"}

    target_id = fields.Many2one("module_1.inherits_target_probe")


class InheritsConcreteProbe(models.Model):
    _name = "module_1.inherits_concrete_probe"
    _inherit = ["module_1.inherits_mixin_probe"]
    _description = "Inherits Concrete Probe"

    def use_target_value(self):
        self.target_value = 1
        return self.target_value

    def use_deep_value(self):
        return self.deep_value

    def use_target_method(self):
        return self.target_method


# the mixin gives `inherits_target_probe` through `_inherits` before `_inherit` gives it directly:
# it must still be fully inherited, methods included
class InheritsThenInheritProbe(models.Model):
    _name = "module_1.inherits_then_inherit_probe"
    _inherit = ["module_1.inherits_mixin_probe", "module_1.inherits_target_probe"]
    _description = "Inherits Then Inherit Probe"

    def use_inherited_target_method(self):
        return self.target_method


class SharedPythonBase:
    def shared_method(self):
        return True


class SharedBaseTargetProbe(SharedPythonBase, models.Model):
    _name = "module_1.shared_base_target_probe"
    _description = "Shared Base Target Probe"


class SharedBaseDelegateProbe(models.Model, SharedPythonBase):
    _name = "module_1.shared_base_delegate_probe"
    _description = "Shared Base Delegate Probe"
    _inherits = {"module_1.shared_base_target_probe": "target_id"}

    target_id = fields.Many2one("module_1.shared_base_target_probe")
    computed = fields.Boolean(compute="shared_method")

    def use_shared_method(self):
        return self.shared_method()
