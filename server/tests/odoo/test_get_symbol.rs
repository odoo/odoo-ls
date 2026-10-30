// Test the hover feature by calling get_hover on various symbols in the test addons.

use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::odoo_version::OdooVersion;
use odoo_ls_server::utils::{PathSanitizer, ToFilePath};
use odoo_ls_server::Sy;
use odoo_ls_server::threads::SessionInfo;
use std::env;
use std::path::Path;

use crate::common::{self, Fixture};

pub fn test_hover_on_model_field_and_method(mut session: SessionInfo) {
    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let test_file = test_addons_path.join("module_1").join("models").join("base_test_models.py").sanitize();
    // Ensure the test file exists
    assert!(Path::new(&test_file).exists(), "Test file does not exist: {}", test_file);

    // Use Lazy value for partner and country class names
    let partner_class_name = common::PARTNER_CLASS_NAME(session.sync_odoo.version);
    let country_class_name = common::COUNTRY_CLASS_NAME(session.sync_odoo.version);
    // Get file symbol and file info
    let file_info = session.file_mgr().get_file_info(&test_file).unwrap();
    // Use get_file_info().symbol instead of get_file_symbol
    let Some(file_symbol) = SyncOdoo::get_symbol_of_opened_file(
        &mut session,
        Path::new(&test_file)
    ) else {
        panic!("Failed to get file symbol");
    };

    // Hover on the model class name "BaseTestModel"
    let hover_model = common::get_hover_markdown(&mut session, file_symbol, file_info, 3, 6).unwrap_or_default();
    assert!(
        hover_model.contains("BaseTestModel"),
        "Hover on model class should show model name"
    );

    // Hover on the field "test_int"
    let hover_field = common::get_hover_markdown(&mut session, file_symbol, file_info, 8, 8).unwrap_or_default();
    assert!(
        hover_field.contains("test_int"),
        "Hover on field should show field name"
    );
    // This is not possible unless we load this as an odoo instance not custom entry point
    assert!(
        hover_field.contains("Integer"),
        "Hover on field should show field type"
    );

    // Hover on related field "partner_company_phone_code"
    let hover_partner_id = common::get_hover_markdown(&mut session, file_symbol, file_info, 10, 63).unwrap_or_default();
    assert!(
        hover_partner_id.contains(&format!("partner_id: {}", partner_class_name)),
        "Hover on field_name in related field name should show field name and field type"
    );
    let hover_country_id = common::get_hover_markdown(&mut session, file_symbol, file_info, 10, 74).unwrap_or_default();
    assert!(
        hover_country_id.contains(&format!("country_id: {}", country_class_name)),
        "Hover on field_name in related field name should show field name and field type"
    );
    let hover_phone_code = common::get_hover_markdown(&mut session, file_symbol, file_info, 10, 86).unwrap_or_default();
    assert!(
        hover_phone_code.contains("phone_code: int"),
        "Hover on field_name in related field name should show field name and field type"
    );

    // Hover on field names in the `depends` kwarg of `fields.Char(depends=[...])`
    // (as opposed to the `@api.depends(...)` decorator, already covered above).
    let hover_partner_id_dep = common::get_hover_markdown(&mut session, file_symbol, file_info, 79, 122).unwrap_or_default();
    assert!(
        hover_partner_id_dep.contains(&format!("partner_id: {}", partner_class_name)),
        "Hover on field_name in depends kwarg should show field name and field type"
    );
    let hover_display_name_dep = common::get_hover_markdown(&mut session, file_symbol, file_info, 79, 134).unwrap_or_default();
    assert!(
        hover_display_name_dep.contains("display_name") && hover_display_name_dep.contains("Char"),
        "Hover on field_name in depends kwarg should show field name and field type, got: {:?}", hover_display_name_dep
    );
    let hover_name_dep = common::get_hover_markdown(&mut session, file_symbol, file_info, 79, 157).unwrap_or_default();
    assert!(
        hover_name_dep.contains("name: str"),
        "Hover on field_name in depends kwarg should show field name and field type"
    );

    // Hover on the method "get_test_int"
    let hover_method = common::get_hover_markdown(&mut session, file_symbol, file_info, 14, 8).unwrap_or_default();
    assert!(
         hover_method.contains("get_test_int"),
        "Hover on method should show method name"
    );

    assert!(
         hover_method.contains("(method) def get_test_int(self) -> int"),
        "Hover on `get_test_int` should show return type `int`"
    );

    // Hover on a reference to a constant (CONSTANT_1)
    let hover_const = common::get_hover_markdown(&mut session, file_symbol, file_info, 19, 23).unwrap_or_default();
    assert!(
        hover_const.contains("CONSTANT_1: int"),
        "Hover on constant should show constant name amd type int"
    );

    // Hover on onchange decorator
    let hover_onchange = common::get_hover_markdown(&mut session, file_symbol, file_info, 25, 22).unwrap_or_default();
    assert!(
        hover_onchange.contains("test_int: int"),
        "Hover on field_name in onchange should show field name and field type"
    );

    // Hover on depends decorator, on different sections
    let hover_partner_id = common::get_hover_markdown(&mut session, file_symbol, file_info, 29, 22).unwrap_or_default();
    assert!(
        hover_partner_id.contains(&format!("partner_id: {}", partner_class_name)),
        "Hover on field_name in depends should show field name and field type"
    );
    let hover_country_id = common::get_hover_markdown(&mut session, file_symbol, file_info, 29, 35).unwrap_or_default();
    assert!(
        hover_country_id.contains(&format!("country_id: {}", country_class_name)),
        "Hover on field_name in depends should show field name and field type"
    );
    let hover_code = common::get_hover_markdown(&mut session, file_symbol, file_info, 29, 43).unwrap_or_default();
    assert!(
        hover_code.contains("code: str"),
        "Hover on field_name in depends should show field name and field type"
    );

    //Hover on self.env with res.partner and test model name
    let hover_partner = common::get_hover_markdown(&mut session, file_symbol, file_info, 31, 24).unwrap_or_default();
    assert!(
        hover_partner.contains("Partner"),
        "Hover on self.env[\"res.partner\"] should show Partner model name"
    );
    let hover_test_class = common::get_hover_markdown(&mut session, file_symbol, file_info, 32, 24).unwrap_or_default();
    assert!(
        hover_test_class.contains("BaseTestModel"),
        "Hover on self.env[\"pygls.tests.base_test_model\"] should show Partner model name"
    );

    // Hover on domains, on different sections
    let hover_partner_id = common::get_hover_markdown(&mut session, file_symbol, file_info, 33, 25).unwrap_or_default();
    assert!(
        hover_partner_id.contains(&format!("partner_id: {}", partner_class_name)),
        "Hover on field_name in search domain should show field name and field type"
    );
    let hover_country_id = common::get_hover_markdown(&mut session, file_symbol, file_info, 33, 39).unwrap_or_default();
    assert!(
        hover_country_id.contains(&format!("country_id: {}", country_class_name)),
        "Hover on field_name in search domain should show field name and field type"
    );
    let hover_code = common::get_hover_markdown(&mut session, file_symbol, file_info, 33, 48).unwrap_or_default();
    assert!(
        hover_code.contains("code: str"),
        "Hover on field_name in search domain should show field name and field type"
    );

    // Hover on a variable assignment (baseInstance1)
    let hover_var = common::get_hover_markdown(&mut session, file_symbol, file_info, 43, 0).unwrap_or_default();
    assert!(
        hover_var.contains("BaseTestModel"),
        "Hover on variable should show type info"
    );

    // Hover on a method returning a variable that is assigned to a relational field
    // To check that the descriptor is correctly resolved
    let hover_var = common::get_hover_markdown(&mut session, file_symbol, file_info, 38, 10).unwrap_or_default();
    assert!(
        hover_var.contains("ResPartner"),
        "Hover on variable should show type info"
    );

}

pub fn test_hover_inverse_name_o2m(mut session: SessionInfo) {
    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let test_file = test_addons_path.join("module_1").join("models").join("diagnostics.py").sanitize();
    // Ensure the test file exists
    assert!(Path::new(&test_file).exists(), "Test file does not exist: {}", test_file);
    // Get file symbol and file info
    let file_info = session.file_mgr().get_file_info(&test_file).unwrap();
    // Use get_file_info().symbol instead of get_file_symbol
    let Some(file_symbol) = SyncOdoo::get_symbol_of_opened_file(
        &mut session,
        Path::new(&test_file)
    ) else {
        panic!("Failed to get file symbol");
    };
    let hover_var = common::get_hover_markdown(&mut session, file_symbol, file_info, 9, 73).unwrap_or_default();
    assert!(
        hover_var.contains("(variable) diagnostics_id: ModelWithDiagnostics"),
        "Hover on inverse o2m field should show correct type info"
    );

}

pub fn test_hover_on_namespace_and_module(mut session: SessionInfo) {
    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let test_file = test_addons_path.join("module_1").join("models").join("base_test_models.py").sanitize();
    // Ensure the test file exists
    assert!(Path::new(&test_file).exists(), "Test file does not exist: {}", test_file);
    // Get file symbol and file info
    let file_info = session.file_mgr().get_file_info(&test_file).unwrap();
    let Some(file_symbol) = SyncOdoo::get_symbol_of_opened_file(
        &mut session,
        Path::new(&test_file)
    ) else {
        panic!("Failed to get file symbol");
    };

    // Test hover on namespace: "odoo.addons" in line 2: from odoo.addons.module_1.constants import ...
    // Position: line 1 (0-indexed), character at "addons" (~10-16)
    let hover_namespace = common::get_hover_markdown(&mut session, file_symbol, file_info, 1, 12).unwrap_or_default();

    // Should show namespace symbol type
    assert!(
        hover_namespace.contains("(namespace)"),
        "Hover on namespace should show '(namespace)' type. Got: {}", hover_namespace
    );

    // Should show "addons" as the name
    assert!(
        hover_namespace.contains("addons"),
        "Hover on namespace should show namespace name. Got: {}", hover_namespace
    );

    // Should list directories instead of "See also" link
    assert!(
        hover_namespace.contains("directories:"),
        "Hover on namespace should list directories. Got: {}", hover_namespace
    );

    // Should NOT contain "See also:" link
    assert!(
        !hover_namespace.contains("See also:"),
        "Hover on namespace should NOT show 'See also' link. Got: {}", hover_namespace
    );

    // Test hover on Odoo module: "module_1" in line 2: from odoo.addons.module_1.constants import ...
    // Position: line 1 (0-indexed), character at "module_1" (~17-24)
    let hover_module = common::get_hover_markdown(&mut session, file_symbol, file_info, 1, 20).unwrap_or_default();

    // Should show package type, module name and "Module" inferred type
    assert!(
        hover_module.contains("(package) module_1: Module"),
        "Hover on Odoo module should show package type, module_1 as name and 'Module' inferred type. Got: {}", hover_module
    );

    // Module should show "See also" link
    assert!(
        hover_module.contains("See also:"),
        "Hover on Odoo module should show 'See also' link. Got: {}", hover_module
    );
}

pub fn test_definition(mut session: SessionInfo) {
    let odoo_path = env::var("COMMUNITY_PATH").unwrap();
    let odoo_path = Path::new(&odoo_path).sanitize();
    let odoo_path = odoo_path.as_str();

    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let module1_test_file = test_addons_path.join("module_1").join("models").join("base_test_models.py").sanitize();
    let module2_test_file = test_addons_path.join("module_2").join("models").join("base_test_models.py").sanitize();

    // Ensure the test file exists
    assert!(Path::new(&module1_test_file).exists(), "Test file does not exist: {}", module1_test_file);
    assert!(Path::new(&module2_test_file).exists(), "Test file does not exist: {}", module1_test_file);

    // Use Lazy value for partner and Country class names
    let partner_class_name = common::PARTNER_CLASS_NAME(session.sync_odoo.version);
    let country_class_name = common::COUNTRY_CLASS_NAME(session.sync_odoo.version);

    // Get file symbol and file info
    let m1_tf_file_info = session.file_mgr().get_file_info(&module1_test_file).unwrap();
    // Use get_file_info().symbol instead of get_file_symbol
    let Some(m1_tf_file_symbol) = SyncOdoo::get_symbol_of_opened_file(
        &mut session,
        Path::new(&module1_test_file)
    ) else {
        panic!("Failed to get file symbol");
    };

    let m2_tf_file_info = session.file_mgr().get_file_info(&module2_test_file).unwrap();
    // Use get_file_info().symbol instead of get_file_symbol
    let Some(m2_tf_file_symbol) = SyncOdoo::get_symbol_of_opened_file(
        &mut session,
        Path::new(&module2_test_file)
    ) else {
        panic!("Failed to get file symbol");
    };

    // Test definition for model class BaseTestModel compute something
    let compute_arg_locs = common::get_definition_locs(&mut session, m1_tf_file_symbol, m1_tf_file_info, 8, 50);
    assert_eq!(compute_arg_locs.len(), 1, "Expected 1 location for compute method '_compute_something'");
    assert_eq!(compute_arg_locs[0].target_uri.to_file_path().unwrap().sanitize(), module1_test_file, "Expected location to be in the same file");
    let sym_compute_something = session.st().get_symbol(m1_tf_file_symbol.into(), (&[], &["BaseTestModel", "_compute_something"]), u32::MAX);
    assert_eq!(sym_compute_something.len(), 1, "Expected 1 symbol for _compute_something");
    let range = session.st().header_range(sym_compute_something[0], Some(&session.file_mgr()[m1_tf_file_info])).unwrap();
    let range = FileMgr::text_range_to_range(&mut session, &module1_test_file, range);
    assert_eq!(range, compute_arg_locs[0].target_range, "Expected _compute_something to be at the same location as the compute argument");

    // Test definition for model class BaseTestModel compute something in module_2, first on the super call
    let compute_arg_locs = common::get_definition_locs(&mut session, m2_tf_file_symbol, m2_tf_file_info, 10, 36);
    assert_eq!(compute_arg_locs.len(), 1, "Expected 1 location for compute method '_compute_something'");
    assert_eq!(compute_arg_locs[0].target_uri.to_file_path().unwrap().sanitize(), module1_test_file, "Expected location to be in module_1 file");
    let range = session.st().header_range(sym_compute_something[0], Some(&session.file_mgr()[m1_tf_file_info])).unwrap();
    let range = FileMgr::text_range_to_range(&mut session, &module1_test_file, range);
    assert_eq!(range, compute_arg_locs[0].target_range, "Expected _compute_something to be at the same location as the compute argument");

    // Then on the compute keyword argument in module_2, it should point to both methods in module_1 and module_2
    let compute_kwarg_locs = common::get_definition_locs(&mut session, m2_tf_file_symbol, m2_tf_file_info, 6, 50);
    assert_eq!(compute_kwarg_locs.len(), 2, "Expected 2 locations for compute method '_compute_something'");
    assert!(compute_kwarg_locs.iter().any(|loc| loc.target_uri.to_file_path().unwrap().sanitize() == module1_test_file), "Expected one location to be in module_1 file");
    assert!(compute_kwarg_locs.iter().any(|loc| loc.target_uri.to_file_path().unwrap().sanitize() == module2_test_file), "Expected one location to be in module_2 file");
    let sym_compute_something_m2 = session.st().get_symbol(m2_tf_file_symbol.into(), (&[], &["BaseTestModel", "_compute_something"]), u32::MAX);
    assert_eq!(sym_compute_something_m2.len(), 1, "Expected 1 symbol for _compute_something in module_2");

    // Check that compute_kwarg_locs contains the range of the compute something syms from both files
    let range = session.st().header_range(sym_compute_something[0], Some(&session.file_mgr()[m1_tf_file_info])).unwrap();
    let range = FileMgr::text_range_to_range(&mut session, &module1_test_file, range);
    assert!(compute_kwarg_locs.iter().any(|loc| range == loc.target_range), "Expected _compute_something to be at the same location as the compute keyword argument in module_1");
    let range_m2 = session.st().header_range(sym_compute_something_m2[0], Some(&session.file_mgr()[m2_tf_file_info])).unwrap();
    let range_m2 = FileMgr::text_range_to_range(&mut session, &module2_test_file, range_m2);
    assert!(compute_kwarg_locs.iter().any(|loc| range_m2 == loc.target_range), "Expected _compute_something to be at the same location as the compute keyword argument in module_2");

    // group_expand, selection and the first positional argument of a Selection or a Reference name a method
    for (line, column, method) in [(85, 34, "_selection_state"), (85, 67, "_expand_states"), (86, 43, "_selection_state"), (97, 48, "_selection_state"), (98, 42, "_selection_state")] {
        let locs = common::get_definition_locs(&mut session, m1_tf_file_symbol, m1_tf_file_info, line, column);
        assert_eq!(locs.len(), 1, "Expected 1 location for method '{method}' at {line}:{column}");
        let sym = session.st().get_symbol(m1_tf_file_symbol.into(), (&[], &["DisplayNameRelatedModel", method]), u32::MAX);
        assert_eq!(sym.len(), 1, "Expected 1 symbol for {method}");
        let range = session.st().header_range(sym[0], Some(&session.file_mgr()[m1_tf_file_info])).unwrap();
        let range = FileMgr::text_range_to_range(&mut session, &module1_test_file, range);
        assert_eq!(range, locs[0].target_range, "Expected {method} to be at the location of the argument at {line}:{column}");
    }
    // The first positional argument of a Char is its label, not a method name
    let label_locs = common::get_definition_locs(&mut session, m1_tf_file_symbol, m1_tf_file_info, 87, 29);
    assert!(label_locs.is_empty(), "Expected no location for the label of a Char field, got: {:?}", label_locs);
    // A Char takes no `selection`: given by keyword, it is not a method name either
    let note_locs = common::get_definition_locs(&mut session, m1_tf_file_symbol, m1_tf_file_info, 88, 38);
    assert!(note_locs.is_empty(), "Expected no location for the `selection` of a Char field, got: {:?}", note_locs);

    // Now test go to def of `partner_id.country_id.phone_code` on each field.
    let partner_id_locs = common::get_definition_locs(&mut session, m1_tf_file_symbol, m1_tf_file_info, 33, 25);
    assert_eq!(partner_id_locs.len(), 1, "Expected 1 location for partner_id");
    assert_eq!(partner_id_locs[0].target_uri.to_file_path().unwrap().sanitize(), module1_test_file, "Expected location to be in the same file");
    let sym_partner_id = session.st().get_symbol(m1_tf_file_symbol.into(), (&[], &["BaseTestModel", "partner_id"]), u32::MAX);
    assert_eq!(sym_partner_id.len(), 1, "Expected 1 symbol for partner_id");
    let range = session.st().range(sym_partner_id[0]);
    assert_eq!(FileMgr::text_range_to_range(&mut session, &module1_test_file, range), partner_id_locs[0].target_range, "Expected partner_id to be at the same location as the field");

    let country_id_locs = common::get_definition_locs(&mut session, m1_tf_file_symbol, m1_tf_file_info, 10, 74);
    let country_id_field_sym = session.sync_odoo.get_symbol(odoo_path, (&["odoo", "addons", "base", "models", "res_partner"], &[partner_class_name, "country_id"]), u32::MAX);
    assert_eq!(country_id_field_sym.len(), 1, "Expected 1 location for country_id");
    let country_id_field_sym = country_id_field_sym[0];
    let country_id_file = session.st().path(session.st().get_file(country_id_field_sym).unwrap()).to_string();
    assert_eq!(country_id_locs[0].target_uri.to_file_path().unwrap().sanitize(), country_id_file);
    // check that one of the country_id_locs is the same as the country_id field symbol
    let range = session.st().range(country_id_field_sym);
    assert!(country_id_locs.iter().any(|loc| loc.target_range == FileMgr::text_range_to_range(&mut session, &country_id_file, range)), "Expected country_id to be at the same location as the field");

    // now the same for phone_code
    let phone_code_locs = common::get_definition_locs(&mut session, m1_tf_file_symbol, m1_tf_file_info, 10, 86);
    let phone_code_field_sym = session.sync_odoo.get_symbol(odoo_path, (&["odoo", "addons", "base", "models", "res_country"], &[country_class_name, "phone_code"]), u32::MAX);
    assert_eq!(phone_code_field_sym.len(), 1, "Expected 1 location for phone_code");
    let phone_code_field_sym = phone_code_field_sym[0];
    let phone_code_file = session.st().path(session.st().get_file(phone_code_field_sym).unwrap()).to_string();
    assert_eq!(phone_code_locs[0].target_uri.to_file_path().unwrap().sanitize(), phone_code_file);
    // check that one of the phone_code_locs is the same as the phone_code field
    let range = session.st().range(phone_code_field_sym);
    assert!(phone_code_locs.iter().any(|loc| loc.target_range == FileMgr::text_range_to_range(&mut session, &phone_code_file, range)), "Expected phone_code to be at the same location as the field");

    // Go to definition on `display_name` in `related="partner_id.display_name"` is a magic field:
    // it should skip the synthetic field and include `_compute_display_name` override(s) instead.
    let display_name_locs = common::get_definition_locs(&mut session, m1_tf_file_symbol, m1_tf_file_info, 77, 65);
    assert!(!display_name_locs.is_empty(), "Expected at least one location for display_name");
    let partner_class_sym = session.sync_odoo.get_symbol(odoo_path, (&["odoo", "addons", "base", "models", "res_partner"], &[partner_class_name]), u32::MAX);
    assert_eq!(partner_class_sym.len(), 1, "Expected 1 symbol for the Partner class");
    let partner_class_sym = partner_class_sym[0];
    let partner_class_file = session.st().path(session.st().get_file(partner_class_sym).unwrap()).to_string();
    let partner_class_text_range = session.st().range(partner_class_sym);
    let partner_class_range = FileMgr::text_range_to_range(&mut session, &partner_class_file, partner_class_text_range);
    assert!(
        !display_name_locs.iter().any(|loc| loc.target_uri.to_file_path().unwrap().sanitize() == partner_class_file && loc.target_range == partner_class_range),
        "Expected display_name to never point at the synthetic field's class-range location"
    );
    let compute_display_name_sym = session.sync_odoo.get_symbol(odoo_path, (&["odoo", "addons", "base", "models", "res_partner"], &[partner_class_name, "_compute_display_name"]), u32::MAX);
    assert_eq!(compute_display_name_sym.len(), 1, "Expected 1 location for _compute_display_name defined directly on res.partner");
    let compute_display_name_sym = compute_display_name_sym[0];
    let compute_display_name_file = session.st().path(session.st().get_file(compute_display_name_sym).unwrap()).to_string();
    let compute_display_name_file_info = session.file_mgr().get_file_info(&compute_display_name_file).unwrap();
    let range = session.st().header_range(compute_display_name_sym, Some(&session.file_mgr()[compute_display_name_file_info])).unwrap();
    let compute_display_name_range = FileMgr::text_range_to_range(&mut session, &compute_display_name_file, range);
    assert!(
        display_name_locs.iter().any(|loc| loc.target_uri.to_file_path().unwrap().sanitize() == compute_display_name_file && loc.target_range == compute_display_name_range),
        "Expected display_name to jump to _compute_display_name in res_partner.py"
    );

    // Go to definition on `create_uid` in `related="partner_id.create_uid"` is also a magic field,
    // but has no compute override: it should be filtered out entirely (no synthetic-field location).
    let create_uid_locs = common::get_definition_locs(&mut session, m1_tf_file_symbol, m1_tf_file_info, 78, 66);
    assert!(create_uid_locs.is_empty(), "Expected no location for the synthetic create_uid magic field, got {:?}", create_uid_locs.iter().map(|l| &l.target_uri).collect::<Vec<_>>());

    // The same magic-field redirect must also work through the `depends` kwarg of
    // `fields.Char(depends=["partner_id.disp", "partner_id.display_name", "partner_id.name"])`,
    // not just `related`.
    let depends_display_name_locs = common::get_definition_locs(&mut session, m1_tf_file_symbol, m1_tf_file_info, 79, 134);
    assert!(!depends_display_name_locs.is_empty(), "Expected at least one location for display_name via depends");
    assert!(
        !depends_display_name_locs.iter().any(|loc| loc.target_uri.to_file_path().unwrap().sanitize() == partner_class_file && loc.target_range == partner_class_range),
        "Expected depends' display_name to never point at the synthetic field's class-range location"
    );
    assert!(
        depends_display_name_locs.iter().any(|loc| loc.target_uri.to_file_path().unwrap().sanitize() == compute_display_name_file && loc.target_range == compute_display_name_range),
        "Expected depends' display_name to jump to _compute_display_name in res_partner.py"
    );

    // A plain (non-magic) field referenced through `depends` should resolve directly to its
    // own declaration, exactly like it already does through `related`.
    let depends_name_locs = common::get_definition_locs(&mut session, m1_tf_file_symbol, m1_tf_file_info, 79, 157);
    let partner_name_field_sym = session.sync_odoo.get_symbol(odoo_path, (&["odoo", "addons", "base", "models", "res_partner"], &[partner_class_name, "name"]), u32::MAX);
    assert_eq!(partner_name_field_sym.len(), 1, "Expected 1 location for res.partner's name field");
    let partner_name_field_sym = partner_name_field_sym[0];
    let partner_name_file = session.st().path(session.st().get_file(partner_name_field_sym).unwrap()).to_string();
    let partner_name_text_range = session.st().range(partner_name_field_sym);
    let partner_name_range = FileMgr::text_range_to_range(&mut session, &partner_name_file, partner_name_text_range);
    assert!(
        depends_name_locs.iter().any(|loc| loc.target_uri.to_file_path().unwrap().sanitize() == partner_name_file && loc.target_range == partner_name_range),
        "Expected depends' name segment to jump to res.partner's name field, got {:?}",
        depends_name_locs.iter().map(|l| (&l.target_uri, &l.target_range)).collect::<Vec<_>>()
    );

    // compute_sql names a method the same way compute does, but only from 19.1 on
    session.sync_odoo.version = OdooVersion::new(19, 1, 0);
    let compute_sql_locs = common::get_definition_locs(&mut session, m1_tf_file_symbol, m1_tf_file_info, 8, 80);
    assert_eq!(compute_sql_locs.len(), 1, "Expected 1 location for compute_sql method '_compute_something'");
    let range = session.st().header_range(sym_compute_something[0], Some(&session.file_mgr()[m1_tf_file_info])).unwrap();
    let range = FileMgr::text_range_to_range(&mut session, &module1_test_file, range);
    assert_eq!(range, compute_sql_locs[0].target_range, "Expected _compute_something to be at the same location as the compute_sql argument");
    session.sync_odoo.version = OdooVersion::new(19, 0, 0);
    let compute_sql_locs = common::get_definition_locs(&mut session, m1_tf_file_symbol, m1_tf_file_info, 8, 80);
    assert!(compute_sql_locs.is_empty(), "Expected no location for compute_sql before 19.1, got {:?}", compute_sql_locs.iter().map(|l| &l.target_uri).collect::<Vec<_>>());

    // init_storage names a method the same way, but only from 20.0 on
    let sym_init_column_kind = session.st().get_symbol(m1_tf_file_symbol.into(), (&[], &["DisplayNameRelatedModel", "_init_column_kind"]), u32::MAX);
    assert_eq!(sym_init_column_kind.len(), 1, "Expected 1 symbol for _init_column_kind");
    session.sync_odoo.version = OdooVersion::new(20, 0, 0);
    let init_storage_locs = common::get_definition_locs(&mut session, m1_tf_file_symbol, m1_tf_file_info, 86, 76);
    assert_eq!(init_storage_locs.len(), 1, "Expected 1 location for init_storage method '_init_column_kind'");
    let range = session.st().header_range(sym_init_column_kind[0], Some(&session.file_mgr()[m1_tf_file_info])).unwrap();
    let range = FileMgr::text_range_to_range(&mut session, &module1_test_file, range);
    assert_eq!(range, init_storage_locs[0].target_range, "Expected _init_column_kind to be at the same location as the init_storage argument");
    session.sync_odoo.version = OdooVersion::new(19, 4, 0);
    let init_storage_locs = common::get_definition_locs(&mut session, m1_tf_file_symbol, m1_tf_file_info, 86, 76);
    assert!(init_storage_locs.is_empty(), "Expected no location for init_storage before 20.0, got {:?}", init_storage_locs.iter().map(|l| &l.target_uri).collect::<Vec<_>>());
}

pub fn test_definition_csv(mut session: SessionInfo) {
    let odoo_path = env::var("COMMUNITY_PATH").unwrap();
    let odoo_path = Path::new(&odoo_path).sanitize();
    let odoo_path = odoo_path.as_str();

    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let module_csv_test_file = test_addons_path.join("module_csv").join("data").join("res.country.state.csv").sanitize();

    // Ensure the test file exists
    assert!(Path::new(&module_csv_test_file).exists(), "Test file does not exist: {}", module_csv_test_file);

    // Get file symbol and file info
    let mcsv_tf_file_info = session.file_mgr().get_file_info(&module_csv_test_file).unwrap();
    // Use get_file_info().symbol instead of get_file_symbol
    let Some(mcsv_tf_file_symbol) = SyncOdoo::get_symbol_of_opened_file(
        &mut session,
        Path::new(&module_csv_test_file)
    ) else {
        panic!("Failed to get file symbol");
    };

    // Test definition for country_id header
    let res_country_file = session.sync_odoo.get_symbol(odoo_path, (&["odoo", "addons", "base", "models", "res_country"], &[]), u32::MAX);
    assert!(res_country_file.len() == 1);
    let res_country_file = res_country_file[0];
    let path = session.st().file_path(res_country_file.as_source_file_key().unwrap()).to_string();
    let country_id_loc = common::get_definition_locs(&mut session, mcsv_tf_file_symbol, mcsv_tf_file_info, 0, 8);
    assert_eq!(country_id_loc.len(), 1, "Expected 1 location for header 'country_id_loc'");
    assert_eq!(country_id_loc[0].target_uri.to_file_path().unwrap().sanitize(), path, "Expected location to be in res_country.py file");
    let country_id_sym = session.st().get_symbol(res_country_file, (&[], &["ResCountryState", "country_id"]), u32::MAX);
    assert_eq!(country_id_sym.len(), 1, "Expected 1 symbol for country_id_sym");
    let range = session.st().range(country_id_sym[0]);
    assert_eq!(FileMgr::text_range_to_range(&mut session, &path, range), country_id_loc[0].target_range, "Expected country_id to be at the same location as the compute argument");

    // Test definition for code header (id part)
    let ir_model_file = session.sync_odoo.get_symbol(odoo_path, (&["odoo", "addons", "base", "models", "ir_model"], &[]), u32::MAX);
    assert!(ir_model_file.len() == 1);
    let ir_model_file = ir_model_file[0];
    let path = session.st().file_path(ir_model_file.as_source_file_key().unwrap()).to_string();
    let country_id_id_loc = common::get_definition_locs(&mut session, mcsv_tf_file_symbol, mcsv_tf_file_info, 0, 19);
    assert!(!country_id_id_loc.is_empty(), "Expected at least 1 location for header 'country_id_id_loc'");
    let mut found_base = false;
    for loc in country_id_id_loc.iter() {
        if loc.target_uri.to_file_path().unwrap().sanitize() == path {
            found_base = true;
            let base_sym = session.st().get_symbol(ir_model_file, (&[], &["Base"]), u32::MAX);
            assert_eq!(base_sym.len(), 1, "Expected 1 symbol for Base id field");
            let range = session.st().range(base_sym[0]);
            assert_eq!(FileMgr::text_range_to_range(&mut session, &path, range), loc.target_range, "Expected the location of Base class");
        }
    }
    assert!(found_base, "Expected to find a location for country_id:id that lead to Base (as id is magic field)");

    // Test definition for record state_au_1000
    let state_loc = common::get_definition_locs(&mut session, mcsv_tf_file_symbol, mcsv_tf_file_info, 1, 5);
    assert_eq!(state_loc.len(), 1, "Expected 1 location for record field 'state_au_1000'");
    assert_eq!(state_loc[0].target_uri.to_file_path().unwrap().sanitize(), module_csv_test_file, "Expected location to be in same file");
    assert_eq!(lsp_types::Range{start: lsp_types::Position { line: 1, character: 0 }, end: lsp_types::Position { line: 1, character: 13 }}, state_loc[0].target_range, "Expected code to be at the same location as the compute argument");

    // Test definition for base.au record field
    let base = session.sync_odoo.get_symbol(odoo_path, (&["odoo", "addons", "base"], &[]), u32::MAX);
    assert!(base.len() == 1);
    let base_module = base[0].unwrap_module_key();
    let base_path = session.st()[base_module].path.clone();
    let res_country_data_path = Path::new(&base_path).join("data").join("res_country_data.xml").sanitize();
    let res_country_file = session.st()[base_module].data_file_symbols().get(&res_country_data_path).cloned();
    assert!(res_country_file.is_some());
    let res_country_file = res_country_file.unwrap();
    let base_au = common::get_definition_locs(&mut session, mcsv_tf_file_symbol, mcsv_tf_file_info, 1, 22);
    assert!(!base_au.is_empty(), "Expected 1 location for record field 'base_au'");
    let path = session.st().file_path(res_country_file);
    assert_eq!(base_au[0].target_uri.to_file_path().unwrap().sanitize(), path, "Expected location to be at least in res_country_data.xml file");
    let xml_id_data = session.st()[base_module].xml_ids.get(&Sy!("au")).cloned();
    assert!(xml_id_data.is_some(), "Expected 1 symbol set for xml_id_data");
    let xml_id_vec: Vec<_> = xml_id_data.unwrap().iter_valid(session.st()).collect();
    assert!(xml_id_vec.len() == 1, "Expected 1 symbol for xml_id_data");
    let xml_id = xml_id_vec[0];
    let mut found_one = false;
    for definition in base_au.iter() {
        let file_symbol = session.st().get_file(xml_id.into()).unwrap();
        let path = session.st().file_path(file_symbol).to_string();
        if definition.target_uri.to_file_path().unwrap().sanitize() == path {
            let range = session.st().range(xml_id.into());
            let range = FileMgr::text_range_to_range(&mut session, &path, range);
            assert!(definition.target_range == range, "Expected base.au to be at the same location as the xml_id symbol");
            found_one = true;
        }
    }
    assert!(found_one);

    // A relational `/id` cell lists several ids, goto resolves the one under the cursor
    let bikes_csv = test_addons_path.join("module_for_diagnostics").join("data").join("bikes.bike.csv").sanitize();
    let wheels_csv = test_addons_path.join("module_for_diagnostics").join("data").join("bike_parts.wheel.csv").sanitize();
    let bikes_file_info = session.file_mgr().get_file_info(&bikes_csv).unwrap();
    let Some(bikes_file_symbol) = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&bikes_csv)) else {
        panic!("Failed to get file symbol");
    };
    // line 1 is bike_m2m_ok,Ok Bike,"bike_wheel_6,module_for_diagnostics.bike_wheel_6"
    for (character, id_start, id_end) in [(25, 21, 33), (40, 34, 69)] {
        let locs = common::get_definition_locs(&mut session, bikes_file_symbol, bikes_file_info, 1, character);
        assert!(!locs.is_empty(), "Expected a location for the xml id at character {character}");
        assert_eq!(locs[0].target_uri.to_file_path().unwrap().sanitize(), wheels_csv, "Expected the definition to be in bike_parts.wheel.csv");
        let origin = locs[0].origin_selection_range.expect("Expected the clicked xml id to be the origin range");
        assert_eq!((origin.start.line, origin.start.character, origin.end.character), (1, id_start, id_end), "Expected only the clicked xml id to be highlighted");
    }
}

pub fn test_model_subscription(mut session: SessionInfo) {
    // Setup: Get the symbol for BaseTestModel and verify its existence
    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let test_file = test_addons_path.join("module_1").join("models").join("base_test_models.py").sanitize();
    let Some(file_symbol) = SyncOdoo::get_symbol_of_opened_file(
        &mut session,
        Path::new(&test_file)
    ) else {
        panic!("Failed to get file symbol");
    };
    let file_info = session.file_mgr().get_file_info(&test_file).unwrap();
    let base_test_model_sym = session.st().get_symbol(file_symbol.into(), (&[], &["BaseTestModel"]), u32::MAX);
    assert_eq!(base_test_model_sym.len(), 1, "Expected 1 symbol for BaseTestModel");
    let resolved_syms = common::get_resolved_symbols_at_position(&mut session, file_symbol, file_info, 34, 10);
    assert!(
        resolved_syms.iter().any(|&sym| sym == base_test_model_sym[0]),
        "Resolving a subscript of a model should include the model symbol itself.
        Expected to find BaseTestModel symbol among resolved symbols of `partner = self.search([], limit=2)[-1:]`"
    )
}

/// Test that lambda parameters properly shadow outer-scope names.
/// `lambda_scope = lambda basic_var: basic_var` – `basic_var` in the lambda body
/// should resolve to the lambda parameter (untyped), NOT to the outer `basic_var = 42`
/// which has type `int`. This directly validates the lambda scoping added in the last commit.
pub fn test_lambda_parameter_scoping(mut session: SessionInfo) {
    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let test_file = test_addons_path.join("module_1").join("models").join("base_test_models.py").sanitize();
    assert!(Path::new(&test_file).exists(), "Test file does not exist: {}", test_file);

    let file_info = session.file_mgr().get_file_info(&test_file).unwrap();
    let Some(file_symbol) = SyncOdoo::get_symbol_of_opened_file(
        &mut session,
        Path::new(&test_file)
    ) else {
        panic!("Failed to get file symbol");
    };

    // Baseline: the outer `basic_var = 42` at line 52, col 0 should show type `int`.
    let outer_hover = common::get_hover_markdown(&mut session, file_symbol, file_info, 52, 0)
        .unwrap_or_default();
    assert!(
        outer_hover.contains("int"),
        "Outer basic_var should have type int, got: {outer_hover}"
    );

    // `lambda_scope = lambda basic_var: basic_var` is at line 65.
    // col 22 = start of the parameter `basic_var`
    // col 33 = start of `basic_var` in the lambda body
    //
    // The parameter shadows the outer variable: neither position should resolve
    // to the outer `basic_var: int`.
    let param_hover = common::get_hover_markdown(&mut session, file_symbol, file_info, 65, 22)
        .unwrap_or_default();
    assert!(
        param_hover.contains("basic_var"),
        "Hover on lambda parameter should show 'basic_var', got: {param_hover}"
    );
    assert!(
        !param_hover.contains("int"),
        "Lambda parameter 'basic_var' should NOT carry outer type 'int', got: {param_hover}"
    );

    let body_hover = common::get_hover_markdown(&mut session, file_symbol, file_info, 65, 33)
        .unwrap_or_default();
    assert!(
        body_hover.contains("basic_var"),
        "Hover on lambda body should show 'basic_var', got: {body_hover}"
    );
    assert!(
        !body_hover.contains("int"),
        "Lambda body 'basic_var' should resolve to the lambda parameter, not the outer int variable, got: {body_hover}"
    );
}

pub fn test_csv_quoted_commas(session: SessionInfo) {
    let module = session.sync_odoo.modules.get(&Sy!("module_csv"))
        .expect("module_csv not loaded")
        .upgrade(session.st())
        .unwrap();

    // Regression test: when a CSV row contains a comma inside a
    // quoted field, the record must still be registered. With quoting=false
    // (old bug) the interior comma caused a field-count error → record skipped.
    assert!(
        session.st()[module].xml_ids.contains_key("state_comma_1"),
        "state_comma_1 not found in xml_id_locations — CSV record with comma in quoted field was skipped"
    );
}

pub fn test_csv_ranges_unquoted_lf(mut session: SessionInfo) {
    // Test that field ranges are correctly computed for CSV files with unquoted fields and LF line endings
    // File content:
    // Line 0: id,country_id:id,name,code
    // Line 1: state_unquoted_1,base.au,Test State 1,TS1
    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let csv_file = test_addons_path.join("module_csv").join("data").join("country_unquoted_lf").join("res.country.state.csv").sanitize();

    assert!(Path::new(&csv_file).exists(), "Test file does not exist: {}", csv_file);

    let file_info = session.file_mgr().get_file_info(&csv_file).unwrap();
    let Some(file_symbol) = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&csv_file)) else {
        panic!("Failed to get file symbol");
    };

    // Test header: click on "country_id" part (position 8 in "country_id:id")
    // Header: id,country_id:id,name,code
    //         0         1         2
    //         0123456789012345678901234567
    // Field "country_id:id" spans bytes 3-16
    // When clicking on just "country_id" (before the colon), origin_selection_range should cover it
    let country_id_click = common::get_definition_locs(&mut session, file_symbol, file_info, 0, 8);
    assert!(!country_id_click.is_empty(), "Expected at least 1 location for country_id field");
    assert!(country_id_click[0].origin_selection_range.is_some(), "origin_selection_range should be set for header field");

    let origin_range = country_id_click[0].origin_selection_range.unwrap();
    assert_eq!(origin_range.start.line, 0, "Header should be on line 0");
    assert_eq!(origin_range.start.character as usize, 3, "country_id field should start at character 3");
    // For unquoted "country_id", it's 10 chars, so end should be at 3 + 10 + 1 = 14
    assert_eq!(origin_range.end.character as usize, 14, "country_id part should end at character 14");

    // Test header: click on "id" part (position 15 in "country_id:id")
    let id_part_click = common::get_definition_locs(&mut session, file_symbol, file_info, 0, 15);
    assert!(!id_part_click.is_empty(), "Expected at least 1 location for id part in header");
    assert!(id_part_click[0].origin_selection_range.is_some(), "origin_selection_range should be set for id part");

    let id_range = id_part_click[0].origin_selection_range.unwrap();
    assert_eq!(id_range.start.line, 0, "Header id part should be on line 0");
    // The "id" part after the colon should have its range at or after country_id end
    assert!(id_range.start.character >= origin_range.end.character, "id part range should be at or after country_id range end");

    // Test record: get_symbol on first record's id field
    // Line 1, char 5 should be in "state_unquoted_1" (positions 0-16)
    let record_id_locs = common::get_definition_locs(&mut session, file_symbol, file_info, 1, 5);
    assert_eq!(record_id_locs.len(), 1, "Expected 1 location for record id field");
    assert_eq!(record_id_locs[0].target_uri.to_file_path().unwrap().sanitize(), csv_file, "Expected location to be in same file");

    // Verify the target_range covers the entire id field (from start to comma)
    // In unquoted LF: "state_unquoted_1" is 16 characters (0-15)
    let target_range = record_id_locs[0].target_range;
    assert_eq!(target_range.start.line, 1, "Record should be on line 1");
    assert_eq!(target_range.start.character, 0, "Record id field should start at character 0");
    assert_eq!(target_range.end.character, 16, "Record id field 'state_unquoted_1' should end at character 16");

    // Test that we can find a record with xml_id
    let module = session.sync_odoo.modules.get(&Sy!("module_csv"))
        .expect("module_csv not loaded")
        .upgrade(session.st())
        .unwrap();
    assert!(
        session.st()[module].xml_ids.contains_key("state_unquoted_1"),
        "state_unquoted_1 not found in xml_id_locations"
    );
}

pub fn test_csv_ranges_quoted_lf(mut session: SessionInfo) {
    // Test that field ranges are correctly computed for CSV files with quoted fields and LF line endings
    // File content:
    // Line 0: "id","country_id:id","name","code"
    // Line 1: "state_quoted_1","base.au","Test State 1","TS1"
    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let csv_file = test_addons_path.join("module_csv").join("data").join("country_quoted_lf").join("res.country.state.csv").sanitize();

    assert!(Path::new(&csv_file).exists(), "Test file does not exist: {}", csv_file);

    let file_info = session.file_mgr().get_file_info(&csv_file).unwrap();
    let Some(file_symbol) = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&csv_file)) else {
        panic!("Failed to get file symbol");
    };

    // Test header: click on "country_id" part inside quoted field
    // Quoted header: "id","country_id:id","name","code"
    //               0         1         2
    //               0123456789012345678901234567890
    // The quoted field "country_id:id" spans 5-19 (with quotes at 5 and 19)
    // Position 8 is 'u' in "country_id"
    let country_id_click = common::get_definition_locs(&mut session, file_symbol, file_info, 0, 8);
    assert!(!country_id_click.is_empty(), "Expected at least 1 location for country_id in quoted header");
    assert!(country_id_click[0].origin_selection_range.is_some(), "origin_selection_range should be set");

    let origin_range = country_id_click[0].origin_selection_range.unwrap();
    assert_eq!(origin_range.start.line, 0, "Header should be on line 0");
    // For quoted "country_id:id", the range starts at the opening quote (position 5)
    // and spans to position 5 + 10 (country_id length) + 1 (quote) + 1 = 17
    assert_eq!(origin_range.start.character as usize, 5, "quoted country_id field should start at character 5 (opening quote)");
    assert_eq!(origin_range.end.character as usize, 17, "country_id part should end at character 17");

    // Test header: click on "id" part (position 17 in "country_id:id", the 'i' after colon)
    let id_part_click = common::get_definition_locs(&mut session, file_symbol, file_info, 0, 17);
    assert!(!id_part_click.is_empty(), "Expected at least 1 location for id part in quoted header");
    assert!(id_part_click[0].origin_selection_range.is_some(), "origin_selection_range should be set for id part");

    let id_range = id_part_click[0].origin_selection_range.unwrap();
    assert_eq!(id_range.start.line, 0, "Header id part should be on line 0");
    // The "id" part should be a separate range
    assert!(id_range.start.character >= origin_range.end.character, "id part range should not overlap with country_id");

    // Test record: get_symbol on first record's id field
    // Line 1: "state_quoted_1" - the entire field with quotes is 16 chars (positions 0-15)
    let record_id_locs = common::get_definition_locs(&mut session, file_symbol, file_info, 1, 5);
    assert_eq!(record_id_locs.len(), 1, "Expected 1 location for record id field");
    assert_eq!(record_id_locs[0].target_uri.to_file_path().unwrap().sanitize(), csv_file, "Expected location to be in same file");

    // Verify the target_range covers the entire quoted id field (including quotes)
    let target_range = record_id_locs[0].target_range;
    assert_eq!(target_range.start.line, 1, "Record should be on line 1");
    assert_eq!(target_range.start.character, 0, "Record id field should start at character 0");
    // "state_quoted_1" with quotes = 16 characters total
    assert_eq!(target_range.end.character, 16, "Quoted record id field should end at character 16");

    // Verify the module can find quoted records
    let module = session.sync_odoo.modules.get(&Sy!("module_csv"))
        .expect("module_csv not loaded")
        .upgrade(session.st())
        .unwrap();
    assert!(
        session.st()[module].xml_ids.contains_key("state_quoted_1"),
        "state_quoted_1 not found in xml_id_locations"
    );
}

pub fn test_csv_ranges_unquoted_crlf(mut session: SessionInfo) {
    // Test that field ranges are correctly computed for CSV files with unquoted fields and CRLF line endings
    // File content:
    // Line 0: id,country_id:id,name,code\r\n
    // Line 1: state_unquoted_crlf_1,base.au,Test State 1,TS1\r\n
    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let csv_file = test_addons_path.join("module_csv").join("data").join("country_unquoted_crlf").join("res.country.state.csv").sanitize();

    assert!(Path::new(&csv_file).exists(), "Test file does not exist: {}", csv_file);

    let file_info = session.file_mgr().get_file_info(&csv_file).unwrap();
    let Some(file_symbol) = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&csv_file)) else {
        panic!("Failed to get file symbol");
    };

    // Test header: click on "country_id" part (CRLF should be handled correctly)
    // Header format is same as LF: id,country_id:id,name,code (positions 0-26)
    // CRLF doesn't affect character positions, only affects how lines are split
    let country_id_click = common::get_definition_locs(&mut session, file_symbol, file_info, 0, 8);
    assert!(!country_id_click.is_empty(), "Expected at least 1 location for country_id field (CRLF)");
    assert!(country_id_click[0].origin_selection_range.is_some(), "origin_selection_range should be set");

    let origin_range = country_id_click[0].origin_selection_range.unwrap();
    assert_eq!(origin_range.start.line, 0, "Header should be on line 0");
    assert_eq!(origin_range.start.character as usize, 3, "country_id field should start at character 3");
    assert_eq!(origin_range.end.character as usize, 14, "country_id part should end at character 14");

    // Test header: click on "id" part (after the colon)
    let id_part_click = common::get_definition_locs(&mut session, file_symbol, file_info, 0, 15);
    assert!(!id_part_click.is_empty(), "Expected at least 1 location for id part in header (CRLF)");
    assert!(id_part_click[0].origin_selection_range.is_some(), "origin_selection_range should be set for id part");

    let id_range = id_part_click[0].origin_selection_range.unwrap();
    assert_eq!(id_range.start.line, 0, "Header id part should be on line 0");
    // The "id" part should be a separate range
    assert!(id_range.start.character >= origin_range.end.character, "id part range should not overlap with country_id");

    // Test record: get_symbol on first record's id field with CRLF line endings
    // Line 1, char 8 should be in "state_unquoted_crlf_1" (positions 0-20, the name is 21 chars)
    let record_id_locs = common::get_definition_locs(&mut session, file_symbol, file_info, 1, 8);
    assert_eq!(record_id_locs.len(), 1, "Expected 1 location for record id field (CRLF)");
    assert_eq!(record_id_locs[0].target_uri.to_file_path().unwrap().sanitize(), csv_file, "Expected location to be in same file");

    // Verify the target_range covers the entire id field, accounting for CRLF
    // "state_unquoted_crlf_1" is 21 characters (positions 0-20)
    let target_range = record_id_locs[0].target_range;
    assert_eq!(target_range.start.line, 1, "Record should be on line 1");
    assert_eq!(target_range.start.character, 0, "Record id field should start at character 0");
    assert_eq!(target_range.end.character, 21, "Record id field 'state_unquoted_crlf_1' should end at character 21");

    // Verify records are correctly parsed despite CRLF line endings
    let module = session.sync_odoo.modules.get(&Sy!("module_csv"))
        .expect("module_csv not loaded")
        .upgrade(session.st())
        .unwrap();
    assert!(
        session.st()[module].xml_ids.contains_key("state_unquoted_crlf_1"),
        "state_unquoted_crlf_1 not found in xml_id_locations — CRLF handling issue"
    );
}

pub fn test_csv_ranges_quoted_crlf(mut session: SessionInfo) {
    // Test that field ranges are correctly computed for CSV files with quoted fields and CRLF line endings
    // This is the most complex case: both quoting and CRLF line endings
    // File content:
    // Line 0: "id","country_id:id","name","code"\r\n
    // Line 1: "state_quoted_crlf_1","base.au","Test State 1","TS1"\r\n
    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let csv_file = test_addons_path.join("module_csv").join("data").join("country_quoted_crlf").join("res.country.state.csv").sanitize();

    assert!(Path::new(&csv_file).exists(), "Test file does not exist: {}", csv_file);

    let file_info = session.file_mgr().get_file_info(&csv_file).unwrap();
    let Some(file_symbol) = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&csv_file)) else {
        panic!("Failed to get file symbol");
    };

    // Test header: click on "country_id" part inside quoted field (with CRLF)
    // Quoted header: "id","country_id:id","name","code" (CRLF at end doesn't affect positions)
    //               0         1         2
    //               0123456789012345678901234567890
    // The quoted field "country_id:id" spans 5-19 (with quotes at 5 and 19)
    // Position 8 is 'u' in "country_id"
    let country_id_click = common::get_definition_locs(&mut session, file_symbol, file_info, 0, 8);
    assert!(!country_id_click.is_empty(), "Expected at least 1 location for country_id in quoted header (CRLF)");
    assert!(country_id_click[0].origin_selection_range.is_some(), "origin_selection_range should be set");

    let origin_range = country_id_click[0].origin_selection_range.unwrap();
    assert_eq!(origin_range.start.line, 0, "Header should be on line 0");
    assert_eq!(origin_range.start.character as usize, 5, "quoted country_id field should start at character 5 (opening quote)");
    assert_eq!(origin_range.end.character as usize, 17, "country_id part should end at character 17");

    // Test header: click on "id" part (position 17, the 'i' after colon, with CRLF)
    let id_part_click = common::get_definition_locs(&mut session, file_symbol, file_info, 0, 17);
    assert!(!id_part_click.is_empty(), "Expected at least 1 location for id part in quoted header (CRLF)");
    assert!(id_part_click[0].origin_selection_range.is_some(), "origin_selection_range should be set");

    let id_range = id_part_click[0].origin_selection_range.unwrap();
    assert_eq!(id_range.start.line, 0, "Header id part should be on line 0");
    // The "id" part should be a separate range
    assert!(id_range.start.character >= origin_range.end.character, "id part range should not overlap with country_id");

    // Test record: get_symbol on first record's id field
    // Line 1: "state_quoted_crlf_1" - the entire field with quotes is 21 chars (positions 0-20)
    let record_id_locs = common::get_definition_locs(&mut session, file_symbol, file_info, 1, 8);
    assert_eq!(record_id_locs.len(), 1, "Expected 1 location for record id field (CRLF + quoted)");
    assert_eq!(record_id_locs[0].target_uri.to_file_path().unwrap().sanitize(), csv_file, "Expected location to be in same file");

    // Verify the target_range covers the entire quoted id field with CRLF
    // ""state_quoted_crlf_1"" with quotes = 21 characters total
    let target_range = record_id_locs[0].target_range;
    assert_eq!(target_range.start.line, 1, "Record should be on line 1");
    assert_eq!(target_range.start.character, 0, "Record id field should start at character 0");
    assert_eq!(target_range.end.character, 21, "Quoted record id field should end at character 21");

    // Verify records are correctly parsed with both quoting and CRLF
    let module = session.sync_odoo.modules.get(&Sy!("module_csv"))
        .expect("module_csv not loaded")
        .upgrade(session.st())
        .unwrap();
    assert!(
        session.st()[module].xml_ids.contains_key("state_quoted_crlf_1"),
        "state_quoted_crlf_1 not found in xml_id_locations — CRLF + quoting handling issue"
    );
}
/// Test that hover over XML symbols (model name, record id, field name, ref) shows
/// associated XML record blocks, and that Python hover over model classes and fields
/// also shows linked XML record blocks when ir.model / ir.model.fields data exist.
pub fn test_xml_hover(mut session: SessionInfo) {
    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let xml_file_path = test_addons_path.join("module_1").join("records").join("test_records.xml").sanitize();
    let py_file_path = test_addons_path.join("module_1").join("models").join("base_test_models.py").sanitize();

    assert!(Path::new(&xml_file_path).exists(), "XML test file does not exist: {}", xml_file_path);
    assert!(Path::new(&py_file_path).exists(),  "Python test file does not exist: {}", py_file_path);

    // --- Obtain XML file symbol and file info ---
    // data_symbols are populated by load_data during create_init_session.
    let Some(xml_file_symbol) = SyncOdoo::get_symbol_of_opened_file(
        &mut session,
        Path::new(&xml_file_path),
    ) else {
        panic!("Failed to get XML file symbol for {}", xml_file_path);
    };
    let xml_file_info = session.file_mgr().get_file_info(&xml_file_path)
        .unwrap_or_else(|| panic!("XML file info not found in file manager for {}", xml_file_path));

    // --- Obtain Python file symbol and file info ---
    let py_file_info = session.file_mgr().get_file_info(&py_file_path).unwrap();
    let Some(py_file_symbol) = SyncOdoo::get_symbol_of_opened_file(
        &mut session,
        Path::new(&py_file_path),
    ) else {
        panic!("Failed to get Python file symbol");
    };

    // ==============================
    // XML HOVER TESTS
    // ==============================

    // 1. Hover on the `id` attribute value of `xml_test_model` (line 2, char 20).
    //    `    <record id="xml_test_model" model="ir.model">`
    //    The id attr hover should emit an XML_DATA item for that record itself.
    let hover_id_irmodel = common::get_hover_xml_markdown(
        &mut session, xml_file_symbol, xml_file_info, 2, 20,
    ).unwrap_or_else(|| panic!("XML hover on id attr of xml_test_model returned None"));
    assert!(
        hover_id_irmodel.contains("XML record"),
        "Hover on record id should show 'XML record'; got:\n{}", hover_id_irmodel
    );
    assert!(
        hover_id_irmodel.contains("xml_test_model"),
        "Hover on record id should show the xml-id; got:\n{}", hover_id_irmodel
    );
    assert!(
        hover_id_irmodel.contains("ir.model"),
        "Hover on ir.model record id should show model name 'ir.model'; got:\n{}", hover_id_irmodel
    );

    // 2. Hover on the `id` attribute value of `test_xml_test_record` (line 12, char 20).
    //    `    <record id="test_xml_test_record" model="pygls.tests.xml_test_model">`
    let hover_id_data = common::get_hover_xml_markdown(
        &mut session, xml_file_symbol, xml_file_info, 12, 20,
    ).unwrap_or_else(|| panic!("XML hover on id attr of test_xml_test_record returned None"));
    assert!(
        hover_id_data.contains("XML record"),
        "Hover on data record id should show 'XML record'; got:\n{}", hover_id_data
    );
    assert!(
        hover_id_data.contains("test_xml_test_record"),
        "Hover on data record id should show the xml-id; got:\n{}", hover_id_data
    );
    assert!(
        hover_id_data.contains("pygls.tests.xml_test_model"),
        "Hover on data record id should show the model name; got:\n{}", hover_id_data
    );

    // 3. Hover on the `model` attribute value of `test_xml_test_record` (line 12, char 48).
    //    `    <record id="test_xml_test_record" model="pygls.tests.xml_test_model">`
    //    pygls.tests.xml_test_model exists only in XML (no Python class), so expected:
    //    ir.model XML record block only.
    let hover_model_attr = common::get_hover_xml_markdown(
        &mut session, xml_file_symbol, xml_file_info, 12, 48,
    ).unwrap_or_else(|| panic!("XML hover on model attr returned None"));
    assert!(
        hover_model_attr.contains("XML record"),
        "Hover on model attr should show an XML record (ir.model) block; got:\n{}", hover_model_attr
    );
    assert!(
        hover_model_attr.contains("xml_test_model"),
        "Hover on model attr should reference the ir.model xml-id; got:\n{}", hover_model_attr
    );

    // 4. Hover on the `name` attribute value of the `partner_id` field (line 13, char 22).
    //    `        <field name="partner_id"/>`
    //    Expected: ir.model.fields XML record block.
    let hover_field_name = common::get_hover_xml_markdown(
        &mut session, xml_file_symbol, xml_file_info, 13, 22,
    ).unwrap_or_else(|| panic!("XML hover on field name attr returned None"));
    assert!(
        hover_field_name.contains("partner_id"),
        "Hover on field name attr should show field name; got:\n{}", hover_field_name
    );
    assert!(
        hover_field_name.contains("XML record"),
        "Hover on field name attr should show an XML record (ir.model.fields) block; got:\n{}", hover_field_name
    );
    assert!(
        hover_field_name.contains("field_xml_test_model_partner_id"),
        "Hover on field name attr should reference the ir.model.fields xml-id; got:\n{}", hover_field_name
    );

    // ==============================
    // PYTHON HOVER TESTS
    // ==============================

    // 5. Hover on `self.env["pygls.tests.xml_test_model"]` (line 36, char 24).
    //    `        self.env["pygls.tests.xml_test_model"]`
    //    pygls.tests.xml_test_model is an XML-only model (no Python class).
    //    Expected: ir.model XML record block (xml_test_model).
    let hover_py_model_str = common::get_hover_markdown(
        &mut session, py_file_symbol, py_file_info, 36, 24,
    ).unwrap_or_else(|| panic!("Python hover on model name string returned None"));
    assert!(
        hover_py_model_str.contains("XML record"),
        "Python hover on XML-only model string should show ir.model record block; got:\n{}", hover_py_model_str
    );
    assert!(
        hover_py_model_str.contains("test_records.xml"),
        "Python hover on XML-only model string should reference the ir.model xml-id; got:\n{}", hover_py_model_str
    );

    // 6. Hover on `self.env.ref("module_1.xml_test_model")` (line 35, char 33).
    //    `        self.env.ref("module_1.xml_test_model")`
    //    Expected: the xml_test_model XML record block.
    let hover_py_ref_str = common::get_hover_markdown(
        &mut session, py_file_symbol, py_file_info, 35, 33,
    ).unwrap_or_else(|| panic!("Python hover on xml_id ref string returned None"));
    assert!(
        hover_py_ref_str.contains("XML record"),
        "Python hover on xml_id ref string should show the XML record block; got:\n{}", hover_py_ref_str
    );
    assert!(
        hover_py_ref_str.contains("xml_test_model"),
        "Python hover on xml_id ref string should reference the xml-id; got:\n{}", hover_py_ref_str
    );
}

/// Test go-to-definition for XML model name and ref attributes, and from Python model name strings.
pub fn test_xml_definition(mut session: SessionInfo) {
    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let xml_file_path = test_addons_path.join("module_1").join("records").join("test_records.xml").sanitize();
    let py_file_path  = test_addons_path.join("module_1").join("models").join("base_test_models.py").sanitize();

    assert!(Path::new(&xml_file_path).exists(), "XML file missing: {}", xml_file_path);
    assert!(Path::new(&py_file_path).exists(),  "Python file missing: {}", py_file_path);

    let Some(xml_file_symbol) = SyncOdoo::get_symbol_of_opened_file(
        &mut session, Path::new(&xml_file_path),
    ) else {
        panic!("Failed to get XML file symbol for {}", xml_file_path);
    };
    let xml_file_info = session.file_mgr().get_file_info(&xml_file_path)
        .unwrap_or_else(|| panic!("XML file info not found: {}", xml_file_path));

    let py_file_info = session.file_mgr().get_file_info(&py_file_path).unwrap();
    let Some(py_file_symbol) = SyncOdoo::get_symbol_of_opened_file(
        &mut session, Path::new(&py_file_path),
    ) else {
        panic!("Failed to get Python file symbol");
    };

    // ============================================================
    // 1. XML -> GoToDef on `model="pygls.tests.xml_test_model"`
    //    (line 12, char 48 inside the model attr value)
    //    pygls.tests.xml_test_model has no Python class, so expected:
    //    only the ir.model XML record (xml_test_model) in test_records.xml.
    // ============================================================
    let xml_model_attr_locs = common::get_definition_locs(
        &mut session, xml_file_symbol, xml_file_info, 12, 48,
    );
    assert!(!xml_model_attr_locs.is_empty(),
        "XML model attr: GoToDef should return at least one location");
    assert!(
        xml_model_attr_locs.iter().any(|loc|
            loc.target_uri.to_file_path().unwrap().sanitize() == xml_file_path
        ),
        "XML model attr: one location should be the ir.model record in test_records.xml; got: {:?}",
        xml_model_attr_locs
    );

    // ============================================================
    // 2. XML -> GoToDef on `ref="model_base_test_model"`
    //    (line 8, char 40 inside the ref attr value)
    // Expected: exactly the model_base_test_model record inside test_records.xml.
    // ============================================================
    let xml_ref_locs = common::get_definition_locs(
        &mut session, xml_file_symbol, xml_file_info, 8, 40,
    );
    assert_eq!(xml_ref_locs.len(), 1,
        "XML ref attr: GoToDef should return exactly one location (the record in the XML file); got: {:?}",
        xml_ref_locs
    );
    assert_eq!(
        xml_ref_locs[0].target_uri.to_file_path().unwrap().sanitize(), xml_file_path,
        "XML ref attr: GoToDef should point into test_records.xml"
    );

    // ============================================================
    // 3. Python -> GoToDef on `"pygls.tests.xml_test_model"`
    //    (line 35, char 24 inside the string in self.env["..."])
    //    pygls.tests.xml_test_model is an XML-only model — no Python class.
    //    Expected: the ir.model XML record (xml_test_model) in test_records.xml.
    // ============================================================
    let py_model_locs = common::get_definition_locs(
        &mut session, py_file_symbol, py_file_info, 35, 24,
    );
    assert!(!py_model_locs.is_empty(),
        "Python model string: GoToDef should return at least one location");
    assert!(
        py_model_locs.iter().any(|loc|
            loc.target_uri.to_file_path().unwrap().sanitize() == xml_file_path
        ),
        "Python model string: one location should be the ir.model record in test_records.xml; got: {:?}",
        py_model_locs
    );

    // ============================================================
    // 4. Python -> GoToDef on `"module_1.xml_test_model"` (xml_id ref)
    //    base_test_models.py line 36; char 35  (0-indexed):
    //    `        self.env.ref("module_1.xml_test_model")`
    // Expected: the xml_test_model XML record in test_records.xml.
    // ============================================================
    let py_ref_locs = common::get_definition_locs(
        &mut session, py_file_symbol, py_file_info, 36, 35,
    );
    assert!(!py_ref_locs.is_empty(),
        "Python xml_id ref string: GoToDef should return at least one location");
    assert!(
        py_ref_locs.iter().any(|loc|
            loc.target_uri.to_file_path().unwrap().sanitize() == xml_file_path
        ),
        "Python xml_id ref string: one location should be the xml_test_model record in test_records.xml; got: {:?}",
        py_ref_locs
    );
}

/// AST strings and identifiers hold decoded values (implicit concatenation joined, quotes and
/// prefixes stripped, names NFKC-normalized) while their ranges point into the source: hover and
/// definition must map between the two, never mix them. Panics are caught per case, so that one
/// run reports every failing case.
#[test]
fn test_decoded_values_vs_source_offsets() {
    let (mut odoo, config) = common::setup_server(true);
    let models_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons")
        .join("module_semantic_tokens").join("models");
    let mut session = common::create_init_session(&mut odoo, config);
    let main = Fixture::open(&mut session, &models_path.join("sem_tokens_main.py").sanitize());
    let non_ascii = Fixture::open(&mut session, &models_path.join("sem_tokens_non_ascii.py").sanitize());
    let mut failures = vec![];

    // Field paths, compared to the single literal `related='other_id.other_name'`. Cursor on the
    // last char of the segment: near the start of a part, a shifted segment can still contain it.
    let last_char = "other_name".len() - 1;
    let control = main.position(main.find_line("mirrored = "), "other_name", last_char);
    let control_hover = main.hover(&mut session, control);
    let control_targets = main.definition(&mut session, control);
    assert!(control_hover.contains("other_name"), "Control hover should show `other_name`, got: {:?}", control_hover);
    assert!(!control_targets.is_empty(), "Control definition should find `other_name`");
    for (case, anchor) in [("concat inline", "concat_inline = "), ("concat multiline", "'.other_name'))"), ("triple quoted", "triple_quoted = ")] {
        catch(&mut failures, case, || {
            let position = main.position(main.find_line(anchor), "other_name", last_char);
            same_as_control(&mut session, &main, position, &control_hover, &control_targets)
        });
    }

    // Comment between concatenated parts: it holds no field, and the segment wrongly laid out
    // over it ends inside an `é`.
    catch(&mut failures, "definition on a comment between concatenated parts", || {
        let targets = non_ascii.definition(&mut session, non_ascii.position(non_ascii.find_line("concat_commented = "), "#", 0));
        if targets.is_empty() { vec![] } else { vec![format!("expected no definition, got: {:?}", targets)] }
    });

    // NFKC-normalized import names (`ｏｓ` is `os`), compared to the cursor on their first char
    for (case, anchor) in [("import name", "import ｏｓ"), ("from-import module", "from ｏｓ import")] {
        catch(&mut failures, case, || {
            let line = non_ascii.find_line(anchor);
            let first_char = non_ascii.position(line, "ｏｓ", 0);
            let control_hover = non_ascii.hover(&mut session, first_char);
            let control_targets = non_ascii.definition(&mut session, first_char);
            if control_hover.is_empty() || control_targets.is_empty() {
                return vec![format!("control on the first char should resolve `os`, got hover {:?} and definition {:?}", control_hover, control_targets)];
            }
            let second_char = non_ascii.position(line, "ｏｓ", 1);
            same_as_control(&mut session, &non_ascii, second_char, &control_hover, &control_targets)
        });
    }

    assert!(failures.is_empty(), "Decoded values vs source offsets:\n{}", failures.join("\n"));
}

/// Hover and definition on each field of `_order = 'owner_id desc, name, id,'` lead where `self.<field>` does.
/// A direction gets nothing.
pub fn test_model_order_fields(mut session: SessionInfo) {
    let test_file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("data")
        .join("addons")
        .join("module_for_diagnostics")
        .join("models")
        .join("model_order.py")
        .sanitize();
    let order = Fixture::open(&mut session, &test_file);
    let mut failures = vec![];

    let fields = order.find_line("_order = 'owner_id desc, name, id,'");
    let split = order.find_line("_order = 'owner_' 'id'");
    let with_property = order.find_line("_order = 'owner_record.id desc, name'");
    let comodel_property = order.find_line("_order = 'owner_id.owner_name'");
    let annotated = order.find_line("_order: str = 'owner_id desc'");
    let name_control = order.find_line("_ = self.name");
    let owner_control = order.find_line("_ = self.owner_id");
    let record_field = order.find_line("owner_record = fields.Many2one(");
    let path_control = order.find_line("related='owner_id.owner_name'");

    // (case, `self.<field>` as control, position in `_order`)
    let cases = [
        ("owner_id", order.position(owner_control, "owner_id", 0), order.position(fields, "owner_id", 7)),
        ("name", order.position(name_control, "name", 0), order.position(fields, "name", 3)),
        // A field split between the parts of `'owner_' 'id'` is found from either part
        ("split field, first part", order.position(owner_control, "owner_id", 0), order.position(split, "'owner_'", 1)),
        ("split field, second part", order.position(owner_control, "owner_id", 0), order.position(split, "'id'", 1)),
        // `.id` is a property of `owner_record`: the `id` field, like a plain `id`
        ("field with a property", order.position(record_field, "owner_record", 0), order.position(with_property, "owner_record", 3)),
        ("property", order.position(fields, ", id", 2), order.position(with_property, ".id", 1)),
        // Every model has the same `id`, but only the comodel has `owner_name`
        ("property of the comodel", order.position(path_control, "owner_name", 0), order.position(comodel_property, "owner_name", 0)),
        ("annotated assignment", order.position(owner_control, "owner_id", 0), order.position(annotated, "owner_id", 0)),
    ];
    for (case, control, position) in cases {
        catch(&mut failures, case, || {
            let mut problems = vec![];
            let control_targets = order.definition(&mut session, control);
            let targets = order.definition(&mut session, position);
            if control_targets.is_empty() || targets != control_targets {
                problems.push(format!(
                    "definition should be {:?}, got: {:?}",
                    control_targets, targets
                ));
            }
            if order.hover(&mut session, position).is_empty() {
                problems.push("expected a hover".to_string());
            }
            problems
        });
    }
    // A direction, and a field outside a model's `_order`: in a plain class attribute or a local variable
    for (case, line, needle) in [
        ("direction", fields, "desc"),
        ("plain class", order.find_line_in("OrderCheckPlain", "_order = 'owner_id'"), "owner_id"),
        ("method local", order.find_line_in("OrderCheckLocal", "_order = 'owner_id'"), "owner_id"),
    ] {
        catch(&mut failures, case, || {
            let targets = order.definition(&mut session, order.position(line, needle, 0));
            if targets.is_empty() {
                vec![]
            } else {
                vec![format!("expected no definition, got: {:?}", targets)]
            }
        });
    }
    // A model name in `_order` resolves to the model, as in any string (`self.env['order_check.owner']` as
    // control), except in a model's `_order`
    let model_name = "_order = 'order_check.owner'";
    let control_line = order.find_line("_ = self.env['order_check.owner']");
    let control_targets = order.definition(&mut session, order.position(control_line, "order_check.owner", 0));
    for (case, class) in [
        ("model name, plain class", "OrderCheckPlain"),
        ("model name, method local", "OrderCheckLocal"),
    ] {
        catch(&mut failures, case, || {
            let line = order.find_line_in(class, model_name);
            let targets = order.definition(&mut session, order.position(line, "order_check.owner", 0));
            if !control_targets.is_empty() && targets == control_targets {
                vec![]
            } else {
                vec![format!(
                    "definition should be {:?}, got: {:?}",
                    control_targets, targets
                )]
            }
        });
    }
    // A model name in a model's `_order`, or in the order of a search method, is a plain string, like the
    // direction `desc`
    let desc = order.position(fields, "desc", 0);
    let desc_hover = order.hover(&mut session, desc);
    let desc_targets = order.definition(&mut session, desc);
    catch(&mut failures, "model name, model's `_order`", || {
        let line = order.find_line_in("OrderCheckModelName", model_name);
        same_as_control(&mut session, &order, order.position(line, "order_check.owner", 0), &desc_hover, &desc_targets)
    });
    let main = Fixture::open(
        &mut session,
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("data")
            .join("addons")
            .join("module_semantic_tokens")
            .join("models")
            .join("sem_tokens_main.py")
            .sanitize(),
    );
    for (case, anchor) in [
        ("model name, search order", "self.search([], order='sem.tokens.other')"),
        ("model name, overridden search order", "self._search([], order='sem.tokens.other')"),
    ] {
        catch(&mut failures, case, || {
            let line = main.find_line_in("SemTokensSearchOrderModelName", anchor);
            same_as_control(&mut session, &main, main.position(line, "sem.tokens.other", 0), &desc_hover, &desc_targets)
        });
    }

    assert!(
        failures.is_empty(),
        "`_order` fields:\n{}",
        failures.join("\n")
    );
}

/// Hover on strings that name a model, an XML record or a module, by their context or by name.
pub fn test_hover_on_name_strings(mut session: SessionInfo) {
    let addon = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("data")
        .join("addons")
        .join("module_semantic_tokens");
    let main = Fixture::open(&mut session, &addon.join("models").join("sem_tokens_main.py").sanitize());
    let manifest = Fixture::open(&mut session, &addon.join("__manifest__.py").sanitize());
    let lookup = Fixture::open(&mut session, &addon.join("models").join("sem_tokens_name_lookup.py").sanitize());
    let mut failures = vec![];
    let model_hover = "Model in module_semantic_tokens: SemTokensOther  \n***  \ninherited in module_semantic_tokens  \\\n";
    let str_hover = "```python  \\\n(class) str  \n```";
    // (case, file, anchor of the line, string, its whole hover)
    let cases = [
        ("comodel", &main, "other_id = fields.Many2one('sem.tokens.other')", "sem.tokens.other", model_hover),
        ("comodel not in the dependencies", &main, "hidden_id = fields.Many2one(", "module_2.custom_model", str_hover),
        ("model name", &main, "_ = self.env['sem.tokens.other']", "sem.tokens.other", model_hover),
        ("XML id", &main, "sem_token_record')", "sem_token_record",
            "```\n(XML record) module_semantic_tokens.sem_token_record\nmodel: sem.tokens.other\nfile: sem_tokens_records.xml\n```"),
        ("module in a manifest", &manifest, "'depends': ['module_1']", "module_1", "Module: module_1  \n***  \nDependencies:  \n- base"),
        ("own name in a manifest", &manifest, "'name': 'Module for Semantic Tokens'", "Module for",
            "Module: module_semantic_tokens  \n***  \nDependencies:  \n- base  \n- module_1"),
        ("other string in a manifest", &manifest, "'license': 'LGPL-3'", "LGPL-3", str_hover),
        ("unknown XML id", &main, "no_such_record')", "no_such_record", str_hover),
        ("XML id of a menu item", &main, "sem_token_menu')", "sem_token_menu", str_hover),
        ("model name as a domain value", &lookup, "[('name', '=', 'sem.tokens.other')]", "sem.tokens.other", model_hover),
        ("model name as a related field path", &lookup, "related='sem.tokens.other'", "sem.tokens.other", str_hover),
        ("model name as a compute method", &lookup, "compute='sem.tokens.other'", "sem.tokens.other", str_hover),
        ("model name in `api.depends`", &lookup, "@api.depends('sem.tokens.other')", "sem.tokens.other", str_hover),
    ];
    for (case, fixture, anchor, string, expected) in cases {
        catch(&mut failures, case, || {
            let hover = fixture.hover(&mut session, fixture.position(fixture.find_line(anchor), string, 0));
            if hover == expected {
                vec![]
            } else {
                vec![format!("expected hover {expected:?}, got: {hover:?}")]
            }
        });
    }
    assert!(failures.is_empty(), "hover on name strings:\n{}", failures.join("\n"));
}

/// Hover and definition at `position` must match the control's.
fn same_as_control(session: &mut SessionInfo, fixture: &Fixture, position: (u32, u32), control_hover: &str, control_targets: &[(lsp_types::Uri, lsp_types::Range)]) -> Vec<String> {
    let mut problems = vec![];
    let hover = fixture.hover(session, position);
    if hover != control_hover {
        problems.push(format!("hover differs from control, got: {:?}", hover));
    }
    let targets = fixture.definition(session, position);
    if targets != control_targets {
        problems.push(format!("definition differs from control, got: {:?}", targets));
    }
    problems
}

/// Run one case, turning its problems and its panic, if any, into failures.
fn catch(failures: &mut Vec<String>, case: &str, check: impl FnOnce() -> Vec<String>) {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(check)) {
        Ok(problems) => failures.extend(problems.into_iter().map(|problem| format!("{case}: {problem}"))),
        Err(panic) => {
            let message = panic.downcast_ref::<String>().cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|message| message.to_string()))
                .unwrap_or_default();
            failures.push(format!("{case}: panicked: {message}"));
        }
    }
}
