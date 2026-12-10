use std::path::Path;

use lsp_types::CompletionResponse;
use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::features::completion::CompletionFeature;
use odoo_ls_server::threads::{KeyRemovalToken, SessionInfo};
use odoo_ls_server::utils::PathSanitizer;

use crate::common::position_after;

/// Labels offered right after the single occurrence of `needle`, sorted by their sort text.
fn labels_after(session: &mut SessionInfo, path: &str, content: &str, needle: &str) -> Vec<String> {
    let file_info = session.file_mgr().get_file_info(path).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(session, Path::new(path), &KeyRemovalToken::for_tests()).expect("probe file symbol");
    let position = position_after(content, needle);
    let items = match CompletionFeature::autocomplete(session, file_symbol, file_info, None, position.line, position.character) {
        Some(CompletionResponse::Array(items)) => items,
        Some(CompletionResponse::List(list)) => list.items,
        None => vec![],
    };
    let mut items = items;
    items.sort_by(|a, b| a.sort_text.as_ref().unwrap_or(&a.label).cmp(b.sort_text.as_ref().unwrap_or(&b.label)));
    items.into_iter().map(|item| item.label).collect()
}

/// An xml_id string literal completes from the current module and its dependencies.
pub fn test_xml_id_completion(mut session: SessionInfo) {
    let probe = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests").join("data").join("addons")
        .join("module_1").join("models").join("xml_id_probe.py")
        .sanitize();
    let content = std::fs::read_to_string(&probe).unwrap();

    // env.ref("base") -> the modules that could still be named, not their ids
    let modules = labels_after(&mut session, &probe, &content, r#"self.env.ref("base"#);
    assert!(modules.contains(&"base".to_string()), "env.ref completes module names first, got: {modules:?}");
    assert!(!modules.iter().any(|label| label.contains('.')), "env.ref does not offer any id before a module is named, got: {modules:?}");

    // env.ref("module_1.") -> the xml_ids the current module declares
    let refs = labels_after(&mut session, &probe, &content, r#"self.env.ref("module_1."#);
    assert!(refs.contains(&"module_1.test_xml_test_record".to_string()), "env.ref completes the ids of the module, got: {refs:?}");

    // groups="module_1." -> none of them, as none is a res.groups record
    let own = labels_after(&mut session, &probe, &content, r#"module_restricted = fields.Char(groups="module_1."#);
    assert!(own.is_empty(), "groups= only completes res.groups records, got: {own:?}");

    // env.ref(xml_id="module_1.") -> the parameter is the same when given by keyword
    let keyword_refs = labels_after(&mut session, &probe, &content, r#"self.env.ref(xml_id="module_1."#);
    assert!(keyword_refs.contains(&"module_1.test_xml_test_record".to_string()), "env.ref completes its xml_id keyword, got: {keyword_refs:?}");

    // env.ref(xml_id, "module_1.") -> raise_if_not_found takes no xml_id
    let not_an_id = labels_after(&mut session, &probe, &content, r#"self.env.ref(xml_id, "module_1."#);
    assert!(!not_an_id.iter().any(|label| label.starts_with("module_1.")), "only the xml_id parameter completes ids, got: {not_an_id:?}");

    // groups=, has_group and has_groups, by position or keyword -> the res.groups records of base
    for needle in [
        r#"group_restricted = fields.Char(groups="base.group_"#,
        r#"has_group("base.group_"#,
        r#"has_group(group_ext_id="base.group_"#,
        r#"has_groups("base.group_"#,
    ] {
        let groups = labels_after(&mut session, &probe, &content, needle);
        assert!(groups.contains(&"base.group_user".to_string()), "{needle} completes the groups of base, got: {groups:?}");
    }

    // a negation or a list -> only the segment before the cursor is completed
    for needle in [
        r#"negated = fields.Char(groups="!base.group_"#,
        r#"second_of_list = fields.Char(groups="base.group_user,base.group_"#,
        r#"first_of_list = fields.Char(groups="base.group_"#,
    ] {
        let groups = labels_after(&mut session, &probe, &content, needle);
        assert!(groups.contains(&"base.group_user".to_string()), "{needle} completes the segment before the cursor, got: {groups:?}");
    }

    // env.ref("") -> the current module first, then its dependencies
    let ordered = labels_after(&mut session, &probe, &content, r#"        env.ref(""#);
    let index_of = |module: &str| ordered.iter().position(|label| label == module);
    assert!(index_of("module_1").is_some_and(|own| index_of("base").is_some_and(|base| own < base)), "the current module comes first, got: {ordered:?}");
}
