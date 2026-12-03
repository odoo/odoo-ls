use std::fs;
use std::path::Path;

use lsp_types::{
    DocumentSymbol, DocumentSymbolParams, DocumentSymbolResponse, PartialResultParams, Position, Range,
    TextDocumentIdentifier, WorkDoneProgressParams,
};
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::Odoo;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

use crate::setup::setup::{create_init_session, prepare_custom_entry_point, setup_server};

mod setup;

#[test]
fn test_document_symbols_python() {
    let (mut odoo, config) = setup_server(false);
    let mut session = create_init_session(&mut odoo, config);
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests").join("data").join("python").join("document_symbols").join("document_symbols.py")
        .sanitize();
    prepare_custom_entry_point(&mut session, &path);
    let outline = Outline::load(&mut session, &path);

    check_aliased_imports(&outline);
    check_star_import_skipped(&outline);
    check_positional_only_parameters(&outline);
}

fn check_aliased_imports(file: &Outline) {
    check(file, "osp", 1);
    check(file, "os_path", 2);
    check(file, "sep", 2);
    for unbound in ["os.path", "path"] {
        assert!(file.named(unbound).is_empty(), "`{unbound}` is not bound and must not be a symbol");
    }
}

fn check_star_import_skipped(file: &Outline) {
    assert!(file.named("*").is_empty(), "`*` must not be a symbol");
}

fn check_positional_only_parameters(file: &Outline) {
    let function = single(file, "positional");
    let names: Vec<&str> = function.children.iter().flatten().map(|child| child.name.as_str()).collect();
    assert_eq!(names, ["pos_only", "standard", "kw_only"]);
    check(file, "pos_only", 6);
}

/// The documents symbols for a file
struct Outline {
    path: String,
    lines: Vec<String>,
    symbols: Vec<DocumentSymbol>,
}

impl Outline {
    fn load(session: &mut SessionInfo, path: &str) -> Outline {
        let params = DocumentSymbolParams {
            text_document: TextDocumentIdentifier { uri: FileMgr::pathname2uri(path) },
            work_done_progress_params: WorkDoneProgressParams::default(),
            partial_result_params: PartialResultParams::default(),
        };
        let symbols = match Odoo::handle_document_symbols(session, params) {
            Ok(Some(DocumentSymbolResponse::Nested(symbols))) => symbols,
            other => panic!("expected nested document symbols for {path}, got {other:?}"),
        };
        let content = fs::read_to_string(path).unwrap_or_else(|error| panic!("unable to read {path}: {error}"));
        Outline { path: path.to_string(), lines: content.lines().map(str::to_string).collect(), symbols }
    }

    /// Every symbol named `name`, at any depth.
    fn named(&self, name: &str) -> Vec<&DocumentSymbol> {
        fn walk<'a>(symbols: &'a [DocumentSymbol], name: &str, found: &mut Vec<&'a DocumentSymbol>) {
            for symbol in symbols {
                if symbol.name == name {
                    found.push(symbol);
                }
                walk(symbol.children.as_deref().unwrap_or_default(), name, found);
            }
        }
        let mut found = vec![];
        walk(&self.symbols, name, &mut found);
        found
    }
}

fn single<'a>(file: &'a Outline, name: &str) -> &'a DocumentSymbol {
    let matching = file.named(name);
    assert_eq!(matching.len(), 1, "{}: expected one symbol named `{name}`, found {}", file.path, matching.len());
    matching[0]
}

/// Assert that exactly one symbol is named `name`, and that both its ranges cover `name` on
/// `line` (1-based), which must appear there exactly once.
fn check(file: &Outline, name: &str, line: u32) {
    let symbol = single(file, name);
    let expected = locate(file, line, name);
    assert_eq!(symbol.range, expected, "{}:{line}: wrong range for `{name}`", file.path);
    assert_eq!(symbol.selection_range, expected, "{}:{line}: wrong selection range for `{name}`", file.path);
}

fn locate(file: &Outline, line: u32, needle: &str) -> Range {
    let line_index = line.checked_sub(1).expect("line numbers are 1-based");
    let text = file.lines.get(line_index as usize)
        .unwrap_or_else(|| panic!("{}: line {line} is past the end of the file", file.path));
    // Columns are LSP encoding units, byte offsets are what `find` returns: equal only in ASCII.
    assert!(text.is_ascii(), "{}:{line}: test fixtures must stay ASCII, got `{text}`", file.path);
    let occurrences = text.match_indices(needle).count();
    assert_eq!(occurrences, 1, "{}:{line}: `{needle}` must appear exactly once on `{text}`", file.path);
    let column = text.find(needle).unwrap() as u32;
    Range {
        start: Position { line: line_index, character: column },
        end: Position { line: line_index, character: column + needle.len() as u32 },
    }
}
