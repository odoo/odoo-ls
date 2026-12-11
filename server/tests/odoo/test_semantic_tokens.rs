use std::fs;
use std::path::Path;

use lsp_types::{SemanticTokenModifier, SemanticTokenType};
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

use crate::common::{semantic_tokens, Fixture, Tok};

const CLASS: SemanticTokenType = SemanticTokenType::CLASS;
const ENUM_MEMBER: SemanticTokenType = SemanticTokenType::ENUM_MEMBER;
const FUNCTION: SemanticTokenType = SemanticTokenType::FUNCTION;
const METHOD: SemanticTokenType = SemanticTokenType::METHOD;
const NAMESPACE: SemanticTokenType = SemanticTokenType::NAMESPACE;
const PARAMETER: SemanticTokenType = SemanticTokenType::PARAMETER;
const PROPERTY: SemanticTokenType = SemanticTokenType::PROPERTY;

const DECLARATION: SemanticTokenModifier = SemanticTokenModifier::DECLARATION;
const STATIC: SemanticTokenModifier = SemanticTokenModifier::STATIC;

/// Semantic tokens of the Python files of `module_semantic_tokens`, and of the `_order` scenarios of
/// `module_for_diagnostics`. Starting a server with Odoo
/// is expensive, so everything shares one setup: the `check_*` functions below are ordinary
/// functions, one per family of tokens, and each file is requested exactly once — like a client.
pub fn test_semantic_tokens_python(mut session: SessionInfo) {
    let module = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests").join("data").join("addons").join("module_semantic_tokens");

    let main_source = Fixture::open(&mut session, &module.join("models").join("sem_tokens_main.py").sanitize());
    let main = TokenFile::of(&main_source, &mut session);
    let manifest = TokenFile::load(&mut session, &module.join("__manifest__.py").sanitize());

    let calls = TokenFile::load(&mut session, &module.join("models").join("sem_tokens_calls.py").sanitize());
    let selection = TokenFile::load(&mut session, &Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests").join("data").join("addons").join("module_1").join("models").join("selection_model.py").sanitize());

    let order_source = Fixture::open(&mut session, &module.parent().unwrap().join("module_for_diagnostics").join("models").join("model_order.py").sanitize());
    let order = TokenFile::of(&order_source, &mut session);

    // Loaded last: an offset landing inside one of its multi-byte characters panics
    let non_ascii = TokenFile::load(&mut session, &module.join("models").join("sem_tokens_non_ascii.py").sanitize());

    check_parameter_declarations(&main);
    check_parameter_usages(&main);
    check_class_tokens(&main);
    check_function_and_method_tokens(&main);
    check_property_tokens(&main);
    check_namespace_tokens(&main);
    check_names_left_to_the_grammar(&main);
    check_decorators_left_to_the_grammar(&main);
    check_model_string_tokens(&main);
    check_inverse_name_tokens(&main);
    check_field_path_string_tokens(&main);
    check_xml_id_string_tokens(&main);
    check_import_shim_tokens(&main);
    check_manifest_module_strings(&manifest);
    check_call_context_tokens(&calls);
    check_selection_value_tokens(&selection);
    check_concatenated_field_path_tokens(&main);
    check_quoted_field_path_tokens(&main);
    check_escaped_field_path_tokens(&main);
    check_model_order_tokens(&order_source, &order);
    check_search_order_tokens(&main_source, &main);
    check_non_ascii_concatenated_tokens(&non_ascii);
}

/// Signature bindings are coloured directly, without resolution: one `parameter` token with the
/// `declaration` modifier per binding, whatever its kind. `self`/`cls` are left to the grammar,
/// which has a dedicated rule for them, and so is the function name itself.
fn check_parameter_declarations(main: &TokenFile) {
    check(main, 11, "alpha", Some((PARAMETER, &[DECLARATION])));
    check(main, 11, "beta", Some((PARAMETER, &[DECLARATION])));
    check(main, 11, "star_args", Some((PARAMETER, &[DECLARATION])));
    check(main, 11, "kw_only", Some((PARAMETER, &[DECLARATION])));
    check(main, 11, "star_kwargs", Some((PARAMETER, &[DECLARATION])));
    check(main, 11, "free_function", None);
    check(main, 15, "positional", Some((PARAMETER, &[DECLARATION])));
    check(main, 15, "standard", Some((PARAMETER, &[DECLARATION])));
    check(main, 19, "with_annotation", Some((PARAMETER, &[DECLARATION])));
    check(main, 23, "lambda_param", Some((PARAMETER, &[DECLARATION])));
    check(main, 57, "param", Some((PARAMETER, &[DECLARATION])));
    check(main, 57, "self", None);
    check(main, 54, "cls", None);
}

/// Body references resolve through the engine and keep the `parameter` type, without the
/// `declaration` modifier. An attribute base is resolved too, so `record` is coloured even
/// though nothing is known about `record.name`.
fn check_parameter_usages(main: &TokenFile) {
    check(main, 12, "alpha", Some((PARAMETER, &[])));
    check(main, 16, "standard", Some((PARAMETER, &[])));
    check(main, 20, "with_annotation", Some((PARAMETER, &[])));
    check(main, 24, "lambda_param", Some((PARAMETER, &[])));
    check(main, 60, "param", Some((PARAMETER, &[])));
    check(main, 71, "record", Some((PARAMETER, &[])));
    check(main, 71, "name", None);
    check(main, 69, "self", None);
}

fn check_class_tokens(main: &TokenFile) {
    check(main, 19, "PlainClass", Some((CLASS, &[])));
    check(main, 63, "PlainClass", Some((CLASS, &[])));
    check(main, 28, "Model", Some((CLASS, &[])));
    check(main, 32, "Char", Some((CLASS, &[])));
    check(main, 33, "Many2one", Some((CLASS, &[])));
}

/// A `Function` reached bare is a `function`; reached as a member it is a `method`, and
/// `@staticmethod`/`@classmethod` add the `static` modifier.
fn check_function_and_method_tokens(main: &TokenFile) {
    check(main, 59, "module_level_func", Some((FUNCTION, &[])));
    check(main, 64, "instance_method", Some((METHOD, &[])));
    check(main, 65, "static_helper", Some((METHOD, &[STATIC])));
    check(main, 66, "class_helper", Some((METHOD, &[STATIC])));
}

/// Odoo fields are plain properties, and so are `@property` descriptors and class variables.
/// `other_id` is the guard for the rule that semantic tokens colour the symbol AT the cursor
/// and never follow it to its type: a `Many2one` is a `property`, not the comodel `class`.
fn check_property_tokens(main: &TokenFile) {
    check(main, 39, "total", Some((PROPERTY, &[])));
    check(main, 67, "computed_property", Some((PROPERTY, &[])));
    check(main, 68, "class_attribute", Some((PROPERTY, &[])));
    check(main, 69, "name", Some((PROPERTY, &[])));
    check(main, 70, "other_id", Some((PROPERTY, &[])));
}

fn check_namespace_tokens(main: &TokenFile) {
    check(main, 75, "sem_pkg", Some((NAMESPACE, &[])));
    check(main, 75, "SEM_PKG_CONSTANT", Some((PROPERTY, &[])));
}

/// A `Variable` reached as a name gets NO token: the grammar knows more there (constants, class
/// variables...), so emitting one is worse than staying out of the way. Same for a file symbol
/// and for a string that means nothing to the engine.
fn check_names_left_to_the_grammar(main: &TokenFile) {
    check(main, 32, "name", None);
    check(main, 58, "local_value", None);
    check(main, 58, "SEM_CONSTANT", None);
    check(main, 59, "local_value", None);
    check(main, 63, "instance", None);
    check(main, 67, "instance", None);
    check(main, 76, "sem_tokens_shim", None);
    check(main, 83, "'a value'", None);
    check(main, 84, "'not.a.model'", None);
}

/// Only a decorator's arguments are visited; its callee is grammar-owned, which keeps
/// `@api.depends` uniformly coloured instead of split into two unrelated kinds.
fn check_decorators_left_to_the_grammar(main: &TokenFile) {
    check(main, 37, "api", None);
    check(main, 37, "depends", None);
    check(main, 41, "api", None);
    check(main, 41, "model", None);
    check(main, 45, "property", None);
    check(main, 49, "staticmethod", None);
    check(main, 53, "classmethod", None);
}

/// A string naming a model is a `class` over the whole literal, quotes included.
fn check_model_string_tokens(main: &TokenFile) {
    check(main, 29, "'sem.tokens.usage'", Some((CLASS, &[])));
    check(main, 33, "'sem.tokens.other'", Some((CLASS, &[])));
    check(main, 80, "'sem.tokens.other'", Some((CLASS, &[])));
    // The comodel given by keyword, as by position
    check(main, 101, "'sem.tokens.other'", Some((CLASS, &[])));
}

/// The inverse of a One2many is a field of its comodel, coloured over the whole literal, quotes
/// included; other fields take no inverse.
fn check_inverse_name_tokens(main: &TokenFile) {
    check(main, 102, "'other_id'", Some((PROPERTY, &[])));
    check(main, 104, "'other_name'", None);
}

/// Field paths are coloured per dotted segment, past the quote; a method named by `compute=`
/// is coloured over the whole literal, quotes included.
fn check_field_path_string_tokens(main: &TokenFile) {
    check(main, 37, "other_id", Some((PROPERTY, &[])));
    check(main, 37, "other_name", Some((PROPERTY, &[])));
    check(main, 34, "'_compute_total'", Some((METHOD, &[])));
    check(main, 35, "other_id", Some((PROPERTY, &[])));
    check(main, 35, "other_name", Some((PROPERTY, &[])));
    check(main, 83, "name", Some((PROPERTY, &[])));
}

/// A field path split over implicitly concatenated string parts is coloured per segment at its
/// real position, the gap between the parts (quotes, spaces, newline) included.
fn check_concatenated_field_path_tokens(main: &TokenFile) {
    check(main, 87, "other_id", Some((PROPERTY, &[])));
    check(main, 87, "other_name", Some((PROPERTY, &[])));
    check(main, 88, "other_id", Some((PROPERTY, &[])));
    check(main, 89, "other_name", Some((PROPERTY, &[])));
}

/// A field path whose content starts past a prefix or a triple quote is coloured at its real
/// position, not one byte past the opening quote.
fn check_quoted_field_path_tokens(main: &TokenFile) {
    check(main, 92, "other_id", Some((PROPERTY, &[])));
    check(main, 92, "other_name", Some((PROPERTY, &[])));
    check(main, 93, "other_id", Some((PROPERTY, &[])));
    check(main, 93, "other_name", Some((PROPERTY, &[])));
}

/// An escape sequence makes the decoded path shorter than its source: segments past it are
/// either mapped back onto the source or left uncoloured, never misplaced.
fn check_escaped_field_path_tokens(main: &TokenFile) {
    check_exact_or_none(main, 95, "other_id", (PROPERTY, &[]));
    check_exact_or_none(main, 95, "other_name", (PROPERTY, &[]));
}

/// `_order` colours the field of each comma-separated item, not its direction.
/// `id` is also found inside `owner_id`, so it must be coloured after it, not over it.
fn check_model_order_tokens(source: &Fixture, order: &TokenFile) {
    let editor_line = |anchor| source.find_line(anchor) + 1;
    let editor_line_in = |class, anchor| source.find_line_in(class, anchor) + 1;
    let fields = editor_line("_order = 'owner_id desc, name, id,'");
    check(order, fields, "owner_id", Some((PROPERTY, &[])));
    check(order, fields, "name", Some((PROPERTY, &[])));
    check(order, fields, "desc", None);
    // A field split between the parts of `'owner_' 'id'` is not found in the file, so no token
    let split = editor_line("_order = 'owner_' 'id'");
    check(order, split, "'owner_'", None);
    check(order, split, "'id'", None);
    // `.id` is a property of `owner_record`, so the `id` field of its comodel
    let with_property = editor_line("_order = 'owner_record.id desc, name'");
    check(order, with_property, "owner_record", Some((PROPERTY, &[])));
    check(order, with_property, "id", Some((PROPERTY, &[])));
    // `owner_name` is a field of the comodel only
    check(order, editor_line("_order = 'owner_id.owner_name'"), "owner_name", Some((PROPERTY, &[])));
    // An annotated assignment is coloured like `_order = ...`
    let annotated = editor_line("_order: str = 'owner_id desc'");
    check(order, annotated, "owner_id", Some((PROPERTY, &[])));
    check(order, annotated, "desc", None);
    // Not a model's `_order`, e.g. a plain class attribute or a local variable in a method
    check(order, editor_line_in("OrderCheckPlain", "_order = 'owner_id'"), "owner_id", None);
    check(order, editor_line_in("OrderCheckLocal", "_order = 'owner_id'"), "owner_id", None);
    // A model name in `_order` is coloured as a model like in any string, except in a model's `_order`
    let model_name = "_order = 'order_check.owner'";
    check(order, editor_line_in("OrderCheckPlain", model_name), "'order_check.owner'", Some((CLASS, &[])));
    check(order, editor_line_in("OrderCheckLocal", model_name), "'order_check.owner'", Some((CLASS, &[])));
    check(order, editor_line_in("OrderCheckModelName", model_name), "order_check.owner", None);
}

/// The order of a search method only holds fields, like a model's `_order`: a model name in it is not
/// coloured as a model, also when the override takes it in `**kwargs`.
fn check_search_order_tokens(source: &Fixture, main: &TokenFile) {
    let editor_line_in = |class, anchor| source.find_line_in(class, anchor) + 1;
    let class = "SemTokensSearchOrderModelName";
    check(main, editor_line_in(class, "self.search([], order='sem.tokens.other')"), "sem.tokens.other", None);
    check(main, editor_line_in(class, "self._search([], order='sem.tokens.other')"), "sem.tokens.other", None);
}

/// A non-ASCII comment between concatenated parts: no segment may end inside one of its
/// multi-byte characters, and `other_name` is still coloured on its own line.
fn check_non_ascii_concatenated_tokens(non_ascii: &TokenFile) {
    check(non_ascii, 16, "other_name", Some((PROPERTY, &[])));
}

/// An xml id is coloured exactly where Definition would navigate from it — so a reference to a
/// record that does not exist stays grammar-coloured.
fn check_xml_id_string_tokens(main: &TokenFile) {
    check(main, 81, "'module_semantic_tokens.sem_token_record'", Some((CLASS, &[])));
    check(main, 82, "'module_semantic_tokens.no_such_record'", None);
}

/// `sem_tokens_shim` re-exports without defining, the shape `odoo/fields/__init__.py` has since
/// 18.1. The names it exposes are import variables, so without following them `PlainClass` would
/// be coloured `property` — this is the regression guard for that.
fn check_import_shim_tokens(main: &TokenFile) {
    check(main, 76, "PlainClass", Some((CLASS, &[])));
    check(main, 77, "module_level_func", Some((METHOD, &[])));
}

/// Module names resolve only inside a manifest: a dependency by directory name, and the module's
/// own name from the `name` key.
fn check_manifest_module_strings(manifest: &TokenFile) {
    check(manifest, 6, "'module_1'", Some((NAMESPACE, &[])));
    check(manifest, 3, "'Module for Semantic Tokens'", Some((NAMESPACE, &[])));
    check(manifest, 3, "'name'", None);
    check(manifest, 5, "'Test Module for Semantic Tokens'", None);
    check(manifest, 8, "'LGPL-3'", None);
    check(manifest, 10, "'data/sem_tokens_records.xml'", None);
    // A manifest dict KEY that happens to be a module's name should not get
    // coloured as if it were a module.
    check(manifest, 12, "'website'", None);
    check(manifest, 12, "'https://www.example.com'", None);
}

/// Only the arguments of a call take its context, its callee keeps the one around the call: the
/// path in the callee of `strip()` is in the `related` argument, but not its value, so no field.
fn check_call_context_tokens(calls: &TokenFile) {
    check(calls, 10, "other_id", None);
    check(calls, 10, "other_name", None);
    // A domain given to `search` by keyword is resolved as one given by position
    check(calls, 14, "other_id", Some((PROPERTY, &[])));
    check(calls, 14, "other_name", Some((PROPERTY, &[])));
    // The order of a search method colours the fields of the model searched, by keyword or by position
    check(calls, 18, "other_id", Some((PROPERTY, &[])));
    check(calls, 18, "desc", None);
    check(calls, 18, "name", Some((PROPERTY, &[])));
    check(calls, 19, "other_id", Some((PROPERTY, &[])));
    check(calls, 20, "other_name", Some((PROPERTY, &[])));
    check(calls, 22, "mirrored", None);
    // An override that takes the order in `**kwargs` or `*args`. The base method declares it
    check(calls, 33, "other_id", Some((PROPERTY, &[])));
    check(calls, 34, "name", Some((PROPERTY, &[])));
    // The domain of the other search methods colours the fields of the model searched, by position or by keyword
    check(calls, 42, "other_id", Some((PROPERTY, &[])));
    check(calls, 42, "other_name", Some((PROPERTY, &[])));
    check(calls, 43, "other_id", Some((PROPERTY, &[])));
    check(calls, 44, "other_id", Some((PROPERTY, &[])));
    check(calls, 44, "other_name", Some((PROPERTY, &[])));
    // The domain of the other methods taking one colours the fields of the model they are called on
    check(calls, 48, "other_id", Some((PROPERTY, &[])));
    check(calls, 48, "other_name", Some((PROPERTY, &[])));
    check(calls, 49, "other_id", Some((PROPERTY, &[])));
    check(calls, 50, "other_id", Some((PROPERTY, &[])));
    check(calls, 50, "other_name", Some((PROPERTY, &[])));
    // The keys of the values given to create, write or update colour the fields of the model they are
    // called on over the whole literal, as a field name, not the values
    check(calls, 58, "'name'", Some((PROPERTY, &[])));
    check(calls, 58, "'other_id'", None);
    check(calls, 59, "'other_id'", Some((PROPERTY, &[])));
    check(calls, 59, "'total'", Some((PROPERTY, &[])));
    check(calls, 60, "'name'", Some((PROPERTY, &[])));
    check(calls, 61, "'other_id'", Some((PROPERTY, &[])));
    check(calls, 62, "'total'", Some((PROPERTY, &[])));
    check(calls, 63, "'other_name'", Some((PROPERTY, &[])));
    // `write` takes no list of values, and the update of a dict names nothing
    check(calls, 65, "'name'", None);
    check(calls, 66, "'name'", None);
    // The values given by keyword name fields too
    check(calls, 70, "'name'", Some((PROPERTY, &[])));
    check(calls, 71, "'other_id'", Some((PROPERTY, &[])));
    check(calls, 72, "'total'", Some((PROPERTY, &[])));
}

/// A known value of a Selection field is an `enumMember` over the whole literal, quotes included: in
/// a dict of values, a domain leaf comparing with an equality operator, the `default` of the field,
/// or the key of a value it declares.
fn check_selection_value_tokens(selection: &TokenFile) {
    check(selection, 29, "\"a\"", Some((ENUM_MEMBER, &[])));
    check(selection, 31, "\"imported\"", Some((ENUM_MEMBER, &[])));
    check(selection, 36, "\"a\"", Some((ENUM_MEMBER, &[])));
    check(selection, 38, "\"a\"", Some((ENUM_MEMBER, &[])));
    check(selection, 22, "\"draft\"", Some((ENUM_MEMBER, &[])));
    check(selection, 12, "\"a\"", Some((ENUM_MEMBER, &[])));
    check(selection, 13, "\"a\"", Some((ENUM_MEMBER, &[])));
    // Compared or assigned
    check(selection, 43, "\"a\"", Some((ENUM_MEMBER, &[])));
    check(selection, 44, "\"a\"", Some((ENUM_MEMBER, &[])));
    check(selection, 46, "\"a\"", Some((ENUM_MEMBER, &[])));
    check(selection, 48, "\"a\"", Some((ENUM_MEMBER, &[])));
    check(selection, 49, "\"a\"", Some((ENUM_MEMBER, &[])));
    // A record of one of two models, and a plain class
    check(selection, 61, "\"a\"", Some((ENUM_MEMBER, &[])));
    check(selection, 69, "\"draft\"", Some((ENUM_MEMBER, &[])));
    // A record of either of two models, both of which have the field
    check(selection, 82, "\"x\"", Some((ENUM_MEMBER, &[])));
    check(selection, 83, "\"b\"", Some((ENUM_MEMBER, &[])));
    // Not an equality operator, values odoo-ls can't read, a label, or a constant
    check(selection, 39, "\"a\"", None);
    check(selection, 47, "\"a\"", None);
    check(selection, 32, "\"a\"", None);
    check(selection, 12, "\"A\"", None);
    check(selection, 5, "\"draft\"", None);
    // The keys of a Reference field are models
    check(selection, 19, "\"res.partner\"", Some((CLASS, &[])));
}

/// The semantic tokens of one file, next to its source lines so assertions can name an
/// identifier instead of a column.
struct TokenFile {
    path: String,
    lines: Vec<String>,
    tokens: Vec<Tok>,
}

impl TokenFile {
    fn load(session: &mut SessionInfo, path: &str) -> TokenFile {
        let tokens = semantic_tokens(session, path);
        let content = fs::read_to_string(path).unwrap_or_else(|error| panic!("unable to read {path}: {error}"));
        TokenFile { path: path.to_string(), lines: content.lines().map(str::to_string).collect(), tokens }
    }

    fn of(fixture: &Fixture, session: &mut SessionInfo) -> TokenFile {
        TokenFile { path: fixture.path.clone(), lines: fixture.lines.clone(), tokens: semantic_tokens(session, &fixture.path) }
    }
}

/// Assert what covers `needle` on `line` (1-based, as displayed in an editor): `None` when the
/// identifier must be left to the client grammar, `Some((type, modifiers))` for an exact match —
/// modifiers included, in legend order. A `None` expectation fails on any *overlapping* token, so
/// a wider one (a whole quoted string) cannot slip through.
fn check(file: &TokenFile, line: u32, needle: &str, expected: Option<(SemanticTokenType, &[SemanticTokenModifier])>) {
    let (line_index, column) = locate(file, line, needle);
    let (start, end) = (column, column + needle.len() as u32);
    let overlapping: Vec<&Tok> = file.tokens.iter()
        .filter(|tok| tok.line == line_index && tok.start < end && start < tok.start + tok.len)
        .collect();
    let found = describe(&overlapping);
    match expected {
        None => assert!(overlapping.is_empty(), "{}:{line}: expected no token on `{needle}`, found {found}", file.path),
        Some((typ, mods)) => {
            assert_eq!(overlapping.len(), 1, "{}:{line}: expected one token on `{needle}`, found {found}", file.path);
            let tok = overlapping[0];
            assert!(tok.start == start && tok.len == needle.len() as u32,
                "{}:{line}: expected a token on columns {start}..{end} of `{needle}`, found {found}", file.path);
            assert_eq!(tok.typ, typ, "{}:{line}: wrong token type on `{needle}`, found {found}", file.path);
            assert_eq!(tok.mods.as_slice(), mods, "{}:{line}: wrong token modifiers on `{needle}`, found {found}", file.path);
        }
    }
}

/// Inverts the result of `check`.
/// Useful for a bug detected but not yet fixed: it will fail when the bug is
/// fixed, so `check_todo` can be toggled to `check`.
#[allow(dead_code)]
fn check_todo(file: &TokenFile, line: u32, needle: &str, expected: Option<(SemanticTokenType, &[SemanticTokenModifier])>) {
    // Outside the catch on purpose: a fixture that drifted must fail in both cases (check and check_todo)
    locate(file, line, needle);
    if std::panic::catch_unwind(|| check(file, line, needle, expected)).is_ok() {
        panic!("{}:{line}: `{needle}` gets its expected token — toggle check_todo -> check", file.path);
    }
}

/// Like `check` with an expected token, but also accepts no token at all: for spans that may be
/// left to the grammar, as long as they are never coloured at the wrong place.
fn check_exact_or_none(file: &TokenFile, line: u32, needle: &str, expected: (SemanticTokenType, &[SemanticTokenModifier])) {
    let (line_index, start) = locate(file, line, needle);
    let end = start + needle.len() as u32;
    if file.tokens.iter().any(|tok| tok.line == line_index && tok.start < end && start < tok.start + tok.len) {
        check(file, line, needle, Some(expected));
    }
}

/// Line index and start column of `needle`, which must appear exactly once on the line — that
/// constraint is what lets the assertions above stay readable.
fn locate(file: &TokenFile, line: u32, needle: &str) -> (u32, u32) {
    let line_index = line.checked_sub(1).expect("line numbers are 1-based");
    let text = file.lines.get(line_index as usize)
        .unwrap_or_else(|| panic!("{}: line {line} is past the end of the file", file.path));
    // Columns are LSP encoding units, byte offsets are what `find` returns: equal only in ASCII.
    assert!(text.is_ascii(), "{}:{line}: test fixtures must stay ASCII, got `{text}`", file.path);
    let occurrences = text.match_indices(needle).count();
    assert_eq!(occurrences, 1, "{}:{line}: `{needle}` must appear exactly once on `{text}`", file.path);
    (line_index, text.find(needle).unwrap() as u32)
}

fn describe(tokens: &[&Tok]) -> String {
    if tokens.is_empty() {
        return "no token".to_string();
    }
    tokens.iter().map(|tok| {
        let mods: Vec<&str> = tok.mods.iter().map(|modifier| modifier.as_str()).collect();
        format!("{}..{} {}{}", tok.start, tok.start + tok.len, tok.typ.as_str(),
            if mods.is_empty() { String::new() } else { format!("+{}", mods.join("+")) })
    }).collect::<Vec<String>>().join(", ")
}
