use std::path::Path;

use odoo_ls_server::core::file_mgr::FileInfoKey;
use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::core::symbols::symbol_keys::SourceFileKey;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

use crate::common;

/// The models folder of `module_1`, holding the Selection fixtures.
fn models_path() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/addons/module_1/models")
}

/// The opened `selection_model.py`, with its lines.
struct Fixture {
    file_symbol: SourceFileKey,
    file_info: FileInfoKey,
    lines: Vec<String>,
}

impl Fixture {
    fn open(session: &mut SessionInfo) -> Fixture {
        let path = models_path().join("selection_model.py").sanitize();
        let Some(file_symbol) = SyncOdoo::get_symbol_of_opened_file(session, Path::new(&path)) else {
            panic!("Failed to get file symbol for {path}");
        };
        let file_info = session.file_mgr().get_file_info(&path).unwrap();
        let lines = std::fs::read_to_string(&path).unwrap().lines().map(str::to_string).collect();
        Fixture { file_symbol, file_info, lines }
    }

    /// The 0-based position just inside the `occurrence`th `needle` on `line` (1-based).
    fn position(&self, line: u32, needle: &str, occurrence: usize) -> (u32, u32) {
        let text = &self.lines[line as usize - 1];
        let (column, _) = text.match_indices(needle).nth(occurrence)
            .unwrap_or_else(|| panic!("`{needle}` #{occurrence} not found on line {line}: `{text}`"));
        (line - 1, column as u32 + 1)
    }

    fn hover(&self, session: &mut SessionInfo, line: u32, needle: &str, occurrence: usize) -> Option<String> {
        let (line, character) = self.position(line, needle, occurrence);
        common::get_hover_markdown(session, self.file_symbol, self.file_info, line, character)
    }

    /// The definitions as `file:line:column` (1-based), sorted.
    fn definitions(&self, session: &mut SessionInfo, line: u32, needle: &str, occurrence: usize) -> Vec<String> {
        let (line, character) = self.position(line, needle, occurrence);
        let mut definitions: Vec<String> = common::get_definition_locs(session, self.file_symbol, self.file_info, line, character)
            .iter()
            .map(|link| {
                let path = link.target_uri.path().as_str();
                let file = path.rsplit('/').next().unwrap();
                let start = link.target_selection_range.start;
                format!("{file}:{}:{}", start.line + 1, start.character + 1)
            })
            .collect();
        definitions.sort();
        definitions
    }
}

/// Hover and go to definition on a value of a Selection field: in a dict of values, a domain, the
/// `default` of the field, the key of a value the field declares, a comparison or an assignment.
/// Also when the record can be of two models, and on a plain class.
#[test]
fn test_selection_values() {
    let (mut odoo, config) = common::setup_server(true);
    let mut session = common::create_init_session(&mut odoo, config);
    let fixture = Fixture::open(&mut session);
    let model = "`pygls.tests.selection_model`";
    // The test client has no markdown capability
    let lb = "  \\\n";

    // (line, needle, occurrence, hover)
    let hovers: &[(u32, &str, usize, Option<String>)] = &[
        (29, "\"a\"", 0, Some(format!("`a`: A{lb}Selection value of `literal` on {model}"))),
        (31, "\"imported\"", 0, Some(format!("`imported`: Imported{lb}Selection value of `imported_constant` on {model}"))),
        (36, "\"a\"", 0, Some(format!("`a`: A{lb}Selection value of `literal` on {model}"))),
        (37, "\"a\"", 1, Some(format!("`a`: A{lb}Selection value of `keyword` on {model}"))),
        (38, "\"a\"", 0, Some(format!("`a`: A{lb}Selection value of `parent_id.literal` on {model}"))),
        (22, "\"draft\"", 0, Some(format!("`draft`: Draft{lb}Selection value of `constant_default` on {model}"))),
        (55, "\"c\"", 1, Some(format!("`c`: C{lb}Selection value of `literal` on {model}"))),
        // Compared or assigned
        (43, "\"a\"", 0, Some(format!("`a`: A{lb}Selection value of `literal` on {model}"))),
        (44, "\"a\"", 0, Some(format!("`a`: A{lb}Selection value of `keyword` on {model}"))),
        (45, "\"a\"", 1, Some(format!("`a`: A{lb}Selection value of `literal` on {model}"))),
        (46, "\"a\"", 0, Some(format!("`a`: A{lb}Selection value of `literal` on {model}"))),
        (48, "\"a\"", 0, Some(format!("`a`: A{lb}Selection value of `literal` on {model}"))),
        (49, "\"a\"", 0, Some(format!("`a`: A{lb}Selection value of `keyword` on {model}"))),
        // A record of one of two models, only one of which has the field
        (61, "\"a\"", 0, Some(format!("`a`: A{lb}Selection value of `literal` on {model}"))),
        // A plain class, not a model
        (69, "\"draft\"", 0, Some(format!("`draft`: Draft{lb}Selection value of `state`"))),
        // A record of either of two models, both of which have the field: the model it is a value of
        (82, "\"x\"", 0, Some(format!("`x`: X{lb}Selection value of `literal` on `pygls.tests.selection_other`"))),
        (83, "\"b\"", 0, Some(format!("`b`: B{lb}Selection value of `literal` on {model}"))),
        // Declared by `selection`, by position or keyword, or by `selection_add`
        (12, "\"a\"", 0, Some(format!("`a`: A{lb}Selection value of `literal` on {model}"))),
        (13, "\"a\"", 0, Some(format!("`a`: A{lb}Selection value of `keyword` on {model}"))),
        (55, "\"c\"", 0, Some(format!("`c`: C{lb}Selection value of `literal` on {model}"))),
        // Not an equality operator, values odoo-ls can't read, a label, or a constant
        (39, "\"a\"", 0, None),
        (47, "\"a\"", 0, None),
        (32, "\"a\"", 0, None),
        (12, "\"A\"", 0, None),
        (5, "\"draft\"", 0, None),
    ];
    for (line, needle, occurrence, expected) in hovers {
        let hover = fixture.hover(&mut session, *line, needle, *occurrence);
        match expected {
            Some(expected) => assert_eq!(hover.as_ref(), Some(expected), "hover of {needle} on line {line}"),
            None => assert!(
                !hover.as_ref().is_some_and(|hover| hover.contains("Selection value")),
                "hover of {needle} on line {line}: {hover:?}"
            ),
        }
    }

    // (line, needle, occurrence, definitions)
    let definitions: &[(u32, &str, usize, &[&str])] = &[
        (29, "\"a\"", 0, &["selection_model.py:12:33"]),
        (31, "\"imported\"", 0, &["selection_constants.py:1:20"]),
        (37, "\"a\"", 0, &["selection_model.py:13:43"]),
        (38, "\"a\"", 0, &["selection_model.py:12:33"]),
        (21, "\"a\"", 1, &["selection_model.py:21:41"]),
        (22, "\"draft\"", 0, &["selection_model.py:5:11"]),
        // A default of the extension, declared by the extension
        (55, "\"c\"", 1, &["selection_model.py:55:47"]),
        // A declared key, and a placement of `selection_add`, which declares no value
        (12, "\"a\"", 0, &["selection_model.py:12:33"]),
        (55, "\"a\"", 0, &[]),
        (39, "\"a\"", 0, &[]),
        // Compared or assigned
        (44, "\"a\"", 0, &["selection_model.py:13:43"]),
        (46, "\"a\"", 0, &["selection_model.py:12:33"]),
        (49, "\"a\"", 0, &["selection_model.py:13:43"]),
        (47, "\"a\"", 0, &[]),
        // A record of one of two models, and a plain class
        (61, "\"a\"", 0, &["selection_model.py:12:33"]),
        (69, "\"draft\"", 0, &["selection_model.py:66:31"]),
        (82, "\"x\"", 0, &["selection_model.py:76:33"]),
        (83, "\"b\"", 0, &["selection_model.py:12:45"]),
    ];
    for (line, needle, occurrence, expected) in definitions {
        assert_eq!(
            fixture.definitions(&mut session, *line, needle, *occurrence),
            *expected,
            "definitions of {needle} on line {line}"
        );
    }
}
