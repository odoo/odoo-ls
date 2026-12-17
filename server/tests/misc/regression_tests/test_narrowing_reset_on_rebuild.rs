use std::fs;
use std::path::{Path, PathBuf};

use lsp_types::{Position, TextDocumentContentChangeEvent};
use odoo_ls_server::core::build_scheduler::BuildScheduler;
use odoo_ls_server::core::entry_point::EntryPointMgr;
use odoo_ls_server::core::file_mgr::{FileInfoKey, FileMgr};
use odoo_ls_server::core::odoo::Odoo;
use odoo_ls_server::core::symbols::symbol_keys::{SourceFileKey, SymbolKey};
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

use crate::common::{get_resolved_symbols_at_position, position_after};

// After the edit `use.py` checks against `Animal`, without `use.py` itself being touched.
const ALIAS_REBOUND_TO_ANIMAL: &str = "from .base import Animal as Checked\n";

fn module_dir() -> String {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/addons/narrowing_rebuild_module").sanitize()
}

fn module_file(name: &str) -> String {
    PathBuf::from(module_dir()).join(name).sanitize()
}

#[track_caller]
fn assert_type_at(
    session: &mut SessionInfo,
    file_symbol: SourceFileKey,
    file_info: FileInfoKey,
    position: Position,
    expected: SymbolKey,
    what: &str,
) {
    let resolved = get_resolved_symbols_at_position(session, file_symbol, file_info, position.line, position.character);
    let resolved_names: Vec<String> = resolved.iter().map(|&key| session.st().name(key).to_string()).collect();
    assert!(
        resolved == [expected],
        "{what}: expected [{:?}], got {resolved_names:?}",
        session.st().name(expected)
    );
}

/// Regression test for narrowings surviving the rebuild that should have replaced them.
pub fn test_rebuild_resets_the_narrowings_it_rebuilds(mut session: SessionInfo) {
    let module_dir = module_dir();
    let init_path = module_file("__init__.py");
    let alias_path = module_file("alias.py");
    let use_path = module_file("use.py");
    let use_source = fs::read_to_string(&use_path).expect("unable to read use.py");
    // Anchored on the `if` line above so the needle is unique.
    let read_a = position_after(&use_source, "a, Checked):\n        ");
    let read_b = position_after(&use_source, "b, Dog):\n        ");
    // One scope up, which `reset` alone is left to clear.
    let read_module_level = position_after(&use_source, "at_module_level, Checked):\n    ");
    // Scopes the file's own walk never reaches, each reset by its own iteration.
    let read_nested_fn = position_after(&use_source, "g, Checked):\n            ");
    let read_in_nested_class = position_after(&use_source, "e, Checked):\n                ");

    EntryPointMgr::create_new_custom_entry_for_path(&mut session, &module_dir, &init_path);
    BuildScheduler::process_rebuilds(&mut session, false);
    let use_info = session.file_mgr().get_file_info(&use_path).expect("expected a file info for use.py");

    let use_file = session
        .sync_odoo
        .get_symbol(&module_dir, (&["use"], &[]), u32::MAX)
        .first()
        .expect("expected a file symbol for use.py")
        .as_source_file_key()
        .expect("use.py should be a source file");
    let class = |session: &SessionInfo, name: &str| {
        *session
            .sync_odoo
            .get_symbol(&module_dir, (&["base"], &[name]), u32::MAX)
            .first()
            .unwrap_or_else(|| panic!("expected a class symbol for {name}"))
    };
    let dog = class(&session, "Dog");
    let puppy = class(&session, "Puppy");

    assert_type_at(&mut session, use_file, use_info, read_a, dog, "`a` before the edit");
    assert_type_at(&mut session, use_file, use_info, read_b, dog, "`b` before the edit");
    assert_type_at(&mut session, use_file, use_info, read_module_level, dog, "`at_module_level` before the edit");
    assert_type_at(&mut session, use_file, use_info, read_nested_fn, dog, "`g` before the edit");
    assert_type_at(&mut session, use_file, use_info, read_in_nested_class, dog, "`e` before the edit");

    let change = [TextDocumentContentChangeEvent { range: None, range_length: None, text: ALIAS_REBOUND_TO_ANIMAL.to_string() }];
    FileMgr::update_file_info(&mut session, &alias_path, Some(change.as_slice()), Some(2), false);
    Odoo::update_file_index(&mut session, Path::new(&alias_path), "py", false, false);

    // `Puppy` is already an `Animal`, so the narrowing goes and the declared type answers.
    assert_type_at(&mut session, use_file, use_info, read_a, puppy, "`a` after the edit");
    assert_type_at(&mut session, use_file, use_info, read_module_level, puppy, "`at_module_level` after the edit");
    assert_type_at(&mut session, use_file, use_info, read_nested_fn, puppy, "`g` after the edit");
    assert_type_at(&mut session, use_file, use_info, read_in_nested_class, puppy, "`e` after the edit");
    assert_type_at(&mut session, use_file, use_info, read_b, dog, "`b` after the edit");
}
