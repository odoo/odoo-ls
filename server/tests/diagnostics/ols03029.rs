use odoo_ls_server::threads::SessionInfo;

use crate::common::case_failures;

/// Test OLS03014 and OLS03029 on the `_order` statements of `model_order.py`.
pub fn test_ols03029_model_order(mut session: SessionInfo) {
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("_order = 'name desc, id'", None),
        ("_order = 'name DESC NULLS LAST'", None),
        ("_order = 'parent_id.id desc'", None),
        ("_order = 'na' 'me'", None),
        (r#"_order = "name,\tid""#, None),
        ("_order = ''", None),
        ("_order = 'unknown_field'", Some(("OLS03014", "unknown_field"))),
        // Quotes and `:func` are not supported, so they are looked up as written
        (r#"_order = '"name"'"#, Some(("OLS03014", r#""name""#))),
        ("_order = 'name:month desc'", Some(("OLS03014", "name:month"))),
        ("_order = 'name dsc'", Some(("OLS03029", "dsc"))),
        ("_order = 'name nulls'", Some(("OLS03029", "nulls"))),
        ("_order = 'name nulls firts'", Some(("OLS03029", "firts"))),
        ("_order = 'name nulls first desc'", Some(("OLS03029", "desc"))),
        ("_order = 'name nulls  first'", Some(("OLS03029", "nulls  first"))),
        ("_order = 'name,,id'", Some(("OLS03029", ","))),
        ("_order = 'name,'", Some(("OLS03029", ","))),
        // Two empty items around one comma are reported once
        ("_order = ','", Some(("OLS03029", ","))),
        // Without a comma, the empty item is reported at the start of the string
        ("_order = ' '", Some(("OLS03029", " "))),
        // Properties of other field types than many2one are not checked
        ("_order = 'name.id'", None),
        ("_order = 'parent_id.name'", Some(("OLS03029", "name"))),
        ("_order = '.id desc'", Some(("OLS03029", ".id"))),
        // A property is required after the dot, whatever the field
        ("_order = 'parent_id.'", Some(("OLS03029", "."))),
        ("_order = 'parent_id. desc'", Some(("OLS03029", "."))),
        ("_order = 'name.'", Some(("OLS03029", "."))),
        // An annotated assignment is validated like the plain one
        ("_order: str = 'unknown_field'", Some(("OLS03014", "unknown_field"))),
        // A constant is not validated, so no diagnostic on `_order` nor on the constant's string
        ("_order = ORDER", None),
        ("ORDER = 'unknown_field'", None),
        // Each alternative assignment of `_order` is validated
        ("_order = 'unknown_if_field'", Some(("OLS03014", "unknown_if_field"))),
        ("_order = 'unknown_else_field'", Some(("OLS03014", "unknown_else_field"))),
        // With `# noqa: OLS03014` on the class, only the wrong direction is reported
        ("_order = 'unknown_noqa_field dsc'", Some(("OLS03029", "dsc"))),
    ];
    let failures = case_failures(&mut session, "model_order.py", cases);
    assert!(failures.is_empty(), "_order diagnostics:\n{}", failures.join("\n"));
}
