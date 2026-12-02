use std::path::Path;

use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

use crate::common::Fixture;

/// Hover and go to definition on a value of a Selection field: in a dict of values, a domain, the
/// `default` of the field, the key of a value the field declares, a comparison or an assignment.
pub fn test_selection_values(mut session: SessionInfo) {
    let models_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/addons/module_1/models");
    let fixture = Fixture::open(&mut session, &models_path.join("selection_model.py").sanitize());
    let constants = Fixture::open(&mut session, &models_path.join("selection_constants.py").sanitize());
    let model = "`pygls.tests.selection_model`";
    // The test client has no markdown capability
    let lb = "  \\\n";
    // On the line holding `anchor`, the first character of the value quoted in `needle`
    let at = |anchor: &str, needle: &str| fixture.position(fixture.find_line(anchor), needle, needle.find('"').unwrap() + 1);
    // Where go-to lands, as `file:line:column` (1-based): the start of `needle`, on the line of `file` holding `anchor`
    let target = |file: &Fixture, anchor: &str, needle: &str| {
        let (line, column) = file.position(file.find_line(anchor), needle, 0);
        format!("{}:{}:{}", file.path.rsplit('/').next().unwrap(), line + 1, column + 1)
    };

    // (anchor of the line, needle quoting the value, hover)
    let hovers: &[(&str, &str, Option<String>)] = &[
        (r#"write({"literal": "a"})"#, r#""a""#, Some(format!("`a`: A{lb}Selection value of `literal` on {model}"))),
        (r#"create({"imported_constant""#, r#""imported""#, Some(format!("`imported`: Imported{lb}Selection value of `imported_constant` on {model}"))),
        (r#"("literal", "=", "a")"#, r#""a""#, Some(format!("`a`: A{lb}Selection value of `literal` on {model}"))),
        (r#"("keyword", "in""#, r#""a"]"#, Some(format!("`a`: A{lb}Selection value of `keyword` on {model}"))),
        (r#"("parent_id.literal""#, r#""a""#, Some(format!("`a`: A{lb}Selection value of `parent_id.literal` on {model}"))),
        ("constant_default = ", r#""draft""#, Some(format!("`draft`: Draft{lb}Selection value of `constant_default` on {model}"))),
        ("selection_add=[", r#"default="c""#, Some(format!("`c`: C{lb}Selection value of `literal` on {model}"))),
        // Compared or assigned
        ("is_literal = ", r#""a""#, Some(format!("`a`: A{lb}Selection value of `literal` on {model}"))),
        ("is_keyword = ", r#""a""#, Some(format!("`a`: A{lb}Selection value of `keyword` on {model}"))),
        ("is_in = ", r#""a")"#, Some(format!("`a`: A{lb}Selection value of `literal` on {model}"))),
        ("is_parent = ", r#""a""#, Some(format!("`a`: A{lb}Selection value of `literal` on {model}"))),
        (r#"self.literal = "a""#, r#""a""#, Some(format!("`a`: A{lb}Selection value of `literal` on {model}"))),
        ("self.parent_id.keyword = ", r#""a""#, Some(format!("`a`: A{lb}Selection value of `keyword` on {model}"))),
        // Declared by `selection`, by position or keyword, or by `selection_add`
        (r#"literal = fields.Selection([("a""#, r#""a""#, Some(format!("`a`: A{lb}Selection value of `literal` on {model}"))),
        ("keyword = fields.Selection(selection=", r#""a""#, Some(format!("`a`: A{lb}Selection value of `keyword` on {model}"))),
        ("selection_add=[", r#"("c""#, Some(format!("`c`: C{lb}Selection value of `literal` on {model}"))),
        // Not an equality operator, values odoo-ls can't read, a label, or a constant
        (r#""ilike""#, r#""a""#, None),
        ("is_less = ", r#""a""#, None),
        (r#"update({"method""#, r#""a""#, None),
        (r#"literal = fields.Selection([("a""#, r#""A""#, None),
        ("STATES = [", r#""draft""#, None),
    ];
    for (anchor, needle, expected) in hovers {
        let hover = fixture.hover(&mut session, at(anchor, needle));
        match expected {
            Some(expected) => assert_eq!(&hover, expected, "hover of {needle} on `{anchor}`"),
            None => assert!(!hover.contains("Selection value"), "hover of {needle} on `{anchor}`: {hover:?}"),
        }
    }

    // (anchor of the line, needle quoting the value, definitions)
    let definitions: &[(&str, &str, Vec<String>)] = &[
        (r#"write({"literal": "a"})"#, r#""a""#, vec![target(&fixture, r#"literal = fields.Selection([("a""#, r#"("a", "A")"#)]),
        (r#"create({"imported_constant""#, r#""imported""#, vec![target(&constants, "IMPORTED_STATES = [", r#"("imported", "Imported")"#)]),
        (r#"("keyword", "in""#, r#"["a""#, vec![target(&fixture, "keyword = fields.Selection(selection=", r#"("a", "A")"#)]),
        (r#"("parent_id.literal""#, r#""a""#, vec![target(&fixture, r#"literal = fields.Selection([("a""#, r#"("a", "A")"#)]),
        ("literal_default = ", r#"default="a""#, vec![target(&fixture, "literal_default = ", r#"("a", "A")"#)]),
        ("constant_default = ", r#""draft""#, vec![target(&fixture, "STATES = [", r#"("draft", "Draft")"#)]),
        // A default of the extension, declared by the extension
        ("selection_add=[", r#"default="c""#, vec![target(&fixture, "selection_add=[", r#"("c", "C")"#)]),
        // A declared key, and a placement of `selection_add`, which declares no value
        (r#"literal = fields.Selection([("a""#, r#""a""#, vec![target(&fixture, r#"literal = fields.Selection([("a""#, r#"("a", "A")"#)]),
        ("selection_add=[", r#""a""#, vec![]),
        (r#""ilike""#, r#""a""#, vec![]),
        // Compared or assigned
        ("is_keyword = ", r#""a""#, vec![target(&fixture, "keyword = fields.Selection(selection=", r#"("a", "A")"#)]),
        ("is_parent = ", r#""a""#, vec![target(&fixture, r#"literal = fields.Selection([("a""#, r#"("a", "A")"#)]),
        ("self.parent_id.keyword = ", r#""a""#, vec![target(&fixture, "keyword = fields.Selection(selection=", r#"("a", "A")"#)]),
        ("is_less = ", r#""a""#, vec![]),
    ];
    for (anchor, needle, expected) in definitions {
        let mut found: Vec<String> = fixture.definition(&mut session, at(anchor, needle)).iter()
            .map(|(uri, range)| {
                let file = uri.path().as_str().rsplit('/').next().unwrap();
                format!("{file}:{}:{}", range.start.line + 1, range.start.character + 1)
            })
            .collect();
        found.sort();
        assert_eq!(&found, expected, "definitions of {needle} on `{anchor}`");
    }
}
