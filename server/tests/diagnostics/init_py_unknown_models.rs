// The code of an `__init__.py` belongs to its package symbol: a `PythonPackage`, or a `Module` for
// an addon root. An unknown model used there crashed the server with "Not a FileKey" when it was
// recorded, so that the file is validated again once the model is defined.
use std::{env, fs};

use lsp_types::{Diagnostic, DidChangeTextDocumentParams, NumberOrString, TextDocumentContentChangeEvent, VersionedTextDocumentIdentifier};
use odoo_ls_server::{core::{file_mgr::FileMgr, odoo::Odoo}, utils::PathSanitizer};

use crate::{setup::setup::*, test_utils::{diag_on_line, verify_diagnostics_against_doc}};

const PACKAGE_INIT: &str = "module_for_diagnostics/models/__init__.py";
const MODULE_INIT: &str = "module_for_diagnostics/__init__.py";

fn addon_path(relative: &str) -> String {
    env::current_dir().unwrap().join("tests/data/addons").join(relative).sanitize()
}

/// Returns the codes of the diagnostics on the line of `path` that contains `needle`.
fn codes_on_line_with(path: &str, diagnostics: &[Diagnostic], needle: &str) -> Vec<String> {
    let line = fs::read_to_string(path).unwrap().lines().position(|l| l.contains(needle))
        .unwrap_or_else(|| panic!("no line with {needle} in {path}"));
    diag_on_line(diagnostics, line as u32).iter().filter_map(|d| match &d.code {
        Some(NumberOrString::String(code)) => Some(code.clone()),
        _ => None,
    }).collect()
}

#[test]
fn test_init_py_unknown_models() {
    let (mut odoo, config) = setup_server(true);
    let mut session = create_init_session(&mut odoo, config);
    let paths = [addon_path(PACKAGE_INIT), addon_path(MODULE_INIT)];
    let diagnostics = get_diagnostics_for_paths(&mut session, &paths);
    for path in &paths {
        let doc_diags = get_diagnostics_test_comments(&mut session, path);
        verify_diagnostics_against_doc(&diagnostics[path], &doc_diags);
    }
}

#[test]
fn test_init_py_revalidated_when_model_defined() {
    let (mut odoo, config) = setup_server(true);
    let mut session = create_init_session(&mut odoo, config);
    let paths = [addon_path(PACKAGE_INIT), addon_path(MODULE_INIT)];
    let env_line = "self.env['init.unknown.env']";
    let before = get_diagnostics_for_paths(&mut session, &paths);
    for path in &paths {
        assert_eq!(codes_on_line_with(path, &before[path], env_line), ["OLS03002"], "in {path}");
    }

    // module_for_diagnostics neither imports module_2 nor depends on it
    let model_path = addon_path("module_2/models/base_test_models.py");
    let source = fs::read_to_string(&model_path).unwrap()
        + "\n\n\nclass InitUnknownEnv(models.Model):\n    _name = 'init.unknown.env'\n";
    Odoo::handle_did_change(&mut session, DidChangeTextDocumentParams {
        text_document: VersionedTextDocumentIdentifier { uri: FileMgr::pathname2uri(&model_path), version: 2 },
        content_changes: vec![TextDocumentContentChangeEvent { range: None, range_length: None, text: source }],
    });

    let after = get_diagnostics_for_paths(&mut session, &paths);
    for path in &paths {
        let diagnostics = after.get(path).unwrap_or_else(|| panic!("{path} was not validated again"));
        // The model exists now, in a module that is not a dependency
        assert_eq!(codes_on_line_with(path, diagnostics, env_line), ["OLS03001"], "in {path}");
    }
}
