use crate::common;
use common::{get_hover_markdown, get_resolved_symbols_at_position};
use lsp_types::{
    CompletionResponse, Location, PartialResultParams, Position, ReferenceContext, ReferenceParams,
    TextDocumentIdentifier, TextDocumentPositionParams, WorkDoneProgressParams,
};
use odoo_ls_server::core::file_mgr::{FileInfoKey, FileMgr};
use odoo_ls_server::core::odoo::{Odoo, SyncOdoo};
use odoo_ls_server::core::symbols::symbol_keys::SourceFileKey;
use odoo_ls_server::features::completion::CompletionFeature;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;
use std::env;
use std::path::Path;

fn narrowing_fixture_path() -> String {
    env::current_dir()
        .unwrap()
        .join("tests/data/python/expressions/isinstance_narrowing.py")
        .sanitize()
}

fn fixture(session: &mut SessionInfo) -> (FileInfoKey, SourceFileKey) {
    let path = narrowing_fixture_path();
    common::prepare_custom_entry_point(session, path.as_str());
    let file_mgr = session.file_mgr();
    let file_info = file_mgr.get_file_info(&path).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(session, Path::new(&path))
        .expect("Failed to get file symbol");
    (file_info, file_symbol)
}

fn completion_labels(
    session: &mut SessionInfo,
    file_symbol: SourceFileKey,
    file_info: FileInfoKey,
    line: u32,
    character: u32,
) -> Vec<String> {
    match CompletionFeature::autocomplete(session, file_symbol, file_info, None, line, character) {
        Some(CompletionResponse::Array(items)) => items.iter().map(|i| i.label.clone()).collect(),
        Some(CompletionResponse::List(list)) => list.items.iter().map(|i| i.label.clone()).collect(),
        None => vec![],
    }
}

fn sorted_resolved_names(
    session: &mut SessionInfo,
    file_symbol: SourceFileKey,
    file_info: FileInfoKey,
    line: u32,
    character: u32,
) -> Vec<String> {
    let mut names: Vec<String> = get_resolved_symbols_at_position(session, file_symbol, file_info, line, character)
        .iter()
        .map(|&s| session.st().name(s).to_string())
        .collect();
    names.sort();
    names
}

/// Attribute narrowing is not implemented; it lives in the `#[ignore]`d test below.
fn test_isinstance_narrowing(session: &mut SessionInfo, file_info: FileInfoKey, file_symbol: SourceFileKey) {
    let animal = session.st().get_sub_symbol(file_symbol.into(), "Animal", u32::MAX).symbols[0];
    let dog = session.st().get_sub_symbol(file_symbol.into(), "Dog", u32::MAX).symbols[0];
    let cat = session.st().get_sub_symbol(file_symbol.into(), "Cat", u32::MAX).symbols[0];
    let other = session.st().get_sub_symbol(file_symbol.into(), "Other", u32::MAX).symbols[0];

    // (case name, (line, character), expected types; compared sorted)
    let cases = [
        ("basic_if", (26, 8), vec![dog]),
        // `isinstance` takes no keyword arguments, so this call is not one.
        ("keyword_isinstance_call", (612, 8), vec![animal]),
        // One arm of the union does not resolve, so the whole check is unknown rather than
        // tightened to the arm that did.
        ("union_with_one_unknown_arm", (617, 8), vec![animal]),
        // A name bound to a tuple of classes is a value of `tuple`, not a class to check against.
        ("name_bound_to_a_tuple_of_classes", (625, 8), vec![animal]),
        ("checked_against_a_type_call", (656, 8), vec![animal]),
        ("checked_against_a_type_parameter", (661, 8), vec![animal]),
        // A check keeps what is already known and narrower, instead of re-typing the name to itself.
        ("union_then_supertype_keeps_the_narrower_arm", (667, 8), vec![dog]),
        ("supertype_after_an_earlier_check_adds_nothing", (673, 4), vec![dog]),
        ("supertype_nested_in_an_earlier_check", (679, 12), vec![dog]),
        // A handler runs from any point of the try body, so a check the body made is not in force.
        ("check_does_not_reach_an_except_handler: handler", (633, 8), vec![animal, dog]),
        ("check_does_not_reach_an_except_handler: after", (634, 4), vec![animal, dog]),
        ("check_does_not_reach_a_finally", (642, 8), vec![animal, dog]),
        ("binding_from_a_raising_branch_reaches_the_handler", (651, 8), vec![dog]),
        // Widens to a union after the block, like any conditional reassignment with no `else`.
        ("narrowing_ends_after_if", (32, 4), vec![animal, dog]),
        ("else_branch_not_narrowed_to_subtype", (39, 8), vec![animal]),
        ("elif_chain: if-branch", (44, 8), vec![dog]),
        ("elif_chain: elif-branch", (46, 8), vec![cat]),
        ("elif_chain: else-branch", (48, 8), vec![animal]),
        ("negative_guard_return", (54, 4), vec![dog]),
        // An exit ends the body wherever it sits, so unreachable code after it changes nothing.
        ("guard_return_with_dead_code", (586, 4), vec![dog]),
        ("guard_raise_with_dead_code", (593, 4), vec![dog]),
        ("guard_continue_with_dead_code", (601, 8), vec![dog]),
        // Unrelated earlier conditions in the same chain do not weaken the guarantee.
        ("negative_guard_after_unrelated_conditions", (64, 4), vec![dog]),
        // A branch that does not exit joins the merge unnarrowed, so the union stands.
        ("negative_guard_with_non_exiting_branch", (72, 4), vec![animal, dog]),
        ("negative_guard_not_the_last_condition", (80, 4), vec![dog]),
        ("assert_narrows", (85, 4), vec![dog]),
        ("tuple_of_types", (90, 8), vec![dog, cat]),
        ("and_combined_condition", (95, 8), vec![dog]),
        ("reassignment_invalidates_narrowing", (101, 8), vec![animal]),
        ("nested_isinstance", (107, 12), vec![dog]),
        ("while_condition", (122, 8), vec![dog]),
        // Without a `break` the loop is only left by the test failing, so no union here.
        ("while_negative_guard", (128, 4), vec![dog]),
        // Unlike the code after the loop, `else` chains off the exit narrowing and is not widened.
        ("while_negative_guard_with_else", (135, 8), vec![dog]),
        // A one-character name puts the read at the earliest possible query offset.
        ("single_char_name", (161, 8), vec![dog]),
        ("one_liner_no_space", (191, 31), vec![dog]),
        ("one_liner_semicolons: 1st", (195, 31), vec![dog]),
        ("one_liner_semicolons: 2nd", (195, 38), vec![dog]),
        ("one_liner_boolop_no_space", (199, 40), vec![dog]),
        ("one_liner_while", (203, 34), vec![dog]),
        ("and_chain_check_last", (208, 8), vec![dog]),
        ("elif_and_chain_walrus: `animal`", (215, 8), vec![dog]),
        ("elif_and_chain_walrus: `z`", (216, 8), vec![animal]),
        ("unrelated_type_check", (145, 8), vec![other]),
        ("unresolvable_type_name", (225, 8), vec![animal]),
        ("while_and_chain", (230, 8), vec![dog]),
        ("one_liner_assert", (234, 35), vec![dog]),
        // Both land on one anchor and the reassignment wins.
        ("narrowing_collides_with_reassignment", (248, 8), vec![cat]),
        // A falsy `or` means every operand was falsy: the De Morgan dual of the `and` rule.
        ("or_negative_guard", (254, 4), vec![dog]),
        ("or_operand_sees_previous_negation", (258, 38), vec![dog]),
        // A falsy `or` of positive checks says only what the value is not.
        ("or_of_positive_checks_else", (266, 8), vec![animal]),
        ("or_of_positive_checks", (271, 8), vec![dog, cat]),
        // `flag` could be what was truthy, so the `or` guarantees nothing.
        ("or_with_non_check_operand", (276, 8), vec![animal]),
        ("or_on_different_names", (281, 8), vec![animal]),
        ("while_else_then_after: in else", (295, 8), vec![dog]),
        ("while_else_then_after: after", (296, 4), vec![dog]),
        // A `break` reaches here without the test having failed, so the union stands.
        ("while_break_reaches_after_loop", (395, 4), vec![animal, dog]),
        ("pep604_union", (400, 8), vec![dog, cat]),
        ("pep604_nested_in_tuple", (405, 8), vec![dog, cat, other]),
        ("pep604_union_negated", (411, 4), vec![dog, cat]),
        // Invalid Python that still parses: its sections are not the loop's to merge.
        ("break_in_nested_def", (424, 4), vec![animal]),
        // An empty type tuple matches nothing, so it narrows nothing.
        ("empty_tuple_check", (429, 8), vec![animal]),
        ("break_in_try", (439, 4), vec![animal, dog]),
        ("for_target_narrowing: in body", (445, 12), vec![dog]),
        ("for_target_narrowing: after if", (446, 8), vec![animal, dog]),
        ("break_in_match_arm", (456, 4), vec![animal, dog]),
        ("walrus_target_not_narrowed: in body", (461, 8), vec![animal]),
        ("walrus_target_not_narrowed: after", (462, 4), vec![animal]),
        ("ClassBodyNarrowing: in body", (469, 8), vec![dog]),
        ("ClassBodyNarrowing: after if", (470, 4), vec![animal, dog]),
        ("possibly_unbound_narrowing: in body", (477, 8), vec![dog]),
        ("possibly_unbound_narrowing: after", (478, 4), vec![animal, dog]),
        ("elif_else_inherits_negations: 1st test", (487, 8), vec![dog]),
        ("elif_else_inherits_negations: 2nd test", (488, 8), vec![cat]),
        // Without seeing the body's binding this falls through to a module-level decoy.
        ("while_else_sees_body_binding: `found`", (303, 8), vec![animal]),
        // The narrowing shadows the body's own binding of the name.
        ("while_else_sees_body_binding: `animal`", (304, 8), vec![dog]),
        ("for_else_sees_body_binding: `found`", (311, 8), vec![animal]),
        ("ternary_body_walrus", (316, 4), vec![animal]),
        ("ternary_test_walrus", (321, 4), vec![animal]),
        ("ternary_union", (326, 4), vec![animal, cat]),
        ("ternary_expression", (139, 8), vec![dog]),
        ("ternary_orelse_of_negated", (330, 49), vec![dog]),
        // A positive check being false names no type.
        ("ternary_orelse_of_positive", (335, 50), vec![animal]),
        ("ternary_and_chain", (340, 8), vec![dog]),
        // The un-narrowed path binds nothing, so the lookup carries on out to the module.
        ("narrow_global: in body", (364, 8), vec![dog]),
        ("narrow_global: after if", (365, 4), vec![animal, dog]),
        ("narrowing_survives_a_nested_def", (372, 8), vec![dog]),
        // Narrowings are kept per scope, so the nested scope reads the declared type.
        ("narrowing_survives_a_nested_def: inside the def", (371, 19), vec![animal]),
        ("narrow_in_try: in body", (378, 12), vec![dog]),
        ("narrow_in_try: in except", (380, 8), vec![animal, dog]),
        ("narrow_in_loop_body: in body", (386, 12), vec![dog]),
        ("narrow_in_loop_body: after loop", (387, 4), vec![animal, dog]),
        ("nested_ternary_orelse", (345, 24), vec![dog]),
        ("nested_ternary_body", (350, 9), vec![dog]),
        ("ternary_in_comprehension", (355, 9), vec![dog]),
        ("and_of_negated_checks_else", (288, 8), vec![dog, cat]),
        // Both leave for elsewhere in the loop, so the code after the `if` is not where they land.
        ("continue_guard: after the guard", (496, 8), vec![dog]),
        ("break_guard: after the guard", (506, 8), vec![animal]),
        // Each type once: a `continue` arrives like a body that ran to its end, a `break` alone.
        ("continue_guard: after the loop", (497, 4), vec![animal, dog]),
        ("break_guard: after the loop", (507, 4), vec![animal, dog]),
        ("continue_guard: bound before the continue", (498, 4), vec![cat]),
        ("break_guard: bound before the break", (508, 4), vec![cat]),
        ("demorgan_or_guard", (514, 4), vec![dog, cat]),
        ("demorgan_and_else: `animal`", (521, 8), vec![dog]),
        ("demorgan_and_else: `other`", (522, 8), vec![cat]),
        ("doubled_negation: body", (527, 8), vec![dog]),
        ("doubled_negation: else", (529, 8), vec![animal]),
        // The right-hand side must not see the target the statement is about to bind.
        ("ternary_keeps_previous_binding", (535, 4), vec![dog]),
        ("supertype_check_keeps_declared_type", (541, 8), vec![dog]),
        ("unresolvable_check_keeps_declared_type", (547, 8), vec![dog]),
        // Which call was written first must not change the answer.
        ("and_chain_narrows_to_the_most_derived", (552, 8), vec![dog]),
        ("and_chain_reversed_narrows_the_same", (557, 8), vec![dog]),
        // The intersection is empty, so the read falls back on the first call's class.
        ("and_chain_of_unrelated_classes_narrows_nothing", (562, 8), vec![dog]),
        ("and_chain_of_unrelated_classes_reversed", (572, 8), vec![other]),
        ("and_chain_with_a_union_keeps_both", (567, 8), vec![dog, cat]),
    ];

    let case_count = cases.len();
    let mut failures = Vec::new();
    for (name, (line, character), expected) in cases {
        let resolved = get_resolved_symbols_at_position(session, file_symbol, file_info, line, character);
        let mut resolved_names: Vec<String> = resolved.iter().map(|&s| session.st().name(s).to_string()).collect();
        let mut expected_names: Vec<String> = expected.iter().map(|&s| session.st().name(s).to_string()).collect();
        resolved_names.sort();
        expected_names.sort();
        if resolved_names != expected_names {
            failures.push(format!("{name}: expected {expected_names:?}, got {resolved_names:?}"));
        }
    }

    assert!(failures.is_empty(), "{} of {} case(s) not implemented: {:?}", failures.len(), case_count, failures);
}

#[test]
#[ignore = "attribute narrowing (self.x) not implemented - needs attribute type-hint resolution first"]
fn test_narrows_attribute() {
    let (mut odoo, config) = common::setup_server(false);
    let mut owned = common::create_init_session(&mut odoo, config);
    let session = &mut owned;
    let (file_info, file_symbol) = fixture(session);
    let dog = session.st().get_sub_symbol(file_symbol.into(), "Dog", u32::MAX).symbols[0];

    let resolved = get_resolved_symbols_at_position(session, file_symbol, file_info, 117, 12);
    let resolved_names: Vec<String> = resolved.iter().map(|&s| session.st().name(s).to_string()).collect();
    assert_eq!(resolved_names, vec![session.st().name(dog).to_string()]);
}

/// `assert isinstance(x, T);stmt` puts the next statement on the narrowing's own anchor, so this
/// only works because completion queries from the end of the attribute's value, not its start.
fn test_completion_after_one_liner_assert(session: &mut SessionInfo, file_info: FileInfoKey, file_symbol: SourceFileKey) {
    let labels = completion_labels(session, file_symbol, file_info, 238, 42);
    assert!(labels.contains(&"bark".to_string()), "expected Dog's `bark`, got {labels:?}");
}


/// A narrowed read must go to the real declaration, the `animal` parameter, rather than to
/// whatever re-typed it.
fn test_narrowing_preserves_go_to_definition(session: &mut SessionInfo, file_info: FileInfoKey, file_symbol: SourceFileKey) {
    // Line 26 (0-indexed): the narrowed `animal` read inside `basic_if`'s `if` body.
    let locations = common::get_definition_locs(session, file_symbol, file_info, 26, 8);
    assert_eq!(locations.len(), 1, "expected exactly one definition, got {locations:?}");
    let range = locations[0].target_range;
    // The `animal` parameter of `basic_if`, declared across columns 13..27.
    assert_eq!(
        (range.start.line, range.start.character, range.end.line, range.end.character),
        (24, 13, 24, 27),
        "go-to-definition on a narrowed read should resolve to the `animal` parameter"
    );
}

/// Find references, seeded from the declaration, must still find the narrowed reads.
fn test_narrowing_preserves_find_references(session: &mut SessionInfo, _file_info: FileInfoKey, _file_symbol: SourceFileKey) {
    let path = narrowing_fixture_path();
    // Position(24, 13): the `animal` parameter of `basic_if`.
    let references = get_references(session, &path, Position::new(24, 13));
    let narrowed_read_found = references.iter().any(|r| {
        r.uri.as_str().ends_with("isinstance_narrowing.py")
            && r.range.start.line == 26
            && r.range.start.character == 8
    });
    assert!(
        narrowed_read_found,
        "find-references from the `animal` parameter should include the narrowed read at line 27, got: {:?}",
        references.iter().map(|r| (r.range.start.line, r.range.start.character)).collect::<Vec<_>>()
    );

    // The read above sits on the narrowing's own anchor, so it resolves without `declarations`.
    let references = get_references(session, &path, Position::new(194, 25));
    let shadowed_read_found = references.iter().any(|r| {
        r.uri.as_str().ends_with("isinstance_narrowing.py")
            && r.range.start.line == 195
            && r.range.start.character == 38
    });
    assert!(
        shadowed_read_found,
        "find-references should look through the narrowing to the parameter, got: {:?}",
        references.iter().map(|r| (r.range.start.line, r.range.start.character)).collect::<Vec<_>>()
    );

    // Position(5, 6): the `Dog` class. A narrowed read names its own binding, not the checked class.
    let references = get_references(session, &path, Position::new(5, 6));
    let hits: Vec<_> = references.iter()
        .filter(|r| r.uri.as_str().ends_with("isinstance_narrowing.py"))
        .map(|r| (r.range.start.line, r.range.start.character))
        .collect();
    assert!(hits.contains(&(25, 26)), "the `Dog` of `isinstance(animal, Dog)` is a reference, got: {hits:?}");
    assert!(!hits.contains(&(26, 8)), "the narrowed read of `animal` is not a reference to Dog, got: {hits:?}");
}

/// Completion passes the statement's own start as `max_infer`, the most common way it is used.
fn narrowing_applies_on_first_body_statement(session: &mut SessionInfo, file_info: FileInfoKey, file_symbol: SourceFileKey) {
    let second = completion_labels(session, file_symbol, file_info, 156, 15);
    assert!(
        second.contains(&"bark".to_string()),
        "control failed - `animal.` on the 2nd body statement should offer Dog's `bark`, got {second:?}"
    );

    // Line 150: `animal.` as the if-body's first statement.
    let first = completion_labels(session, file_symbol, file_info, 150, 15);
    assert!(
        first.contains(&"bark".to_string()),
        "`animal.` on the 1st body statement should offer Dog's `bark`, got {first:?}"
    );
}





fn break_does_not_erase_variable_after_loop(session: &mut SessionInfo, file_info: FileInfoKey, file_symbol: SourceFileKey) {
    // Line 169: `found`, after the loop. A module-level decoy catches a lookup that falls through.
    let hover = get_hover_markdown(session, file_symbol, file_info, 169, 4);
    assert!(
        hover.as_deref().is_some_and(|h| h.contains("Animal")),
        "`found` should still resolve to Animal after the loop, got {hover:?}"
    );
}

fn and_chain_preserves_nested_or_walrus(session: &mut SessionInfo, file_info: FileInfoKey, file_symbol: SourceFileKey) {
    // Line 174: `m`, bound by the walrus inside the nested `or`.
    let hover = get_hover_markdown(session, file_symbol, file_info, 174, 8);
    assert!(
        hover.as_deref().is_some_and(|h| h.contains("Animal")),
        "walrus-bound `m` should resolve to Animal in the if body, got {hover:?}"
    );
}

fn colliding_narrowings_keep_both_types(session: &mut SessionInfo, file_info: FileInfoKey, file_symbol: SourceFileKey) {
    // Line 180: Dog from the assert's branch, Cat from the negated check's fallthrough.
    assert_eq!(sorted_resolved_names(session, file_symbol, file_info, 180, 4), vec!["Cat", "Dog"]);
}

fn explicit_else_of_negated_check_narrows(session: &mut SessionInfo, file_info: FileInfoKey, file_symbol: SourceFileKey) {
    // Line 187: `animal` in the `else` of `if not isinstance(animal, Dog):`.
    assert_eq!(sorted_resolved_names(session, file_symbol, file_info, 187, 8), vec!["Dog"]);
}

fn get_references(session: &mut SessionInfo, path: &str, position: Position) -> Vec<Location> {
    let references_params = ReferenceParams {
        text_document_position: TextDocumentPositionParams {
            text_document: TextDocumentIdentifier { uri: FileMgr::pathname2uri(path) },
            position,
        },
        context: ReferenceContext { include_declaration: true },
        work_done_progress_params: WorkDoneProgressParams::default(),
        partial_result_params: PartialResultParams::default(),
    };
    Odoo::handle_references(session, references_params)
        .expect("handle_references returned Err")
        .expect("handle_references returned None")
}


/// Entry point for the `test_expressions` group: one prepared fixture for every check.
fn narrowed_read_is_presented_as_its_own_binding(session: &mut SessionInfo, file_info: FileInfoKey, file_symbol: SourceFileKey) {
    // Line 26: a check re-types the name without rebinding it, so the read is still the parameter.
    let hover = get_hover_markdown(session, file_symbol, file_info, 26, 8).unwrap_or_default();
    assert!(
        hover.contains("(parameter) animal: Dog"),
        "a narrowed read should hover as its own binding, got {hover:?}"
    );
}

fn narrowed_read_keeps_every_binding(session: &mut SessionInfo, file_info: FileInfoKey, file_symbol: SourceFileKey) {
    // Line 579: bound by a parameter on one path and an assignment on the other, so both show.
    let hover = get_hover_markdown(session, file_symbol, file_info, 579, 8).unwrap_or_default();
    for tag in ["parameter", "variable"] {
        assert!(
            hover.contains(tag),
            "a narrowed read should keep its `{tag}` binding, got {hover:?}"
        );
    }
    assert!(
        hover.contains("animal: Dog"),
        "a narrowed read should still show the narrowed type, got {hover:?}"
    );
}

/// `bool` is already an `int`, declared by a literal that resolving has to follow to its class.
fn supertype_check_keeps_a_literal_declared_type(session: &mut SessionInfo, file_info: FileInfoKey, file_symbol: SourceFileKey) {
    assert_eq!(sorted_resolved_names(session, file_symbol, file_info, 607, 8), vec!["bool"]);
}

pub fn test_isinstance_narrowing_suite(mut session: SessionInfo) {
    let (file_info, file_symbol) = fixture(&mut session);
    test_isinstance_narrowing(&mut session, file_info, file_symbol);
    test_completion_after_one_liner_assert(&mut session, file_info, file_symbol);
    test_narrowing_preserves_go_to_definition(&mut session, file_info, file_symbol);
    test_narrowing_preserves_find_references(&mut session, file_info, file_symbol);
    narrowing_applies_on_first_body_statement(&mut session, file_info, file_symbol);
    break_does_not_erase_variable_after_loop(&mut session, file_info, file_symbol);
    and_chain_preserves_nested_or_walrus(&mut session, file_info, file_symbol);
    colliding_narrowings_keep_both_types(&mut session, file_info, file_symbol);
    explicit_else_of_negated_check_narrows(&mut session, file_info, file_symbol);
    narrowed_read_is_presented_as_its_own_binding(&mut session, file_info, file_symbol);
    narrowed_read_keeps_every_binding(&mut session, file_info, file_symbol);
    supertype_check_keeps_a_literal_declared_type(&mut session, file_info, file_symbol);
}

/// A section chain is as long as the enclosing scope has statements, so the narrowing walk must
/// not recurse once per section: at 500 the recursive form overflowed the stack and aborted.
pub fn deep_section_chain_does_not_overflow(mut session: SessionInfo) {
    let dir = assert_fs::TempDir::new().unwrap();
    let path = dir.path().join("deep_sections.py");
    let mut source = String::from(
        "class Animal:\n    pass\n\n\nclass Dog(Animal):\n    pass\n\n\ndef f(animal: Animal, other):\n    if isinstance(animal, Dog):\n        pass\n",
    );
    for _ in 0..500 {
        source.push_str("    if other:\n        pass\n");
    }
    source.push_str("    animal\n");
    let read_line = source.lines().count() as u32 - 1;
    std::fs::write(&path, &source).unwrap();

    let path = path.sanitize();
    common::prepare_custom_entry_point(&mut session, path.as_str());
    let file_info = session.file_mgr().get_file_info(&path).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path)).unwrap();

    assert_eq!(sorted_resolved_names(&mut session, file_symbol, file_info, read_line, 4), vec!["Animal", "Dog"]);
}
