use odoo_ls_server::threads::KeyRemovalToken;
use crate::common;
use lsp_types::CompletionResponse;
use odoo_ls_server::constants::BuildSteps;
use odoo_ls_server::core::build_scheduler::BuildScheduler;
use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::core::symbols::symbol_keys::KeyValidator;
use odoo_ls_server::features::completion::CompletionFeature;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;
use std::env;
use std::path::Path;

fn labels(response: Option<CompletionResponse>) -> Vec<String> {
    let items = match response {
        Some(CompletionResponse::Array(items)) => items,
        Some(CompletionResponse::List(list)) => list.items,
        None => vec![],
    };
    items.into_iter().map(|i| i.label).collect()
}

/// `base.x = ...` injects `x` into the classes `base` evaluates to (`self` in a method, or any
/// instance), as an ext symbol created in ARCH_EVAL: it must be completed and evaluated on the class instances.
pub fn test_instance_attributes(mut session: SessionInfo) {
    let path = env::current_dir()
        .unwrap()
        .join("tests/data/python/expressions/instance_attributes.py")
        .sanitize();
    common::prepare_custom_entry_point(&mut session, path.as_str());

    let file_info = session.file_mgr().get_file_info(&path).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path), &KeyRemovalToken::for_tests())
        .expect("Failed to get file symbol");

    // `        self.` in `Test.__init__`, where the attributes are assigned
    let completions = labels(CompletionFeature::autocomplete(&mut session, file_symbol, file_info, None, 5, 13));
    assert!(completions.iter().any(|l| l == "value"), "Expected 'value' after 'self.', got: {:?}", completions);
    assert!(completions.iter().any(|l| l == "count"), "Expected 'count' after 'self.', got: {:?}", completions);

    // `        return self.cou` in another method of the class
    let completions = labels(CompletionFeature::autocomplete(&mut session, file_symbol, file_info, None, 8, 23));
    assert!(completions.iter().any(|l| l == "count"), "Expected 'count' in another method, got: {:?}", completions);

    // `t.count` at module level is evaluated from the assignment in `__init__`
    let hover = common::get_hover_markdown(&mut session, file_symbol, file_info, 21, 3).unwrap_or_default();
    assert!(hover.contains("count") && hover.contains("int"), "hover on t.count should show an int, got: {hover:?}");

    // a declared class attribute takes precedence over the instance attribute
    let hover = common::get_hover_markdown(&mut session, file_symbol, file_info, 18, 21).unwrap_or_default();
    assert!(hover.contains("str") && !hover.contains("int"), "hover on self.label should show the class attribute, got: {hover:?}");

    // `t.extra` at module level is injected by the module-level `t.extra = "b"` (file ARCH_EVAL)
    let hover = common::get_hover_markdown(&mut session, file_symbol, file_info, 24, 3).unwrap_or_default();
    assert!(hover.contains("extra") && hover.contains("str"), "hover on t.extra should show a str, got: {hover:?}");
}

/// Invalidating a file removes the ext symbols injected by its methods when the invalidation is
/// applied, at the end of the build phase: not while something is being built, as the build may use them.
pub fn test_ext_symbols_removed_after_the_build(mut session: SessionInfo) {
    let path = env::current_dir()
        .unwrap()
        .join("tests/data/python/expressions/instance_attributes.py")
        .sanitize();
    common::prepare_custom_entry_point(&mut session, path.as_str());

    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path), &KeyRemovalToken::for_tests())
        .expect("Failed to get file symbol");
    let test_class = session.st().get_symbol(file_symbol.into(), (&[], &["Test"]), u32::MAX)[0];
    let count = session.st().get_ext_symbol(test_class, "count");
    assert_eq!(count.len(), 1, "`self.count` should be injected into Test");

    BuildScheduler::invalidate(&mut session, file_symbol, BuildSteps::VALIDATION);
    assert_eq!(session.st().get_ext_symbol(test_class, "count"), count, "kept until the invalidation is applied");
    BuildScheduler::apply_pending_invalidations(&mut session, &KeyRemovalToken::for_tests());
    assert!(session.st().get_ext_symbol(test_class, "count").is_empty());
    assert!(!session.st().is_key_valid(count[0]));

    BuildScheduler::process_rebuilds(&mut session, false, &KeyRemovalToken::for_tests());
    assert_eq!(session.st().get_ext_symbol(test_class, "count").len(), 1, "`self.count` should be injected again");
}

/// `base.x = ...` also injects `x` into the functions, files and packages `base` evaluates to,
/// not only into classes (like `odoo._ = _` in `odoo/init.py`, on the `odoo` namespace).
pub fn test_ext_symbols_on_non_class_targets(mut session: SessionInfo) {
    let path = env::current_dir()
        .unwrap()
        .join("tests/data/python/expressions/ext_targets.py")
        .sanitize();
    common::prepare_custom_entry_point(&mut session, path.as_str());

    let file_info = session.file_mgr().get_file_info(&path).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path), &KeyRemovalToken::for_tests())
        .expect("Failed to get file symbol");

    // `func.flag` is injected into the function
    let hover = common::get_hover_markdown(&mut session, file_symbol, file_info, 7, 6).unwrap_or_default();
    assert!(hover.contains("flag") && hover.contains("int"), "hover on func.flag should show an int, got: {hover:?}");

    // `json.custom` is injected into the (external) package
    let hover = common::get_hover_markdown(&mut session, file_symbol, file_info, 10, 7).unwrap_or_default();
    assert!(hover.contains("custom") && hover.contains("str"), "hover on json.custom should show a str, got: {hover:?}");
}
