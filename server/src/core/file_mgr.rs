use oxc::{allocator::Allocator, diagnostics::OxcDiagnostic, parser::Parser, semantic::SemanticBuilder, span::SourceType};
use oxc_linter::{ContextSubHost, ContextSubHostOptions, ModuleRecord};
use oxc::syntax::module_record::{ExportExportName, ImportImportName};
use ruff_python_ast::{ModModule, PySourceType, token::{Token, TokenKind}};
use ruff_python_parser::Parsed;
use lsp_types::{Diagnostic, DiagnosticSeverity, MessageType, NumberOrString, Position, PublishDiagnosticsParams, Range, TextDocumentContentChangeEvent, Uri};
use lsp_types::notification::{Notification, PublishDiagnostics};
use ruff_source_file::{LineIndex, OneIndexed, PositionEncoding, SourceLocation};
use rustc_hash::FxHasher;
use slotmap::{SlotMap, new_key_type};
use tracing::{error, warn};
use std::path::Path;
use crate::core::{js_arch_builder::{ImportSource, JsDeclaration, JsExportKind, JsImportKind, span_to_range}};
use crate::core::js_arch_builder::ComponentDescriptor;
use std::hash::{Hash, Hasher};
use std::str::FromStr;
use std::sync::{atomic::{AtomicBool, Ordering}, Arc, OnceLock};
use std::{fs};
use crate::utils::{HashMap, HashSet};
use crate::core::{config::{DiagnosticFilter, DiagnosticFilterPathType}, js_arch_builder, js_utils};
use crate::core::diagnostics::{create_diagnostic, DiagnosticCode, DiagnosticSetting};
use crate::core::text_document::TextDocument;
use crate::features::node_index_ast::IndexedModule;
use crate::core::symbols::symbol_keys::SourceFileKey;
use crate::threads::SessionInfo;
use crate::utils::PathSanitizer;
use crate::S;
use crate::constants::*;
use ruff_text_size::{Ranged, TextRange, TextSize};
use percent_encoding::{AsciiSet, CONTROLS};

use super::odoo::SyncOdoo;

// Global static for legacy UNC path detection
pub static LEGACY_UNC_PATHS: OnceLock<AtomicBool> = OnceLock::new();

pub fn legacy_unc_paths() -> &'static AtomicBool {
    LEGACY_UNC_PATHS.get_or_init(|| AtomicBool::new(false))
}

#[derive(Debug, PartialEq, Clone)]
pub enum NoqaInfo {
    None,
    All,
    Codes(Vec<String>),
}

pub fn combine_noqa_info(noqas: &[NoqaInfo]) -> NoqaInfo {
    let mut codes = HashSet::default();
    for noqa in noqas.iter() {
        match noqa {
            NoqaInfo::None => {},
            NoqaInfo::All => {
                return NoqaInfo::All;
            }
            NoqaInfo::Codes(c) => {
                codes.extend(c.iter().cloned());
            }
        }
    }
    NoqaInfo::Codes(codes.iter().cloned().collect())
}

/// Result of scanning a parsed module's comment tokens. See [`scan_noqa`].
struct NoqaScan {
    pub blocs: HashMap<u32, NoqaInfo>,
    pub lines: HashMap<u32, NoqaInfo>,
    pub test_comments: Vec<(u32, Vec<String>)>,
}


/// Select the ruff [`PySourceType`] for a path by extension: `.pyi` → stub,
/// `.ipynb` → notebook, everything else → regular Python.
pub fn python_source_type(path: &str) -> PySourceType {
    if path.ends_with(".pyi") {
        PySourceType::Stub
    } else if path.ends_with(".ipynb") {
        PySourceType::Ipynb
    } else {
        PySourceType::Python
    }
}

/// Parsed product of a Python source: its indexed AST plus the noqa/`# OLS`
/// directives scanned from its comments. See [`parse_python`].
#[derive(Debug)]
pub struct ParsedPython {
    pub indexed_module: Arc<IndexedModule>,
    pub noqas_blocs: HashMap<u32, NoqaInfo>,
    pub noqas_lines: HashMap<u32, NoqaInfo>,
    pub diag_test_comments: Vec<(u32, Vec<String>)>,
}

/// Parse `text_document` as Python and, unless `is_external`, scan its comments
/// for noqa/`# OLS` directives.
/// Shared by the build thread ([`FileInfo::_build_ast`]) and the pre-parse
/// workers ([`crate::core::pre_parser`])
pub fn parse_python(
    text_document: &TextDocument,
    source_type: PySourceType,
    encoding: PositionEncoding,
    test_mode: bool,
    skip_noqa_scan: bool,
) -> ParsedPython {
    let parsed = ruff_python_parser::parse_unchecked_source(text_document.contents(), source_type);
    // External files skip the noqa scan: their diagnostics are never published.
    let (noqas_blocs, noqas_lines, diag_test_comments) = if skip_noqa_scan {
        (HashMap::default(), HashMap::default(), Vec::new())
    } else {
        let scan = FileInfo::scan_noqa(&parsed, text_document.contents(), text_document, encoding, test_mode);
        (scan.blocs, scan.lines, scan.test_comments)
    };
    ParsedPython {
        indexed_module: IndexedModule::new(parsed),
        noqas_blocs,
        noqas_lines,
        diag_test_comments,
    }
}

/// Parsed product of a JS source: the OWL data extracted from it, the module
/// specifiers it imports, and its OXC diagnostics, already in LSP form. See [`parse_js`].
#[derive(Debug, Default)]
pub struct ParsedJs {
    pub component_descriptors: Vec<ComponentDescriptor>,
    /// Named declarations, for workspace symbols.
    pub decls: Vec<JsDeclaration>,
    pub imports: Vec<JsImport>,
    pub reexports: Vec<String>,
    pub syntax_diagnostics: Vec<OxcDiagnostic>,
    pub lint_diagnostics: Vec<OxcDiagnostic>,
    pub has_exports: bool,
}

impl ParsedJs {
    /// default implies `has_exports: false`
    /// It's not an odoo js module, nothing can import from it.
    fn not_an_odoo_module() -> Self {
        Self::default()
    }
}

struct ParsedJsImports {
    imports: Vec<JsImport>, 
    reexports: Vec<String>,
    exports: HashMap<String, JsExportKind>,
    import_bindings: HashMap<String, ImportSource>,
}

/// Stack size for JS parsing threads, sized for OXC recursive descent on minified libs.
pub const JS_PARSE_STACK_SIZE: usize = 8 * 1024 * 1024;

/// Parse `contents` as JS: OXC parse + semantic analysis + linter, plus the OWL
/// template refs and component descriptors [`js_arch_builder::visit_file`] extracts.
/// Vendored libs (`/static/lib/`) are cut short: one without an `@odoo-module` header is not
/// parsed at all, one with a header stops after the parse (no diagnostics).
/// Shared by the build thread ([`FileInfo::build_js_ast`]) and the pre-parse workers
/// ([`crate::core::pre_parser`]).
///
/// Everything session-dependent is left to the caller — see [`FileInfo::apply_parsed_js`].
pub fn parse_js(contents: &str, path: &str, linter: Option<&oxc_linter::Linter>) -> ParsedJs {
    // Recursive-descent parse/semantic can overflow the default stack on deeply-nested
    // ASTs (e.g. minified JS). Run on a dedicated thread with a known-large stack.
    // Callers already on such a stack (pre-parse workers) skip this and call parse_js_inner.
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(JS_PARSE_STACK_SIZE)
            .spawn_scoped(scope, || parse_js_inner(contents, path, linter))
            .expect("failed to spawn JS parsing thread")
            .join()
            .unwrap_or_default()
    })
}

/// The body of [`parse_js`], without the stack-headroom thread. Only call from a
/// thread that already has at least [`JS_PARSE_STACK_SIZE`] of stack.
pub fn parse_js_inner(contents: &str, path: &str, linter: Option<&oxc_linter::Linter>) -> ParsedJs {
    let is_lib = path.contains("/static/lib/");
    if is_lib && !js_utils::is_headed_odoo_module(contents) {
        return ParsedJs::not_an_odoo_module();
    }
    let os_path = std::path::Path::new(path);
    let source_type = SourceType::from_path(os_path).unwrap_or_default();
    let allocator = Allocator::default();
    let ret = Parser::new(&allocator, contents, source_type).parse();
    let mut syntax_diagnostics: Vec<OxcDiagnostic> = ret.diagnostics.into_vec();
    let parser_module_record = ret.module_record;

    let ParsedJsImports { imports, reexports, exports, import_bindings } =
        FileInfo::collect_js_imports(&parser_module_record);

    let program = allocator.alloc(ret.program);

    // Collect template references, component descriptors and declarations before
    // semantic analysis
    let (component_descriptors, decls) = js_arch_builder::visit_file(program, path, &exports, &import_bindings);
    // Vendored libraries are kept out of workspace symbols for the same reason they
    // are kept out of OXC diagnostics: they are not the user's code, and many are minified.
    let decls = if is_lib { vec![] } else { decls };
    let has_exports = !parser_module_record.local_export_entries.is_empty()
        || !parser_module_record.indirect_export_entries.is_empty()
        || !parser_module_record.star_export_entries.is_empty();

    // Semantic analysis and the linter exist only to produce diagnostics, and
    // a vendored lib's are dropped, so stop here for them.
    if is_lib || !syntax_diagnostics.is_empty() {
        return ParsedJs { component_descriptors, decls, imports, reexports, has_exports, syntax_diagnostics, lint_diagnostics: vec![] };
    }

    // Look for more synxtax errors
    let semantic_ret = SemanticBuilder::new_linter().build(program);
    syntax_diagnostics.extend(semantic_ret.diagnostics);

    if !syntax_diagnostics.is_empty() {
        return ParsedJs { component_descriptors, decls, imports, reexports, has_exports, syntax_diagnostics, lint_diagnostics: vec![] };
    }
    let Some(linter) = linter else {
        return ParsedJs { component_descriptors, decls, imports, reexports, has_exports, syntax_diagnostics, lint_diagnostics: vec![] };
    };
    // Look for semantic errors
    let semantic = semantic_ret.semantic;
    // Build the linter module record and context
    let module_record = Arc::new(ModuleRecord::new(os_path, &parser_module_record, &semantic));
    let context_sub_host = ContextSubHost::new(semantic, module_record, 0, ContextSubHostOptions::default());

    let messages = linter.run(os_path, vec![context_sub_host], &allocator);
    let lint_diagnostics = messages.into_iter().map(|m| m.error).collect();

    ParsedJs { component_descriptors, decls, imports, reexports, has_exports, syntax_diagnostics, lint_diagnostics }
}

/// One module specifier as written by a JS file, and where it is written. A specifier
/// requested by several statements yields one entry per statement.
#[derive(Debug, Clone)]
pub struct JsImport {
    /// The specifier verbatim, e.g. `@mail/core/store`, `./state` or `luxon`.
    pub specifier: String,
    /// Byte range of the specifier's string literal, quotes included.
    pub range: TextRange,
}

#[derive(Debug, Clone)]
pub struct JsAst {
    /// Named declarations of this JS file, for workspace symbols.
    pub js_decls: Vec<JsDeclaration>,
    /// Every module specifier this JS file imports from, verbatim as written (incl.
    /// bare `import "x"` and `export … from`), in source order.
    pub js_imports: Vec<JsImport>,
    /// The specifiers of [`Self::js_imports`] reached through a re-export — tracked apart as
    /// one of the two type-propagating edges of `core::js_import_graph`.
    pub js_reexports: Vec<String>,
    /// Whether the file has anything importable
    pub has_exports: bool,
}

#[derive(Debug, Clone)]
pub enum Ast {
    Pending,
    PythonAst(Arc<IndexedModule>),
    XmlAst,
    CsvAst,
    JsAst(JsAst),
}

impl Ast {
    /// The Python AST, if this is one. Clone the `Arc` to keep it across `&mut SessionInfo` calls
    pub fn as_py_ast(&self) -> Option<&Arc<IndexedModule>> {
        match self {
            Ast::PythonAst(py_ast) => Some(py_ast),
            _ => None,
        }
    }
    pub fn is_built(&self) -> bool {
        !matches!(self, Ast::Pending)
    }
    /// Read the AST kind for matching on type only without cloning
    pub fn kind(&self) -> AstKind {
        match self {
            Ast::Pending => AstKind::Pending,
            Ast::PythonAst(_) => AstKind::PythonAst,
            Ast::XmlAst => AstKind::XmlAst,
            Ast::CsvAst => AstKind::CsvAst,
            Ast::JsAst(_) => AstKind::JsAst,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AstKind {
    Pending,
    PythonAst,
    XmlAst,
    CsvAst,
    JsAst,
}

/// Holds the text document of a [`FileInfo`] and its AST
#[derive(Debug)]
pub struct FileInfoAst {
    pub text_hash: u64,
    pub text_document: Option<TextDocument>,
    pub ast: Ast,
}

#[derive(Debug)]
pub struct FileInfo {
    pub version: Option<i32>,
    pub uri: String,
    pub valid: bool, // indicates if the file contains syntax error or not
    pub opened: bool,
    need_push: bool,
    pub file_info_ast: FileInfoAst,
    diagnostics: HashMap<DiagnosticSource, Vec<Diagnostic>>,
    pub noqas_blocs: HashMap<u32, NoqaInfo>,
    noqas_lines: HashMap<u32, NoqaInfo>,
    diagnostic_filters: Vec<DiagnosticFilter>,

    pub diag_test_comments: Vec<(u32, Vec<String>)>, //for tests: line and list of codes
}

impl FileInfo {
    pub fn new(uri: String) -> Self {
        Self {
            version: None,
            uri,
            valid: true,
            opened: false,
            need_push: false,
            file_info_ast: FileInfoAst {
                text_hash: 0,
                text_document: None,
                ast: Ast::Pending,
            },
            diagnostics: HashMap::default(),
            noqas_blocs: HashMap::default(),
            noqas_lines: HashMap::default(),
            diagnostic_filters: Vec::new(),
            diag_test_comments: vec![],
        }
    }
    pub fn update(session: &mut SessionInfo, key: FileInfoKey, path: &str, content: Option<&[TextDocumentContentChangeEvent]>, version: Option<i32>, is_external: bool, force: bool, is_untitled: bool) -> bool {
        // update the file info with the given information.
        // path: indicates the path of the file
        // content: if content is given, it will be used to update the ast and text_rope, if not, the loading will be from the disk
        // version: if the version is provided, the file_info wil be updated only if the new version is higher.
        // -100 can be given as version number to indicates that the file has not been opened yet, and that we have to load it ourself
        // See https://github.com/Microsoft/language-server-protocol/issues/177
        // Return true if the update has been done and not discarded
        {
            let file = &mut session.file_mgr_mut()[key];
            match version {
                // -100, Set version to -100 later only if no failure occurs
                Some(-100) => if file.opened && !force {
                    // Opened files can only receive version -100 if forced, abort
                    return false;
                },
                // normal version number, we update if higher, and set to opened anyway
                Some(version) => {
                    file.opened = true;
                    if file.version.map(|v| version <= v).unwrap_or(false) && !force {
                        // If the version is not higher, we do not update the file
                        return false;
                    }
                    file.version = Some(version);
                }
                // no version provided, we update only if the file is not opened or on force
                None if file.version.is_some() && !force => return false,
                _ => {},
            }
        }
        if let Some(content) = content {
            // If we are in did open, we create a new text_document
            // I.E. we have one content change event with no range
            // See [`Odoo:handle_did_open`]
            let encoding = session.sync_odoo.encoding;
            let file = &mut session.file_mgr_mut()[key];
            if content.len() == 1 && content[0].range.is_none() {
                file.file_info_ast.text_document = Some(TextDocument::new(content[0].text.clone(), file.version.expect("Expected version on file did Open")));
            } else {
                file.file_info_ast.text_document.as_mut().unwrap().apply_changes(content, version.unwrap(), encoding);
            }
        } else if is_untitled {
            session.log_message(MessageType::ERROR, format!("Attempt to update untitled file {}, without changes", path));
            return false;
        } else {
            // A pre-parser worker thread may have already read (and for Python
            // also parsed) this file ahead of the build. If so, slot the
            // prepared payload straight in — no disk read. See
            // `crate::core::pre_parser`.
            let sanitized_path = Path::new(path).sanitize_cow();
            if let Some(preloaded) = SyncOdoo::take_preloaded(session, &sanitized_path) {
                // no need to gate on hash change: pre-parser only runs on first build
                Self::apply_preloaded(session, key, preloaded);
                if version == Some(-100) && !session.file_mgr()[key].opened {
                    session.file_mgr_mut()[key].version = Some(-100);
                }
                return true;
            }
            match fs::read_to_string(path) {
                Ok(content) => {
                    if version == Some(-100) && !session.file_mgr()[key].opened {
                        session.file_mgr_mut()[key].version = Some(-100);
                    }
                    let file = &mut session.file_mgr_mut()[key];
                    file.file_info_ast.text_document = Some(TextDocument::new(content, file.version.unwrap_or(-1)));
                },
                Err(e) => {
                    session.log_message(MessageType::ERROR, format!("Failed to read file {}, with error {}", path, e));
                    return false;
                },
            };
        }
        let (old_hash, new_hash) = {
            let file = &session.file_mgr()[key];
            let old_hash = file.file_info_ast.text_hash;
            let new_hash = hash_text_document(file.file_info_ast.text_document.as_ref().unwrap());
            (old_hash, new_hash)
        };
        if old_hash == new_hash {
            return false;
        }
        session.file_mgr_mut()[key].file_info_ast.text_hash = new_hash;
        session.file_mgr_mut()[key].clear_diagnostics();
        Self::_build_ast(session, key, is_external);
        true
    }

    pub fn _build_ast(session: &mut SessionInfo, key: FileInfoKey, is_external: bool) {
        let ext = Path::new(&session.file_mgr()[key].uri).extension().and_then(|s| s.to_str()).map(|s| s.to_string());
        match ext.as_deref() {
            Some("xml") => {
                session.file_mgr_mut()[key].file_info_ast.ast = Ast::XmlAst;
            }
            Some("csv") => {
                session.file_mgr_mut()[key].file_info_ast.ast = Ast::CsvAst;
            }
            Some("js") | Some("ts") => {
                FileInfo::build_js_ast(session, key, is_external);
            }
            _ => {
                FileInfo::build_python_ast(session, key, is_external);
            }
        }
    }

    fn build_python_ast(session: &mut SessionInfo, key: FileInfoKey, is_external: bool) {
        let source_type = python_source_type(&session.file_mgr()[key].uri);
        let parsed = {
            let file = &session.file_mgr()[key];
            parse_python(file.file_info_ast.text_document.as_ref().unwrap(), source_type, session.sync_odoo.encoding, session.sync_odoo.test_mode, is_external)
        };
        if !is_external {
            let file = &mut session.file_mgr_mut()[key];
            file.noqas_blocs = parsed.noqas_blocs;
            file.noqas_lines = parsed.noqas_lines;
            file.diag_test_comments.extend(parsed.diag_test_comments);
        }
        let (valid, diagnostics) = Self::syntax_diagnostics(session, &parsed.indexed_module.parsed);
        session.file_mgr_mut()[key].valid = valid;
        session.file_mgr_mut()[key].file_info_ast.ast = Ast::PythonAst(parsed.indexed_module);
        session.file_mgr_mut()[key].replace_diagnostics(DiagnosticSource::PY_SYNTAX, diagnostics);
    }

    /// Build the SYNTAX-step diagnostics (OLS01000) for a parsed Python module.
    /// Returns whether the module is syntactically valid along with the diagnostics.
    fn syntax_diagnostics(session: &SessionInfo, parsed: &Parsed<ModModule>) -> (bool, Vec<Diagnostic>) {
        let mut diagnostics = vec![];
        let mut valid = true;
        for error in parsed.errors().iter() {
            valid = false;
            if let Some(diagnostic_base) = create_diagnostic(session, DiagnosticCode::OLS01000, &[]) {
                diagnostics.push(Diagnostic {
                    range: Range{
                        start: Position::new(error.location.start().to_u32(), 0),
                        end: Position::new(error.location.end().to_u32(), 0)
                    },
                    message: error.error.to_string(),
                    ..diagnostic_base
                });
            }
        }
        (valid, diagnostics)
    }

    /// Slot a [`PreloadedFile`] payload produced by a background [`crate::core::pre_parser`]
    /// worker into this `FileInfo`, instead of reading (and, for Python, parsing)
    /// the file inline. For Python this mirrors the Python branch of
    /// [`Self::_build_ast`] — syntax diagnostics are built here because they
    /// depend on the session's diagnostic config.
    fn apply_preloaded(session: &mut SessionInfo, key: FileInfoKey, preloaded: PreloadedFile) {
        match preloaded {
            PreloadedFile::Python { text_hash, text_document, parsed } => {
                let (valid, diagnostics) = Self::syntax_diagnostics(session, &parsed.indexed_module.parsed);
                {
                    let file = &mut session.file_mgr_mut()[key];
                    file.valid = valid;
                    file.noqas_blocs = parsed.noqas_blocs;
                    file.noqas_lines = parsed.noqas_lines;
                    file.diag_test_comments = parsed.diag_test_comments;
                }
                {
                    let fia = &mut session.file_mgr_mut()[key].file_info_ast;
                    fia.text_hash = text_hash;
                    fia.text_document = Some(text_document);
                    fia.ast = Ast::PythonAst(parsed.indexed_module);
                }
                session.file_mgr_mut()[key].replace_diagnostics(DiagnosticSource::PY_SYNTAX, diagnostics);
            }
            PreloadedFile::DataFile { text_hash, text_document, ast } => {
                let fia = &mut session.file_mgr_mut()[key].file_info_ast;
                fia.text_hash = text_hash;
                fia.text_document = Some(text_document);
                fia.ast = ast;
            }
            PreloadedFile::Js { text_hash, text_document, parsed } => {
                {
                    let fia = &mut session.file_mgr_mut()[key].file_info_ast;
                    fia.text_hash = text_hash;
                    fia.text_document = Some(text_document);
                }
                FileInfo::apply_parsed_js(session, key, parsed);
            }
        }
    }

    fn build_js_ast(session: &mut SessionInfo, key: FileInfoKey, _is_external: bool) {
        let parsed = {
            let contents = session.file_mgr()[key].file_info_ast.text_document.as_ref().unwrap().contents();
            parse_js(contents, &session.file_mgr()[key].uri, session.sync_odoo.oxlinter.as_deref())
        };
        FileInfo::apply_parsed_js(session, key, parsed);
    }

    /// Store a [`ParsedJs`] on this `FileInfo` and feed the OWL maps with it. This is
    /// the session-dependent half of a JS build: it runs on the build thread whether
    /// the file was parsed inline ([`Self::build_js_ast`]) or by a pre-parse worker
    /// ([`Self::apply_preloaded`]), so `js_arch_builder::build` keeps seeing files in
    /// build order either way.
    fn apply_parsed_js(session: &mut SessionInfo, key: FileInfoKey, parsed: ParsedJs) {
        session.sync_odoo.component_mgr.index_file(&session.file_mgr()[key].uri.clone(), parsed.component_descriptors);
        session.file_mgr_mut()[key].file_info_ast.ast = Ast::JsAst(JsAst {
            js_decls: parsed.decls,
            js_imports: parsed.imports,
            js_reexports: parsed.reexports,
            has_exports: parsed.has_exports,
        });
        let uri = FileMgr::pathname2uri(&session.file_mgr()[key].uri);
        let to_lsp_diag = |diags: Vec<OxcDiagnostic>|
            diags.iter().flat_map(|d| js_utils::oxc_diagnostic_to_lsp_diagnostic(d, &uri)).collect();
        session.file_mgr_mut()[key].replace_diagnostics(DiagnosticSource::JS_OXC_SYNTAX, to_lsp_diag(parsed.syntax_diagnostics));
        session.file_mgr_mut()[key].replace_diagnostics(DiagnosticSource::JS_OXC_LINT, to_lsp_diag(parsed.lint_diagnostics));
    }

    fn collect_js_imports(parser_module_record: &oxc::syntax::module_record::ModuleRecord) -> ParsedJsImports {
        let mut imports: Vec<JsImport> = parser_module_record.requested_modules
            .iter()
            .flat_map(|(spec, requests)| requests.iter().map(|request| JsImport {
                specifier: spec.into_string(),
                range: span_to_range(request.span), 
            }))
            .collect();
        // Sort by source order
        imports.sort_by_key(|import| import.range.start());
        let mut reexports: Vec<String> = parser_module_record.indirect_export_entries
            .iter()
            .chain(parser_module_record.star_export_entries.iter())
            .filter_map(|entry| entry.module_request.as_ref())
            .map(|request| request.name.as_str().to_string())
            .collect();
        reexports.sort();
        reexports.dedup();

        // Local class name → how the module exports it. A renamed export
        // (`export { Foo as Bar }`) stays `None` so it falls back to a shim.
        let mut exports: HashMap<String, JsExportKind> = HashMap::default();
        for entry in parser_module_record.local_export_entries.iter() {
            let Some(local) = entry.local_name.name() else { continue };
            let kind = match &entry.export_name {
                ExportExportName::Default(_) => JsExportKind::Default,
                ExportExportName::Name(n) if n.name.as_str() == local.as_str() => {
                    JsExportKind::Named
                }
                _ => continue,
            };
            exports.insert(local.as_str().to_string(), kind);
        }

        // Local binding name -> what it points at. `import_name` matches the source,
        // `local_name` is the alias. (`import { cat as tiger } from "specifier"`).
        let mut import_bindings: HashMap<String, ImportSource> = HashMap::default();
        for entry in parser_module_record.import_entries.iter() {
            if entry.is_type {
                continue;
            }
            let kind = match &entry.import_name {
                ImportImportName::Name(n) => JsImportKind::Named(n.name.as_str().to_string()),
                ImportImportName::Default(_) => JsImportKind::Default,
                // not needed for our only use case: resolving an `extends imported_name`
                ImportImportName::NamespaceObject => continue,
            };
            import_bindings.insert(
                entry.local_name.name.as_str().to_string(),
                ImportSource { specifier: entry.module_request.name.as_str().to_string(), kind },
            );
        }

        ParsedJsImports { imports, reexports, exports, import_bindings }
    }

    /* if ast has been set to none to lower memory usage, try to reload it */
    pub fn prepare_ast(session: &mut SessionInfo, key: FileInfoKey) {
        let file = &mut session.file_mgr_mut()[key];
        if file.file_info_ast.text_document.is_none() { //can already be set in xml files
            match fs::read_to_string(&file.uri) {
                Ok(content) => {
                    file.file_info_ast.text_document = Some(TextDocument::new(content, file.version.unwrap_or(-1)));
                },
                Err(_) => {
                    return;
                },
            };
        }
        file.file_info_ast.text_hash = hash_text_document(file.file_info_ast.text_document.as_ref().unwrap());
        let is_external = session.ep_mgr().is_public_only_path(&session.file_mgr()[key].uri);
        FileInfo::_build_ast(session, key, is_external);
    }

    /// Scan a parsed module's comment tokens for `noqa` directives and (in test mode)
    /// `# OLS` test-expectation comments.
    fn scan_noqa(
        parsed_module: &Parsed<ModModule>,
        source: &str,
        text_document: &TextDocument,
        encoding: PositionEncoding,
        parse_test_comments: bool,
    ) -> NoqaScan {
        fn add_noqa_bloc(blocs: &mut HashMap<u32, NoqaInfo>, index: u32, noqa: NoqaInfo) {
            if let Some(existing) = blocs.remove(&index) {
                blocs.insert(index, combine_noqa_info(&[existing, noqa]));
            } else {
                blocs.insert(index, noqa);
            }
        }
        let mut blocs: HashMap<u32, NoqaInfo> = HashMap::default();
        let mut lines: HashMap<u32, NoqaInfo> = HashMap::default();
        let mut test_comments: Vec<(u32, Vec<String>)> = Vec::new();
        let mut is_first_expr: bool = true;
        let mut noqa_to_add = None;
        let mut previous_token: Option<&Token> = None;
        for token in parsed_module.tokens().iter() {
            match token.kind() {
                TokenKind::Comment => {
                    let text = &source[token.range()];
                    if text.starts_with("#noqa") || text.starts_with("# noqa") || text.starts_with("# odools: noqa") {
                        let after_noqa = text.split("noqa").nth(1);
                        if let Some(after_noqa) = after_noqa {
                            let mut codes = vec![];
                            for code in after_noqa.split(|c: char| c == ',' || c.is_whitespace() || c == ':') {
                                let code = code.trim();
                                if !code.is_empty() {
                                    codes.push(code.to_string());
                                }
                            }
                            if !codes.is_empty() {
                                noqa_to_add = Some(NoqaInfo::Codes(codes));
                            } else {
                                noqa_to_add = Some(NoqaInfo::All);
                            }
                            let source_location = text_document.index().source_location(token.start(), text_document.contents(), encoding);
                            if let Some(previous_token) = previous_token {
                                let prev_location = text_document.index().source_location(previous_token.start(), text_document.contents(), encoding);
                                if prev_location.line == source_location.line {
                                    lines.insert(source_location.line.to_zero_indexed() as u32, noqa_to_add.unwrap());
                                    noqa_to_add = None;
                                    continue;
                                }
                            }
                            if is_first_expr {
                                add_noqa_bloc(&mut blocs, 0, noqa_to_add.unwrap());
                                noqa_to_add = None;
                            }
                        }
                    }
                    if parse_test_comments
                        && (text.starts_with("#OLS") || text.starts_with("# OLS")) {
                            let codes = text.split(",").map(|s| s.trim().trim_start_matches('#').trim().to_string()).collect::<Vec<String>>();
                            let source_location = text_document.index().source_location(token.start(), text_document.contents(), encoding);
                            test_comments.push((source_location.line.to_zero_indexed() as u32, codes));
                        }
                },
                TokenKind::Class | TokenKind::Def => {
                    if noqa_to_add.is_some() {
                        add_noqa_bloc(&mut blocs, token.range().start().to_u32(), noqa_to_add.unwrap());
                        noqa_to_add = None;
                    }
                }
                TokenKind::NonLogicalNewline => {}
                _ => {
                    is_first_expr = false
                }
            }
            previous_token = Some(token);
        }
        NoqaScan { blocs, lines, test_comments }
    }

    pub fn replace_diagnostics(&mut self, step: DiagnosticSource, diagnostics: Vec<Diagnostic>) {
        self.need_push = true;
        self.diagnostics.insert(step, diagnostics);
    }

    pub fn update_validation_diagnostics(&mut self, diagnostics: HashMap<DiagnosticSource, Vec<Diagnostic>>) {
        self.need_push = true;
        for (key, value) in diagnostics {
            self.diagnostics.entry(key).or_default().extend(value);
        }
    }

    pub fn clear_diagnostics(&mut self) {
        self.need_push = true;
        self.diagnostics.clear();
    }

    fn update_range(&self, mut diagnostic: Diagnostic, encoding: PositionEncoding) -> Diagnostic {
        diagnostic.range.start = self.offset_to_position(diagnostic.range.start.line, encoding);
        diagnostic.range.end = self.offset_to_position(diagnostic.range.end.line, encoding);
        if let Some(ref mut related_information) = diagnostic.related_information {
            for related in related_information.iter_mut() {
                related.location.range.start = self.offset_to_position(related.location.range.start.line, encoding);
                related.location.range.end = self.offset_to_position(related.location.range.end.line, encoding);
            }
        }
        diagnostic
    }
    pub fn update_diagnostic_filters(session: &mut SessionInfo, key: FileInfoKey) {
        let uri = session.file_mgr()[key].uri.clone();
        let filters = session.sync_odoo.config.diagnostic_filters().iter().filter(|filter| {
            match filter.path_type {
                DiagnosticFilterPathType::In => {
                    filter.paths.iter().any(|p| p.matches(&uri))
                }
                DiagnosticFilterPathType::NotIn => {
                    !filter.paths.iter().any(|p| p.matches(&uri))
                }
            }
        }).cloned().collect::<Vec<_>>();
        session.file_mgr_mut()[key].diagnostic_filters = filters;
    }

    fn js_diagnostics(&self) -> Vec<Diagnostic> {
        // If there are syntax diagnostics, we only send the ones from OXC, to be less noisy
        if let Some(syntax_diags) = self.diagnostics.get(&DiagnosticSource::JS_OXC_SYNTAX)
            && !syntax_diags.is_empty()
        {
            return syntax_diags.clone();
        }
        let mut diagnostics = vec![];
        diagnostics.extend(self.diagnostics.get(&DiagnosticSource::JS_OXC_LINT).cloned().unwrap_or_default());
        diagnostics.extend(self.diagnostics.get(&DiagnosticSource::JS_VALIDATION).cloned().unwrap_or_default());
        // Filter out tsserver diagnostics that are covered by oxc
        for source in [
            DiagnosticSource::JS_TSSERVER_SYNTAX,
            DiagnosticSource::JS_TSSERVER_SEMANTIC,
            DiagnosticSource::JS_TSSERVER_SUGGESTION,
        ] {
            let Some(source_diags) = self.diagnostics.get(&source) else { continue };
            for diagnostic in source_diags {
                let Some(NumberOrString::String(code)) = &diagnostic.code else { continue };
                if TSSERVER_DIAGS_COVERED_BY_OXC.contains(&code.as_str()) { continue }
                diagnostics.push(diagnostic.clone());
            }
        }
        diagnostics
    }

    pub fn publish_diagnostics(session: &mut SessionInfo, key: FileInfoKey) {
        if session.file_mgr()[key].need_push {
            let mut all_diagnostics = Vec::new();
            {
                let file = &session.file_mgr()[key];
                let is_js = file.file_info_ast.ast.kind() == AstKind::JsAst;
                let diagnostics = if is_js {
                    Self::js_diagnostics(file)
                } else {
                    file.diagnostics.values().flatten().cloned().collect::<Vec<_>>()
                };

                'diagnostics: for d in diagnostics {
                    //check noqa lines
                    let updated = file.update_range(d, session.sync_odoo.encoding);
                    let updated_line = updated.range.start.line;
                    if let Some(noqa_line) = file.noqas_lines.get(&updated_line) {
                        match noqa_line {
                            NoqaInfo::None => {},
                            NoqaInfo::All => {
                                continue;
                            }
                            NoqaInfo::Codes(codes) => {
                                match &updated.code {
                                    None => {continue;},
                                    Some(NumberOrString::Number(n)) => {
                                        if codes.contains(&n.to_string()) {
                                            continue;
                                        }
                                    },
                                    Some(NumberOrString::String(s)) => {
                                        if codes.contains(s) {
                                            continue;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    for filter in file.diagnostic_filters.iter() {
                        if !filter.codes.is_empty(){
                            // we pass the filter if we do not have code, or does it not match the filter
                            let Some(updated_code) = &updated.code else {
                                continue;
                            };
                            let updated_code = match updated_code {
                                NumberOrString::Number(n) => n.to_string(),
                                NumberOrString::String(s) => s.clone(),
                            };
                            if !filter.codes.iter().any(|re| re.is_match(&updated_code)) {
                                continue;
                            }
                        }
                        if !filter.types.is_empty() {
                            // we pass the filter if we do not have severity, or does it not match the filter
                            let Some(severity) = &updated.severity else {
                                continue;
                            };
                            if !filter.types.iter().any(|t| {
                                matches!(
                                    (t, severity),
                                    (DiagnosticSetting::Error, &DiagnosticSeverity::ERROR)
                                        | (DiagnosticSetting::Warning, &DiagnosticSeverity::WARNING)
                                        | (DiagnosticSetting::Info, &DiagnosticSeverity::INFORMATION)
                                        | (DiagnosticSetting::Hint, &DiagnosticSeverity::HINT)
                                )
                            }) {
                                continue;
                            }
                        }
                        continue 'diagnostics;
                    }
                    all_diagnostics.push(updated);
                }
            }
            let file = &session.file_mgr()[key];
            session.send_notification(PublishDiagnostics::METHOD, PublishDiagnosticsParams{
                uri: FileMgr::pathname2uri(&file.uri),
                diagnostics: all_diagnostics,
                version: file.version,
            });
            session.file_mgr_mut()[key].need_push = false;
        }
    }

    fn offset_to_position_with_text_document(text_document: &TextDocument, offset: u32, encoding: PositionEncoding) -> Position {
        offset_to_position_with_line_index(text_document.index(), text_document.contents(), offset as usize, encoding)
    }

    fn try_offset_to_position_with_text_document(text_document: &TextDocument, offset: u32, encoding: PositionEncoding) -> Option<Position> {
        let location = text_document.index().source_location(offset.into(), text_document.contents(), encoding);
        let line = u32::try_from(location.line.to_zero_indexed()).ok()?;
        let character = u32::try_from(location.character_offset.to_zero_indexed()).ok()?;
        Some(Position::new(line, character))
    }

    pub fn offset_to_position(&self, offset: u32, encoding: PositionEncoding) -> Position {
        FileInfo::offset_to_position_with_text_document(self.file_info_ast.text_document.as_ref().expect("no text_document provided"), offset, encoding)
    }

    fn try_offset_to_position(&self, offset: u32, encoding: PositionEncoding) -> Option<Position> {
        FileInfo::try_offset_to_position_with_text_document(self.file_info_ast.text_document.as_ref()?, offset, encoding)
    }

    pub fn text_range_to_range(&self, range: TextRange, encoding: PositionEncoding) -> Range {
        Range {
            start: self.offset_to_position(range.start().to_usize() as u32, encoding),
            end: self.offset_to_position(range.end().to_usize() as u32, encoding)
        }
    }

    pub fn try_text_range_to_range(&self, range: TextRange, encoding: PositionEncoding) -> Option<Range> {
        Some(Range {
            start: self.try_offset_to_position(range.start().to_usize() as u32, encoding)?,
            end: self.try_offset_to_position(range.end().to_usize() as u32, encoding)?
        })
    }

    pub fn std_range_to_range(&self, range: &std::ops::Range<usize>, encoding: PositionEncoding) -> Range {
        Range {
            start: self.offset_to_position(range.start as u32, encoding),
            end: self.offset_to_position(range.end as u32, encoding)
        }
    }

    fn position_to_offset_with_text_document(text_document: &TextDocument, line: u32, char: u32, encoding: PositionEncoding) -> usize {
        position_to_offset_with_line_index(text_document.index(), text_document.contents(), line, char, encoding)
    }

    pub fn position_to_offset(&self, line: u32, char: u32, encoding: PositionEncoding) -> usize {
        FileInfo::position_to_offset_with_text_document(self.file_info_ast.text_document.as_ref().expect("no text_document provided"), line, char, encoding)
    }

    /// Returns the offset of the end of the line preceding the line that `offset` is on
    /// (excluding the newline character), using the document's `LineIndex`.
    pub fn prev_line_end(&self, offset: TextSize) -> Option<TextSize> {
        let td = self.file_info_ast.text_document.as_ref()?;
        let index = td.index();
        let line = index.line_index(offset);
        let prev_line = line.checked_sub(OneIndexed::new(1).unwrap()).unwrap_or(line);
        let contents = td.contents();
        let end = index.line_end(prev_line, contents);
        let line_text = &contents[..end.to_usize()];
        let newline_len = if line_text.ends_with("\r\n") { 2 } else if line_text.ends_with('\n') || line_text.ends_with('\r') { 1 } else { 0 };
        Some(end - TextSize::from(newline_len))
    }
}

new_key_type! {
    pub struct FileInfoKey;
}

#[derive(Debug)]
pub struct FileMgr {
    files: HashMap<String, FileInfoKey>,
    untitled_files: HashMap<String, FileInfoKey>, // key: untitled URI or unique name
    workspace_folders: HashSet<(String, Uri)>,
    file_arena: SlotMap<FileInfoKey, FileInfo>,
}

impl Default for FileMgr {
    fn default() -> Self {
        Self::new()
    }
}

impl std::ops::Index<FileInfoKey> for FileMgr {
    type Output = FileInfo;
    fn index(&self, k: FileInfoKey) -> &FileInfo {
        &self.file_arena[k]
    }
}

impl std::ops::IndexMut<FileInfoKey> for FileMgr {
    fn index_mut(&mut self, k: FileInfoKey) -> &mut FileInfo {
        &mut self.file_arena[k]
    }
}

/// Characters percent-encoded within a single path segment (in addition to the C0 controls
/// and DEL already covered by [`CONTROLS`]) when building a `file://` URI from a raw
/// filesystem path in [`FileMgr::try_pathname2uri`].
///
/// These are characters that are valid in filenames but that either:
/// - are disallowed unescaped in an RFC 3986 path segment (`[` `]` `^` `` ` `` `|` `{` `}` `<` `>` `"` ` `),
///   which `lsp_types::Uri` enforces strictly (unlike `url::Url`, which follows the more
///   permissive WHATWG URL Standard and leaves them raw), or
/// - would otherwise be misparsed as URL structure rather than literal path content: an
///   unescaped `?` or `#` starts a query/fragment (silently truncating the path), a lone `%`
///   not followed by two hex digits is an invalid percent-escape, and `\` is treated as a
///   segment separator by `url::Url` even outside of Windows/UNC paths (see the `\`-to-`/`
///   normalization in `try_pathname2uri`, which runs first for the paths where `\` really is
///   a separator).
const PATH_SEGMENT_ENCODE_SET: &AsciiSet = &CONTROLS
    .add(b' ').add(b'"').add(b'#').add(b'%').add(b'<').add(b'>').add(b'?')
    .add(b'[').add(b']').add(b'^').add(b'`').add(b'{').add(b'|').add(b'}').add(b'\\');

impl FileMgr {

    pub fn new() -> Self {
        Self {
            files: HashMap::default(),
            untitled_files: HashMap::default(),
            workspace_folders: HashSet::default(),
            file_arena: SlotMap::with_key(),
        }
    }

    pub fn add_or_get_file_info(&mut self, uri: String, is_untitled: bool) -> FileInfoKey {
        let entry = if is_untitled {
            self.untitled_files.entry(uri.to_string())
        } else {
            self.files.entry(uri.to_string())
        };
        *entry.or_insert_with(|| self.file_arena.insert(FileInfo::new(uri)))
    }

    /// Private to keep deletion safe and localized
    fn drop_file_info(&mut self, file_info: FileInfoKey) {
        self.file_arena.remove(file_info);
    }

    fn clear_file_infos(&mut self) {
        self.file_arena.clear();
    }

    #[allow(non_snake_case)]
    pub fn textRange_to_temporary_Range(range: &TextRange) -> Range {
        Range::new(
            Position::new(range.start().to_u32(), 0),
            Position::new(range.end().to_u32(), 0))
    }

    pub fn get_file_info(&self, path: &str) -> Option<FileInfoKey> {
        if Self::is_untitled(path) {
            self.untitled_files.get(path).cloned()
        } else {
            self.files.get(path).cloned()
        }
    }

    pub fn iter_file_keys(&self) -> impl Iterator<Item = &FileInfoKey> {
        self.files.values()
    }

    pub fn contains_path(&self, path: &str) -> bool {
        if Self::is_untitled(path) {
            self.untitled_files.contains_key(path)
        } else {
            self.files.contains_key(path)
        }
    }

    pub fn text_range_to_range(session: &mut SessionInfo, path: &str, range: TextRange) -> Range {
        let file = if Self::is_untitled(path) {
            session.file_mgr().untitled_files.get(path)
        } else {
            session.file_mgr().files.get(path)
        };
        if let Some(&file) = file {
            if session.file_mgr()[file].file_info_ast.text_document.is_none() {
                FileInfo::prepare_ast(session, file);
            }
            return session.file_mgr()[file].text_range_to_range(range, session.sync_odoo.encoding);
        }
        // For untitled, never try to read from disk
        if Self::is_untitled(path) {
            session.log_message(MessageType::ERROR, format!("Untitled file {} not found in memory", path));
            return Range::default();
        }
        //file not in cache, let's load text_document on the fly
        match fs::read_to_string(path) {
            Ok(content) => {
                let text_document = TextDocument::new(content, -1);
                return Range {
                    start: FileInfo::offset_to_position_with_text_document(&text_document, range.start().into(), session.sync_odoo.encoding),
                    end: FileInfo::offset_to_position_with_text_document(&text_document, range.end().into(), session.sync_odoo.encoding)
                };
            },
            Err(_) => session.log_message(MessageType::ERROR, format!("Failed to read file {}", path))
        };
        Range::default()
    }


    pub fn std_range_to_range(session: &mut SessionInfo, path: &str, range: &std::ops::Range<usize>) -> Range {
        let file = if Self::is_untitled(path) {
            session.file_mgr().untitled_files.get(path)
        } else {
            session.file_mgr().files.get(path)
        };
        if let Some(&file) = file {
            if session.file_mgr()[file].file_info_ast.text_document.is_none() {
                FileInfo::prepare_ast(session, file);
            }
            return session.file_mgr()[file].std_range_to_range(range, session.sync_odoo.encoding);
        }
        // For untitled, never try to read from disk
        if Self::is_untitled(path) {
            session.log_message(MessageType::ERROR, format!("Untitled file {} not found in memory", path));
            return Range::default();
        }
        //file not in cache, let's load text_document on the fly
        match fs::read_to_string(path) {
            Ok(content) => {
                let text_document = TextDocument::new(content, -1);
                return Range {
                    start: FileInfo::offset_to_position_with_text_document(&text_document, range.start as u32, session.sync_odoo.encoding),
                    end: FileInfo::offset_to_position_with_text_document(&text_document, range.end as u32, session.sync_odoo.encoding)
                };
            },
            Err(_) => session.log_message(MessageType::ERROR, format!("Failed to read file {}", path))
        };
        Range::default()
    }

    /// Returns true if the path/uri is an untitled (in-memory) file.
    /// by convention, untitled files start with "untitled:".
    pub fn is_untitled(path: &str) -> bool {
        path.starts_with("untitled:")
    }

    pub fn update_file_info(session: &mut SessionInfo, uri: &str, content: Option<&[TextDocumentContentChangeEvent]>, version: Option<i32>, force: bool) -> (bool, FileInfoKey) {
        let is_untitled = Self::is_untitled(uri);
        let is_new = if is_untitled { !session.file_mgr().untitled_files.contains_key(uri) } else { !session.file_mgr().files.contains_key(uri) };
        let file_key = session.file_mgr_mut().add_or_get_file_info(uri.to_string(), is_untitled);
        if is_new {
            FileInfo::update_diagnostic_filters(session, file_key);
        }
        //Do not modify the file if a version is not given but the file is opened
        let mut updated: bool = false;
        if (version.is_some() && version.unwrap() != -100) || !session.file_mgr()[file_key].opened || force {
            let is_external = session.ep_mgr().is_public_only_path(uri);
            updated = FileInfo::update(session, file_key, uri, content, version, is_external, force, is_untitled);
        }
        (updated, file_key)
    }

    /// Get the cached file info for `symbol`, recreating it from disk if it was
    /// evicted from the cache. The `bool` is false if that recreate attempt
    /// failed to load real content (e.g. the file doesn't exist) - the
    /// returned `FileInfo` is still a valid, usable (if empty) entry either
    /// way. Callers that require actual content should check the flag and
    /// treat a failure as invalid/pending; callers that can tolerate an
    /// absent file (e.g. arch building a module that has no `__init__.py`)
    /// can ignore it.
    pub fn get_or_recreate_file_info(session: &mut SessionInfo, symbol: SourceFileKey) -> (FileInfoKey, bool) {
        let path = session.sync_odoo.symbol_table.file_path(symbol).to_string();
        let maybe_file_info = session.file_mgr().get_file_info(&path);
        match maybe_file_info {
            Some(file_info_key) => (file_info_key, true),
            None => {
                let (loaded, file_info_key) = Self::update_file_info(session, &path, None, Some(-100), true);
                if !loaded {
                    warn!("File info not found for {} at path {}", session.sync_odoo.symbol_table.name(symbol), path);
                }
                (file_info_key, loaded)
            }
        }
    }

    pub fn update_all_file_diagnostic_filters(session: &mut SessionInfo) {
        let file_keys = session.file_mgr().files.values().copied().collect::<Vec<_>>();
        for key in file_keys {
            FileInfo::update_diagnostic_filters(session, key);
        }
    }

    /// Deletes all files that match the given URI or are in its subdirectories.
    /// Note: FileInfoKeys will become invalid after deletion.
    pub fn delete_path_recursive(session: &mut SessionInfo, uri: &str) {
        //delete all files that are the uri or in subdirectory
        let matching_keys: Vec<String> = session.file_mgr_mut().files.keys().filter(|&k| Path::new(k).starts_with(uri)).cloned().collect();
        let publish_diagnostics = SyncOdoo::is_in_workspace_or_entry(session, uri);
        for key in matching_keys {
            Self::delete_entry_by_path(session, &key, publish_diagnostics);
        }
    }

    /// Deletes only the file with the exact URI, not files in subdirectories.
    /// Note: FileInfoKeys will become invalid after deletion.
    pub fn delete_file_path(session: &mut SessionInfo, uri: &str) -> bool{
        Self::delete_entry_by_path(session, uri, SyncOdoo::is_in_workspace_or_entry(session, uri))
    }

    fn delete_entry_by_path(session: &mut SessionInfo, file_path: &str, publish_diagnostics: bool) -> bool{
        let file_mgr = session.file_mgr();
        let Some(file_info) = file_mgr.get_file_info(file_path) else {
            return false;
        };
        if file_mgr[file_info].opened {
            // Do not delete an opened file's cache; handle_did_close decides whether to clear it on close.
            return false;
        }
        Self::delete_entry(session, file_path, file_info, publish_diagnostics)
    }

    pub fn delete_entry_by_key(session: &mut SessionInfo, file_info: FileInfoKey, publish_diagnostics: bool) -> bool{
        let file_mgr = session.file_mgr();
        if file_mgr[file_info].opened {
            return false;
        }
        let file_path = &file_mgr[file_info].uri.clone();
        Self::delete_entry(session, file_path, file_info, publish_diagnostics)
    }

    /// Helper for delete_path and delete_file_path
    ///
    /// Keyed by file_path, and deletes the corresponding FileInfo and clears diagnostics if necessary.
    fn delete_entry(session: &mut SessionInfo, file_path: &str, file_info: FileInfoKey, publish_diagnostics: bool) -> bool{
        if Self::is_untitled(file_path){
            session.file_mgr_mut().untitled_files.remove(file_path);
        } else {
            session.file_mgr_mut().files.remove(file_path);
            if publish_diagnostics {
                session.file_mgr_mut()[file_info].clear_diagnostics();
                FileInfo::publish_diagnostics(session, file_info);
            }
        }
        session.file_mgr_mut().drop_file_info(file_info);
        session.sync_odoo.component_mgr.forget_file(file_path);
        true
    }

    pub fn clear(session: &mut SessionInfo) {
        let files = session.file_mgr().files.values().copied().collect::<Vec<_>>();
        for file in files {
            let file_mgr = session.file_mgr();
            if !file_mgr.is_in_workspace(&file_mgr[file].uri) {
                continue;
            }
            let mut found = false;
            for &entry in session.sync_odoo.entry_point_mgr.custom_entry_points().iter() {
                if file_mgr[file].uri == session.sync_odoo.entry_point_mgr[entry].path() {
                    found = true;
                    break;
                }
            }
            if !found {
                continue;
            }
            session.file_mgr_mut()[file].clear_diagnostics();
            FileInfo::publish_diagnostics(session, file);
        }
        session.file_mgr_mut().clear_file_infos();
        session.file_mgr_mut().files.clear();
        session.file_mgr_mut().untitled_files.clear();
    }

    /// Add workspace folder by name and uri
    /// Same format as received from the client
    pub fn add_workspace_folder(&mut self, name: String, uri: Uri) {
        self.workspace_folders.insert((name, uri));
    }

    /// Remove workspace folder by name and uri
    /// Same format as received from the client
    pub fn remove_workspace_folder(&mut self, name: String, uri: Uri) {
        self.workspace_folders.remove(&(name, uri));
    }

    pub fn get_workspace_folders(&self) -> &HashSet<(String, Uri)> {
        &self.workspace_folders
    }

    /// Get workspace folders with sanitized path strings instead of URIs
    pub fn get_processed_workspace_folders(&self) -> HashSet<(String, String)> {
        self.workspace_folders.iter().map(|(name, uri)| {
            (name.clone(), FileMgr::uri2pathname(uri.as_str()))
        }).collect()
    }

    /// Get a map of workspace folder name to sanitized path string
    /// of only unique workspace names, repeated names are skipped
    pub fn get_unique_workspace_folders(&self) -> HashMap<String, String> {
        let mut visited_names= HashSet::default();
        let mut unique_folders = HashMap::default();
        for (name, uri) in self.workspace_folders.iter() {
            if visited_names.insert(name.clone()) {
                unique_folders.insert(name.clone(), FileMgr::uri2pathname(uri.as_str()));
            } else {
                unique_folders.remove(name);
                warn!("Workspace folder name '{}' is not unique, skipping it for unique workspace folder retrieval", name);
            }
        }
        unique_folders
    }

    pub fn is_in_workspace(&self, path: &str) -> bool {
        self.workspace_folders.iter().any(|(_, uri)| path.starts_with(&FileMgr::uri2pathname(uri.as_str())))
    }

    pub fn pathname2uri(s: &str) -> lsp_types::Uri {
        Self::try_pathname2uri(s).unwrap_or_else(|err| panic!("unable to transform pathname to uri: {s}, {}", err))
    }

    pub fn try_pathname2uri(s: &str) -> Result<lsp_types::Uri, String> {
        let pre_uri = if s.starts_with("untitled:"){
            s.to_string()
        } else {
            let mut slash = "";
            if cfg!(windows) {
                slash = "/";
            }
            // If the path starts with \\\\, we want to remove it and also set slash to empty string
            // Such that we have file://wsl.localhost/<path> for example
            // For normal paths we do want file:///C:/...
            // For some editors like PyCharm they use the legacy windows UNC urls so we have file:////wsl.localhost/<path>
            let (replaced, unc) = if s.starts_with("\\\\") {
                slash = "";
                (s.replacen("\\\\", "", 1), true)
            } else {
                (s.to_string(), false)
            };
            // '\' is the path separator for Windows drive paths and for the remainder of a
            // UNC path (e.g. "wsl.localhost\Ubuntu\home\..."); normalize it to '/' before
            // percent-encoding so it's treated as a segment separator rather than literal
            // content to escape.
            let replaced = if cfg!(windows) || unc {
                replaced.replace('\\', "/")
            } else {
                replaced
            };
            // Percent-encode each path segment ourselves instead of relying on url::Url's own
            // encoding: see PATH_SEGMENT_ENCODE_SET for why that isn't sufficient on its own.
            let encoded = replaced.split('/')
                .map(|segment| percent_encoding::utf8_percent_encode(segment, PATH_SEGMENT_ENCODE_SET).to_string())
                .collect::<Vec<_>>()
                .join("/");
            // Use legacy UNC flag to determine if we need four slashes
            match url::Url::parse(&format!("file://{}{}", slash, encoded)) {
                Ok(pre_uri) => {
                    let pre_uri = pre_uri.to_string();
                    if unc && legacy_unc_paths().load(Ordering::Relaxed){
                        pre_uri.replace("file://", "file:////")
                    } else {
                        pre_uri
                    }
                },
                Err(err) => return Err(err.to_string())
            }
        };
        lsp_types::Uri::from_str(&pre_uri).map_err(|err| err.to_string())
    }

    pub fn uri2pathname(s: &str) -> String {
        // Detect legacy UNC path (file:////)
        if s.starts_with("file:////") {
            legacy_unc_paths().store(true, Ordering::Relaxed);
        }
        let str_repr = s.replace("file:////", "file://");
        match url::Url::parse(&str_repr) {
            Ok(url) => {
                match url.to_file_path() {
                    Ok(path) => path.sanitize(),
                    Err(_) => {
                        error!("Unable to convert url to file path: {s}");
                        S!(s)
                    }
                }
            },
            Err(err) => {
                error!("Unable to parse uri: {s}, {}", err);
                S!(s)
            }
        }
    }
}

/// A file pre-loaded by a background [`crate::core::pre_parser`] worker thread,
/// ready to be slotted into a [`FileInfo`] by the build thread without re-reading
/// or re-parsing it from disk. See [`FileInfo::apply_preloaded`].
#[derive(Debug)]
pub enum PreloadedFile {
    /// A fully-parsed Python source: the worker ran read + ruff parse + noqa scan
    /// off the build thread.
    /// The build only rebuilds syntax diagnostics (they depend on session config).
    Python {
        text_hash: u64,
        text_document: TextDocument,
        parsed: ParsedPython,
    },
    /// A pre-read XML/CSV data file (one of the paths listed in the manifest
    /// `data` list). Workers only run [`fs::read_to_string`] — no parsing; the
    /// build thread slots the contents straight in without touching the disk.
    DataFile {
        text_hash: u64,
        text_document: TextDocument,
        ast: Ast,
    },
    /// A fully-parsed JS asset: the worker ran read + OXC parse + semantic + lint off
    /// the build thread. The build thread only feeds the OWL maps with the result,
    /// which it must do in build order.
    Js {
        text_hash: u64,
        text_document: TextDocument,
        parsed: ParsedJs,
    },
}

pub fn hash_text_document(text: &TextDocument) -> u64 {
    let mut hasher = FxHasher::default();
    text.hash(&mut hasher);
    hasher.finish()
}

pub fn offset_to_position_with_line_index(
    index: &LineIndex,
    text: &str,
    offset: usize,
    encoding: PositionEncoding
) -> Position {
    // clamp offset to text length
    let offset = u32::try_from(offset.min(text.len())).expect("offset fits in u32");
    let location = index.source_location(offset.into(), text, encoding);
    let line = u32::try_from(location.line.to_zero_indexed()).expect("row usize fits in u32");
    let character = u32::try_from(location.character_offset.to_zero_indexed())
        .expect("character usize fits in u32");
    Position::new(line, character)
}

pub fn position_to_offset_with_line_index(
    index: &LineIndex,
    text: &str,
    line: u32,
    character: u32,
    encoding: PositionEncoding,
) -> usize {
    let position = SourceLocation {
        line: OneIndexed::from_zero_indexed(line as usize),
        character_offset: OneIndexed::from_zero_indexed(character as usize),
    };
    index.offset(position, text, encoding).into()
}


#[cfg(test)]
mod uri_path_tests {
    use super::*;

    fn assert_roundtrips(folder_name: &str) {
        let path = if cfg!(windows) {
            format!("C:\\Users\\test\\{}\\file.py", folder_name)
        } else {
            format!("/home/test/{}/file.py", folder_name)
        };
        let uri = FileMgr::try_pathname2uri(&path)
            .unwrap_or_else(|err| panic!("should convert path {:?} to a uri: {}", path, err));

        let roundtrip = FileMgr::uri2pathname(uri.as_str());
        let expected = if cfg!(windows) {
            path.replace("C:", "c:").replace('\\', "/")
        } else {
            path
        };
        assert_eq!(roundtrip, expected, "roundtrip mismatch for uri {}", uri.as_str());
    }

    #[test]
    fn test_pathname2uri_handles_special_characters_in_path() {
        // Characters that are valid in filenames on Linux/Windows but that either aren't
        // allowed raw in an RFC 3986 path segment (brackets, pipe, caret, braces, angle
        // brackets, quote) or would otherwise be misparsed as URL structure by url::Url
        // (query/fragment delimiters, a lone percent sign, a literal backslash).
        for folder_name in [
            "[a_folder]",
            "a folder",
            "a?query",
            "a#frag",
            "a%percent",
            "pipe|char",
            "caret^char",
            "curly{brace}",
            "backtick`char",
            "quote\"char",
            "lt<gt>char",
            "café_émoji_😊",
        ] {
            assert_roundtrips(folder_name);
        }
    }

    #[test]
    #[cfg(not(windows))]
    fn test_pathname2uri_handles_literal_backslash_in_path() {
        // On Linux/macOS, unlike Windows, '\' is a valid filename character rather than a
        // path separator, so it must be percent-encoded rather than treated as a segment
        // boundary (url::Url on its own treats '\' as a separator even for non-Windows paths).
        assert_roundtrips("back\\slash");
    }
}

#[cfg(test)]
mod js_parse_tests {
    use super::*;
    /// Everything a JS parse can yield: an import, a component class, a template reference.
    const COMPONENT: &str = r#"import { useState } from "./state";
export class Counter extends Component {
    static template = "mod.Counter";
}
"#;

    fn assert_extracted(parsed: &ParsedJs, source: &str) {
        assert_eq!(parsed.imports.len(), 1);
        assert_eq!(parsed.imports[0].specifier, "./state");
        // The range is the specifier's literal, quotes included, wherever the header pushed it.
        let range = parsed.imports[0].range;
        assert_eq!(&source[usize::from(range.start())..usize::from(range.end())], "\"./state\"");
        assert_eq!(parsed.component_descriptors.len(), 1);
        assert_eq!(parsed.component_descriptors[0].class_name, "Counter");
        assert!(parsed.component_descriptors[0].template.is_some());
        assert_eq!(parsed.component_descriptors[0].template.as_ref().unwrap().t_name, "mod.Counter");
    }

    /// Under `static/lib` the `@odoo-module` header is what makes a file a module, so a file
    /// without one is not parsed at all
    #[test]
    fn only_static_lib_needs_a_header_to_be_parsed() {
        let headered = format!("/** @odoo-module */\n{COMPONENT}");

        let skipped = parse_js_inner(COMPONENT, "/mod/static/lib/x.js", None);
        assert!(skipped.imports.is_empty());
        assert!(skipped.component_descriptors.is_empty());

        assert_extracted(&parse_js_inner(&headered, "/mod/static/lib/x.js", None), &headered);
        // `static/src` and `static/tests` are modules unconditionally.
        assert_extracted(&parse_js_inner(COMPONENT, "/mod/static/src/x.js", None), COMPONENT);
        assert_extracted(&parse_js_inner(COMPONENT, "/mod/static/tests/x.js", None), COMPONENT);
    }

    /// A lib file that *is* a module is still not the user's code, so it stays
    /// out of workspace symbols and out of the OXC diagnostics.
    #[test]
    fn a_lib_module_yields_no_decls_or_diagnostics() {
        let linter = SyncOdoo::default_oxlinter();
        let parsed = parse_js_inner(&format!("/** @odoo-module */\n{COMPONENT}"), "/mod/static/lib/x.js", Some(&linter));
        assert!(parsed.decls.is_empty());
        assert!(parsed.syntax_diagnostics.is_empty());
        assert!(parsed.lint_diagnostics.is_empty());
        assert!(!parse_js_inner(COMPONENT, "/mod/static/src/x.js", Some(&linter)).decls.is_empty());
    }
}

#[cfg(test)]
mod oxlint_tests {
    use super::*;
    use crate::core::config::ConfigKey;
    use crate::core::odoo::OdooNotification;
    use assert_fs::{TempDir, prelude::*};
    use lsp_server::Message;
    use serde_json::Value;

    #[test]
    fn no_unused_expressions_allows_ternary_and_short_circuit_with_calls() {
        let linter = SyncOdoo::default_oxlinter();
        let flags_unused_expression = |source: &str| {
            parse_js_inner(source, "/mod/static/src/x.js", Some(&linter)).lint_diagnostics.iter()
                .any(|d| d.code.to_string() == "eslint(no-unused-expressions)")
        };
        assert!(flags_unused_expression("c ? a : b;"));
        assert!(!flags_unused_expression("c ? a() : b();"));
        assert!(flags_unused_expression("a && b;"));
        assert!(!flags_unused_expression("a && b();"));
        assert!(!flags_unused_expression("a || b();"));
    }

    #[test]
    fn no_useless_spread_is_off() {
        let linter = SyncOdoo::default_oxlinter();
        let parsed = parse_js_inner("for (const node of [...nodes]) { node.remove(); }", "/mod/static/src/x.js", Some(&linter));
        assert!(!parsed.lint_diagnostics.iter().any(|d| d.code.to_string() == "unicorn(no-useless-spread)"));
    }

    /// Builds the linter from a user file with `contents` (none: no path set). Returns whether
    /// `c ? a() : b();` is flagged (the default config allows it) and the config diagnostics sent.
    fn build_with(contents: Option<&str>) -> (bool, Vec<Value>) {
        let temp = TempDir::new().unwrap();
        let mut sync_odoo = SyncOdoo::new();
        if let Some(contents) = contents {
            let file = temp.child("oxlintrc.json");
            file.write_str(contents).unwrap();
            sync_odoo.config.set_str(ConfigKey::OxlintConfigPath, file.path().display().to_string());
        }
        let session = SessionInfo::new(&mut sync_odoo);
        let linter = SyncOdoo::build_oxlinter(&session);
        let flagged = parse_js_inner("c ? a() : b();", "/mod/static/src/x.js", Some(&linter))
            .lint_diagnostics.iter()
            .any(|d| d.code.to_string() == "eslint(no-unused-expressions)");
        let mut config_messages = vec![];
        while let Some(message) = session._consume_message() {
            if let Message::Notification(n) = message
                && n.method == OdooNotification::DiagnosticConfig.as_str()
            {
                config_messages.extend(n.params["messages"].as_array().unwrap().iter().cloned());
            }
        }
        (flagged, config_messages)
    }

    fn assert_falls_back_to_default(contents: &str) {
        let (flagged, messages) = build_with(Some(contents));
        assert!(!flagged, "the default config must be used");
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["level"], 2);
        assert!(messages[0]["message"].as_str().unwrap().contains("Invalid oxlint config"));
    }

    #[test]
    fn valid_user_config_is_used() {
        let (flagged, messages) = build_with(Some(r#"{"rules": {"no-unused-expressions": "warn"}}"#));
        assert!(flagged, "the user config must be used");
        assert!(messages.is_empty());
    }

    #[test]
    fn no_user_config_uses_default() {
        let (flagged, messages) = build_with(None);
        assert!(!flagged, "the default config must be used");
        assert!(messages.is_empty());
    }

    #[test]
    fn non_json_user_config_falls_back_to_default() {
        assert_falls_back_to_default("{ not json");
    }

    #[test]
    fn unknown_rule_in_user_config_falls_back_to_default() {
        assert_falls_back_to_default(r#"{"rules": {"no-unsued-vars": "warn"}}"#);
    }

}
