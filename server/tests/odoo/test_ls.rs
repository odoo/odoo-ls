

use std::path::Path;
use std::{env, fs};
use lsp_types::TextDocumentContentChangeEvent;
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::{Odoo, SyncOdoo};
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

use crate::common;

#[test]
fn test_structure() {
    /* First, let's launch the server. It will setup a SyncOdoo struct, with a SyncChannel, that we can use to get the messages that the client would receive. */
    let (mut odoo, config) = common::setup_server(true);
    let _ = common::create_init_session(&mut odoo, config);
    let st = &odoo.symbol_table;

    let odoo_path = env::var("COMMUNITY_PATH").unwrap();
    let odoo_path = Path::new(&odoo_path).sanitize();
    let odoo_path = odoo_path.as_str();
    assert!(!odoo.get_symbol(odoo_path, (&["odoo"], &[]), u32::MAX).is_empty());
    assert!(!odoo.get_symbol(odoo_path, (&["odoo", "addons"], &[]), u32::MAX).is_empty());
    assert!(!odoo.get_symbol(odoo_path, (&["odoo", "addons", "module_1"], &[]), u32::MAX).is_empty());
    assert!(!odoo.get_symbol(odoo_path, (&["odoo", "addons", "module_2"], &[]), u32::MAX).is_empty());
    assert!(odoo.get_symbol(odoo_path, (&["odoo", "addons", "not_a_module"], &[]), u32::MAX).is_empty());

    assert!(odoo.get_symbol(odoo_path, (&["odoo", "addons", "module_1", "not_loaded"], &[]), u32::MAX).is_empty());
    assert!(odoo.get_symbol(odoo_path, (&["odoo", "addons", "module_1", "not_loaded", "not_loaded_file"], &[]), u32::MAX).is_empty());
    assert!(odoo.get_symbol(odoo_path, (&["odoo", "addons", "module_1", "not_loaded", "not_loaded_file"], &["NotLoadedClass"]), u32::MAX).is_empty());
    assert!(odoo.get_symbol(odoo_path, (&["odoo", "addons", "module_1", "not_loaded", "not_loaded_file"], &["NotLoadedFunc"]), u32::MAX).is_empty());

    let models = odoo.get_symbol(odoo_path, (&["odoo", "addons", "module_1", "models"], &[]), u32::MAX);
    assert!(models.len() == 1);
    assert!(st.get_symbol(models[0], (&["base_test_models"], &[]), u32::MAX).len() == 1);
    assert!(st.get_symbol(models[0], (&[], &["base_test_models"]), u32::MAX).len() == 1);
    assert!(st.get_symbol(models[0], (&["base_test_models"], &[]), u32::MAX)[0] !=
            st.get_symbol(models[0], (&[], &["base_test_models"]), u32::MAX)[0]);
    let module_1 = odoo.get_symbol(odoo_path, (&["odoo", "addons", "module_1"], &[]), u32::MAX);
    assert!(module_1.len() == 1);
    test_imports(&odoo);
}

fn reload(session: &mut SessionInfo, path: &str) {
    let text = fs::read_to_string(path).unwrap() + "\n";
    let event = [TextDocumentContentChangeEvent { range: None, range_length: None, text }];
    FileMgr::update_file_info(session, path, Some(event.as_slice()), Some(2), false);
    Odoo::update_file_index(session, Path::new(path), "py", false, false);
}

#[test]
fn test_imports_after_dependency_edit() {
    let (mut odoo, config) = common::setup_server(true);
    let mut session = common::create_init_session(&mut odoo, config);
    let odoo_path = Path::new(&env::var("COMMUNITY_PATH").unwrap()).sanitize();
    let addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/addons");
    let module_a = session.sync_odoo.get_symbol(&odoo_path, (&["odoo", "addons", "module_indirect_a"], &[]), u32::MAX)[0];
    let module_a_symbols = session.st().all_symbols(module_a).len();
    // star-imported by its package, which is star-imported by the parent package
    reload(&mut session, &addons.join("module_1/constants/data/constants.py").sanitize());
    // module_indirect_a depends on module_indirect_base
    reload(&mut session, &addons.join("module_indirect_base/__manifest__.py").sanitize());
    test_imports(session.sync_odoo);
    assert_eq!(session.st().all_symbols(module_a).len(), module_a_symbols);
    let models_var = session.st().get_symbol(module_a, (&[], &["models"]), u32::MAX);
    assert_eq!(session.st().evaluations(models_var[0]).unwrap().len(), 1);
}

fn test_imports(odoo: &SyncOdoo) {
    //test direct imports
    let st = &odoo.symbol_table;
    let odoo_path = env::var("COMMUNITY_PATH").unwrap();
    let odoo_path = Path::new(&odoo_path).sanitize();
    let odoo_path = odoo_path.as_str();
    let model_var = odoo.get_symbol(odoo_path, (&["odoo", "addons", "module_1"], &["models"]), u32::MAX);
    let model_dir = odoo.get_symbol(odoo_path, (&["odoo", "addons", "module_1", "models"], &[]), u32::MAX);
    assert!(model_var.len() == 1);
    assert!(model_dir.len() == 1);
    assert!(model_dir[0] != model_var[0]);
    assert!(st.evaluations(model_var[0]).as_ref().unwrap().len() == 1);
    assert!(st.evaluations(model_var[0]).as_ref().unwrap()[0].symbol.get_symbol_ptr().upgrade_weak(st) == Some(model_dir[0]));
    let data_var = odoo.get_symbol(odoo_path, (&["odoo", "addons", "module_1"], &["data"]), u32::MAX);
    assert!(data_var.len() == 1);
    assert!(st.evaluations(data_var[0]).as_ref().unwrap().is_empty());

    //test * imports
    let constants_dir = odoo.get_symbol(odoo_path, (&["odoo", "addons", "module_1", "constants"], &[]), u32::MAX);
    assert!(constants_dir.len() == 1);
    let constants_dir = constants_dir[0];
    assert!(st.all_symbols(constants_dir).len() == 3);
    assert!(st.get_symbol(constants_dir, (&[], &["CONSTANT_1"]), u32::MAX).len() == 1);
    assert!(st.get_symbol(constants_dir, (&[], &["CONSTANT_2"]), u32::MAX).len() == 1);
    assert!(st.get_symbol(constants_dir, (&[], &["CONSTANT_3"]), u32::MAX).is_empty());
    assert!(st.get_symbol(constants_dir, (&["data"], &[]), u32::MAX).len() == 1);
    assert!(st.evaluations(st.get_symbol(constants_dir, (&[], &["CONSTANT_1"]), u32::MAX)[0]).as_ref().unwrap().len() == 1);
    assert!(st.evaluations(st.get_symbol(constants_dir, (&[], &["CONSTANT_1"]), u32::MAX)[0]).as_ref().unwrap()[0].value.is_none());
    assert!(st.evaluations(st.get_symbol(constants_dir, (&[], &["CONSTANT_2"]), u32::MAX)[0]).as_ref().unwrap().len() == 1);
    assert!(st.evaluations(st.get_symbol(constants_dir, (&[], &["CONSTANT_2"]), u32::MAX)[0]).as_ref().unwrap()[0].value.is_none());
    assert!(!st.evaluations(st.get_symbol(constants_dir, (&[], &["CONSTANT_2"]), u32::MAX)[0]).as_ref().unwrap()[0].symbol.get_weak().weak.is_expired(st));
    let data_dir = odoo.get_symbol(odoo_path, (&["odoo", "addons", "module_1", "constants", "data"], &[]), u32::MAX);
    assert!(data_dir.len() == 1);
    let data_dir = data_dir[0];
    assert!(st.all_symbols(data_dir).len() == 4);
    assert!(st.get_symbol(data_dir, (&[], &["CONSTANT_1"]), u32::MAX).len() == 1);
    assert!(st.get_symbol(data_dir, (&[], &["CONSTANT_2"]), u32::MAX).len() == 1);
    assert!(st.get_symbol(data_dir, (&[], &["CONSTANT_3"]), u32::MAX).is_empty());
    assert!(st.get_symbol(data_dir, (&["constants"], &[]), u32::MAX).len() == 1);
    assert!(st.evaluations(st.get_symbol(data_dir, (&[], &["CONSTANT_1"]), u32::MAX)[0]).as_ref().unwrap().len() == 1);
    assert!(st.evaluations(st.get_symbol(data_dir, (&[], &["CONSTANT_1"]), u32::MAX)[0]).as_ref().unwrap()[0].value.is_none());
    assert!(st.evaluations(st.get_symbol(data_dir, (&[], &["CONSTANT_2"]), u32::MAX)[0]).as_ref().unwrap().len() == 1);
    assert!(st.evaluations(st.get_symbol(data_dir, (&[], &["CONSTANT_2"]), u32::MAX)[0]).as_ref().unwrap()[0].value.is_some());
    assert!(st.evaluations(st.get_symbol(data_dir, (&[], &["CONSTANT_2"]), u32::MAX)[0]).as_ref().unwrap()[0].value.as_ref().unwrap().as_constant().is_number_literal_expr());
    assert!(st.evaluations(st.get_symbol(data_dir, (&[], &["CONSTANT_2"]), u32::MAX)[0]).as_ref().unwrap()[0].value.as_ref().unwrap().as_constant().as_number_literal_expr().unwrap().value.as_int().unwrap().as_i32().unwrap() == 22);
    assert!(st.evaluations(st.get_symbol(data_dir, (&[], &["CONSTANT_2"]), 26)[0]).as_ref().unwrap().len() == 1);
    assert!(st.evaluations(st.get_symbol(data_dir, (&[], &["CONSTANT_2"]), 26)[0]).as_ref().unwrap()[0].value.is_none());
    assert!(!st.evaluations(st.get_symbol(data_dir, (&[], &["CONSTANT_2"]), 26)[0]).as_ref().unwrap()[0].symbol.get_weak().weak.is_expired(st));

    //Test odoo.addons import
    let constant_1_var = odoo.get_symbol(odoo_path, (&["odoo", "addons", "module_1", "models", "base_test_models"], &["CONSTANT_1"]), u32::MAX);
    assert!(constant_1_var.len() == 1);
    assert!(st.evaluations(constant_1_var[0]).as_ref().unwrap().len() == 1);
    let constant_1_var_data = odoo.get_symbol(odoo_path, (&["odoo", "addons", "module_1", "constants"], &["CONSTANT_1"]), u32::MAX);
    assert!(constant_1_var_data.len() == 1);
    assert!(st.evaluations(constant_1_var[0]).as_ref().unwrap()[0].symbol.get_symbol_ptr().upgrade_weak(st) == Some(constant_1_var_data[0]));

}
