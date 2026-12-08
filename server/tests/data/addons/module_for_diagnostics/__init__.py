from . import models

from odoo.models import Model


class InitModuleUnknownModels(Model):
    _name = 'init.module.unknown.models'

    def use_unknown_model(self):
        return self.env['init.unknown.env'] # OLS03002
