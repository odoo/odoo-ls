use crate::common;
use odoo_ls_server::constants::BuildSteps;
use odoo_ls_server::core::build_scheduler::BuildScheduler;
use odoo_ls_server::core::file_mgr::FileInfoKey;
use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::core::symbols::SymbolTable;
use odoo_ls_server::core::symbols::symbol_keys::SourceFileKey;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;
use std::env;
use std::path::Path;

fn definition_lines(session: &mut SessionInfo, file_symbol: SourceFileKey,
    file_info: FileInfoKey, line: u32, character: u32) -> Vec<(String, u32)> {
    let mut result: Vec<(String, u32)> = common::get_definition_locs(session, file_symbol, file_info, line, character)
        .into_iter()
        .map(|l| (l.target_uri.path().as_str().rsplit('/').next().unwrap().to_string(), l.target_range.start.line))
        .collect();
    result.sort();
    result
}

/// Go to definition on an instance attribute leads to all its assignments, even when they are in
/// methods that were not evaluated yet (here in the base addon, that is not validated).
pub fn test_instance_attributes_definition(mut session: SessionInfo) {
    let test_file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/addons/module_1/models/instance_attr_probe.py")
        .sanitize();
    let file_info = session.file_mgr().get_file_info(&test_file).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&test_file))
        .expect("Failed to get file symbol");

    // `paths.memo`: assigned in `AssetPaths.__init__`. Put its file back as if its methods were never
    // evaluated (its validation is pending), as the rebuild done before a request has to evaluate them.
    let odoo_path = Path::new(&env::var("COMMUNITY_PATH").unwrap()).sanitize();
    let asset_paths = session.sync_odoo.get_symbol(&odoo_path, (&["odoo", "addons", "base", "models", "ir_asset"], &["AssetPaths"]), u32::MAX);
    assert_eq!(asset_paths.len(), 1, "AssetPaths not found");
    let asset_paths = asset_paths[0];
    let ir_asset_file = session.st().get_file(asset_paths).unwrap();
    SymbolTable::invalidate(&mut session, ir_asset_file, BuildSteps::VALIDATION);
    for method in session.st().iter_inner_functions(asset_paths) {
        session.st_mut().remove_ext_symbols(method.into());
    }
    assert!(session.st().get_ext_symbol(asset_paths, "memo").is_empty());
    BuildScheduler::queue(&mut session, ir_asset_file);
    // as done before a goto definition request
    BuildScheduler::process_rebuilds(&mut session, true);
    let ir_asset = std::fs::read_to_string(Path::new(&env::var("COMMUNITY_PATH").unwrap()).join("odoo/addons/base/models/ir_asset.py")).unwrap();
    let class_start = ir_asset.lines().position(|l| l.starts_with("class AssetPaths")).unwrap();
    let class_end = class_start + 1 + ir_asset.lines().skip(class_start + 1).position(|l| l.starts_with("class ")).unwrap_or(usize::MAX - class_start - 1);
    let expected: Vec<(String, u32)> = ir_asset.lines().enumerate()
        .filter(|(i, l)| (class_start..class_end).contains(i) && l.trim_start().starts_with("self.memo ="))
        .map(|(i, _)| ("ir_asset.py".to_string(), i as u32))
        .collect();
    assert!(!expected.is_empty(), "the test expects an assignment of AssetPaths.memo");
    assert_eq!(definition_lines(&mut session, file_symbol, file_info, 9, 16), expected);

    // `self.cache` in another method of the model
    assert_eq!(definition_lines(&mut session, file_symbol, file_info, 13, 22), vec![("instance_attr_probe.py".to_string(), 10)]);
    // on the assignment itself
    assert_eq!(definition_lines(&mut session, file_symbol, file_info, 10, 14), vec![("instance_attr_probe.py".to_string(), 10)]);
}
