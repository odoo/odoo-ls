use odoo_ls_server::threads::KeyRemovalToken;
use crate::common;
use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;
use std::path::Path;

/// Members of `object` (`__class__`, ...) are found on models, even if `object` is not in their bases.
pub fn test_object_members_on_model(mut session: SessionInfo) {
    let test_file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("data")
        .join("addons")
        .join("module_1")
        .join("models")
        .join("instance_attr_probe.py")
        .sanitize();
    assert!(Path::new(&test_file).exists(), "Test file does not exist: {test_file}");
    let file_info = session.file_mgr().get_file_info(&test_file).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&test_file), &KeyRemovalToken::for_tests())
        .expect("Failed to get file symbol");

    // `        InstanceAttrProbe.__class__` → on the class
    let resolved = common::get_resolved_symbols_at_position(&mut session, file_symbol, file_info, 16, 30);
    assert!(!resolved.is_empty(), "InstanceAttrProbe.__class__ should be resolved");

    // `        return self.__class__` → on a recordset
    let resolved = common::get_resolved_symbols_at_position(&mut session, file_symbol, file_info, 17, 25);
    assert!(!resolved.is_empty(), "self.__class__ should be resolved");
}
