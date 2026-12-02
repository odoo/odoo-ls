use crate::core::symbols::symbol_table_impl::MemberFlag;
use std::path::Path;

use lsp_types::{LocationLink, Range};
use ruff_python_ast::Expr;
use ruff_text_size::TextRange;

use crate::constants::PackageType;
use crate::core::file_mgr::FileInfoKey;
use crate::core::symbols::symbol_keys::{ModuleKey, SourceFileKey};
use crate::features::features_utils;
use crate::features::features_utils::{SegmentPick, StringResolution};
use crate::utils::HashSet;
use crate::{
    constants::{OYarn, SymType},
    core::{
        evaluation::{EvaluationValue, ExprOrIdent},
        file_mgr::FileMgr,
        python_odoo_builder::MAGIC_FIELDS,
        symbols::{
            symbol_keys::SymbolKey,
            storage::SymbolTable,
        }
    },
    features::{
        ast_utils::AstUtils,
        csv_ast_utils::CsvAstUtils,
        xml_ast_utils::XmlAstUtils,
    },
    threads::SessionInfo,
    utils::PathSanitizer,
    Sy,
};

pub enum GotoRequest {
    Definition,
    Declaration,
}

pub enum GotoSourceType {
    SymbolKey(SymbolKey),
    Location { uri: String, range: TextRange }, // If the source is not expressable with SymbolKey, we can define it with an uri and a range. Mostly usefuul in xml/js
}

pub struct GotoSource {
    pub source: GotoSourceType,
    pub origin_selection_range: Option<Range>,
}

pub struct GotoUtils {}

impl GotoUtils {
    fn push_string_sources(session: &mut SessionInfo, resolution: StringResolution, file_symbol: SourceFileKey, string_range: TextRange, sources: &mut Vec<GotoSource>) {
        let path = session.st().path(file_symbol).to_string();
        let from_module = session.st().find_module(file_symbol);
        match resolution {
            StringResolution::Members(members) => {
                let mut display_name_classes: HashSet<SymbolKey> = HashSet::default();
                for (field, field_range) in members {
                    if let Some(name) = GotoUtils::implicit_magic_field_name(session, field) {
                        if name == "display_name" && let Some(class_sym) = session.st().parent(field) {
                            display_name_classes.insert(class_sym);
                        }
                        continue;
                    }
                    if session.st().get_file(field).is_some() {
                        sources.push(GotoSource {
                            source: GotoSourceType::SymbolKey(field),
                            origin_selection_range: Some(FileMgr::text_range_to_range(session, &path, field_range)),
                        });
                    }
                }
                for class_sym in display_name_classes.into_iter() {
                    GotoUtils::add_display_name_compute_methods_for_symbol(session, sources, class_sym, from_module);
                }
            }
            StringResolution::Model(model) => {
                let model_syms: Vec<_> = session.model_mgr()[model].get_model_symbols(session.st(), from_module).collect();
                let len_syms = model_syms.len();
                for sym_key in model_syms.into_iter().map(SymbolKey::from) {
                    if let Some(class_file) = session.st().get_file(sym_key) &&
                    file_symbol == class_file && session.st().range(sym_key).contains(string_range.start()) && len_syms > 1 {
                        continue; // already on the class, skip unless it is the only result
                    }
                    sources.push(GotoSource {
                        source: GotoSourceType::SymbolKey(sym_key),
                        origin_selection_range: Some(FileMgr::text_range_to_range(session, &path, string_range)),
                    });
                }
            }
            StringResolution::Module(module_sym) => {
                sources.push(GotoSource {
                    source: GotoSourceType::SymbolKey(module_sym.into()),
                    origin_selection_range: None,
                });
            }
            StringResolution::XmlId(xml_syms) => {
                for xml_id in xml_syms.into_iter().map(SymbolKey::from) {
                    if session.st().get_file(xml_id).is_none() {
                        continue;
                    }
                    sources.push(GotoSource {
                        source: GotoSourceType::SymbolKey(xml_id),
                        origin_selection_range: Some(FileMgr::text_range_to_range(session, &path, string_range)),
                    });
                }
            }
            StringResolution::SelectionValue { declarations, .. } => {
                let origin_selection_range = Some(FileMgr::text_range_to_range(session, &path, string_range));
                for (holder, range) in declarations {
                    let Some(file) = session.st().get_file(holder) else {
                        continue;
                    };
                    let uri = session.st().file_path(file).to_string();
                    sources.push(GotoSource {
                        source: GotoSourceType::Location { uri, range },
                        origin_selection_range,
                    });
                }
            }
        }
    }


    /// Finds magic field names, that lead to a symbol that has the same range as its parent class
    pub fn implicit_magic_field_name(session: &mut SessionInfo, sym: SymbolKey) -> Option<OYarn> {
        let SymbolKey::Variable(variable_key) = sym else {
            return None;
        };
        let name = session.st()[variable_key].name.clone();
        if !MAGIC_FIELDS.contains(&name.as_str()) || !SymbolTable::is_field(session, sym) {
            return None;
        }
        let SymbolKey::Class(class_key) = session.st().parent(sym)? else {
            return None;
        };
        let st: &SymbolTable = session.st();
        (st[variable_key].range == st[class_key].range).then_some(name)
    }

    /// Adds `_compute_display_name` definition(s) found on `class_sym` to `sources`.
    fn add_display_name_compute_methods_for_symbol(session: &mut SessionInfo, sources: &mut Vec<GotoSource>, class_sym: SymbolKey, from_module: Option<ModuleKey>) {
        let (symbols, _) = SymbolTable::get_member_symbol(session, class_sym, "_compute_display_name", from_module, MemberFlag::OnlyMethods | MemberFlag::All);
        for symbol in symbols {
            sources.push(GotoSource {
                source: GotoSourceType::SymbolKey(symbol),
                origin_selection_range: None,
            });
        }
    }

    pub fn add_display_name_compute_methods(session: &mut SessionInfo, sources: &mut Vec<GotoSource>, expr: &ExprOrIdent, file_symbol: SourceFileKey, offset: usize) {
        // now we want `_compute_display_name` definition(s)
        // we need the symbol of the model/ then we run get member symbol
        // to do that, we need the expr, match it to attribute, get the value, get its evals
        // with those evals, we run get_member_symbol on `_compute_display_name`
        let ExprOrIdent::Expr(Expr::Attribute(attr_expr)) = expr else {
            return;
        };
        let (analyse_ast_result, _range) = AstUtils::get_symbol_from_expr(session, file_symbol, &ExprOrIdent::Expr(&attr_expr.value), offset as u32);
        let eval_ptrs = analyse_ast_result.evaluations.iter().flat_map(|eval| SymbolTable::follow_ref(eval.symbol.get_symbol_ptr(), session, None, false, false, None, None)).collect::<Vec<_>>();
        let maybe_module = session.st().find_module(file_symbol);
        for eval_ptr in eval_ptrs.iter() {
            let Some(symbol) = eval_ptr.upgrade_weak(session.st()) else {
                continue;
            };
            GotoUtils::add_display_name_compute_methods_for_symbol(session, sources, symbol, maybe_module);
        }
    }

    pub fn get_symbols(session: &mut SessionInfo,
        goto_request: GotoRequest,
        file_symbol: SourceFileKey,
        file_info: FileInfoKey,
        line: u32,
        character: u32
    ) -> Vec<GotoSource> {
        let offset = session.file_mgr()[file_info].position_to_offset(line, character, session.sync_odoo.encoding);
        let Some(py_ast) = session.file_mgr()[file_info].file_info_ast.ast.as_py_ast().cloned() else {
            return vec![];
        };
        let (analyse_ast_result, _range, expr, string_ctx) = AstUtils::get_symbols(session, &py_ast, file_symbol, offset as u32);
        if analyse_ast_result.evaluations.is_empty() {
            return vec![];
        }
        let mut definition_sources = vec![];
        let mut evaluations = analyse_ast_result.evaluations;
        // Filter out magic fields
        let mut dislay_name_found = false;
        evaluations.retain(|eval| {
            let eval_sym = eval.symbol.get_symbol(session, None, &mut vec![], None);
            let Some(eval_sym) = eval_sym.upgrade_weak(session.st()) else { return true; };
            let Some(name) = GotoUtils::implicit_magic_field_name(session, eval_sym) else {
                return true;
            };
            if name == "display_name" {
                dislay_name_found = true;
            }
            false
        });
        if let Some(expr) = expr && dislay_name_found {
            GotoUtils::add_display_name_compute_methods(session, &mut definition_sources, &expr, file_symbol, offset);
        }
        let mut index = 0;
        while index < evaluations.len() {
            let eval = &evaluations[index];
            if let Some(string) = eval.value.as_ref().and_then(EvaluationValue::as_string_literal) {
                let uri = session.file_mgr()[file_info].uri.clone();
                if let Some(resolution) = features_utils::resolve_string_symbols(session, file_symbol, &uri, string, string_ctx.as_ref(), SegmentPick::Cursor(offset)) {
                    GotoUtils::push_string_sources(session, resolution, file_symbol, string.range, &mut definition_sources);
                }
                index += 1;
                continue;
            }
            if matches!(eval.value, Some(EvaluationValue::CONSTANT(_))) {
                // Skip go to definition on literals
                index += 1;
                continue;
            }
            if matches!(goto_request, GotoRequest::Definition) {
                let eval_ptr = eval.symbol.get_symbol(session, None, &mut vec![], None);
                let end_symbols = SymbolTable::follow_imported_ref(&eval_ptr, session, None);
                for end_symbol in end_symbols.iter() {
                    if let Some(symbol) = end_symbol.upgrade_weak(session.st()) {
                        definition_sources.push(GotoSource{
                            source: GotoSourceType::SymbolKey(symbol),
                            origin_selection_range: None
                        });
                    }
                }
            } else {
                let Some(symbol) = eval.symbol.get_symbol_as_weak(session, None, &mut vec![], None).weak.upgrade(session.st()) else {
                    index += 1;
                    continue;
                };
                definition_sources.push(GotoSource{
                    source: GotoSourceType::SymbolKey(symbol),
                    origin_selection_range: None
                });
            }
            index += 1;
        }
        definition_sources
    }

    pub fn get_symbols_xml(session: &mut SessionInfo,
        file_symbol: SourceFileKey,
        file_info: FileInfoKey,
        line: u32,
        character: u32
    ) -> Vec<GotoSource> {
        let offset = session.file_mgr()[file_info].position_to_offset(line, character, session.sync_odoo.encoding);
        let Some(data) = session.file_mgr()[file_info].file_info_ast.text_document.as_ref().map(|td| td.contents().to_string()) else {
            // File can be invalid (not valid UTF-8 and so text_document is empty)
            return vec![];
        };
        let document = roxmltree::Document::parse(&data);
        let mut sources = vec![];
        if let Ok(document) = document {
            let root = document.root_element();
            let (xml_ast_results, origin_range) = XmlAstUtils::get_symbols(session, file_symbol, root, offset, true);
            let path = session.sync_odoo.symbol_table.path(file_symbol).to_string();
            for xml_ast_result in xml_ast_results {
                sources.push({
                    GotoSource {
                        source: GotoSourceType::SymbolKey(xml_ast_result),
                        origin_selection_range: Some(FileMgr::std_range_to_range(session, &path, origin_range.clone().unwrap()))
                    }
                });
            }
        }
        sources
    }

    pub fn get_symbols_csv(session: &mut SessionInfo,
        file_symbol: SourceFileKey,
        file_info: FileInfoKey,
        line: u32,
        character: u32
    ) -> Vec<GotoSource> {
        let model_name_pb = Path::new(session.st().path(file_symbol));
        let model_name = Sy!(model_name_pb.file_stem().unwrap().to_str().unwrap().to_string());
        let offset = session.file_mgr()[file_info].position_to_offset(line, character, session.sync_odoo.encoding);
        let Some(data) = session.file_mgr()[file_info].file_info_ast.text_document.as_ref().map(|td| td.contents().to_string()) else {
            // File can be invalid (not valid UTF-8 and so text_document is empty)
            return vec![];
        };
        let mut csv_reader = csv::ReaderBuilder::new().quoting(true).from_reader(data.as_bytes());

        CsvAstUtils::get_symbols(session, file_symbol.unwrap_csv_file_key(), &mut csv_reader, &model_name, offset, &data)
    }

    pub fn goto_source_to_location(session: &mut SessionInfo, def: &GotoSource) -> Vec<LocationLink> {
        let source = &def.source;
        match source {
            GotoSourceType::SymbolKey(symbol_key) => {
                let (path, range) = match symbol_key.typ() {
                    SymType::PACKAGE(PackageType::MODULE) => {
                        (
                            Some(Path::new(&session.st().path(symbol_key.as_source_file_key().unwrap())).join("__manifest__.py").sanitize()),
                            Range::default()
                        )
                    },
                    SymType::PACKAGE(PackageType::PYTHON_PACKAGE) => {
                        (
                            Some(session.st().file_path(symbol_key.as_source_file_key().unwrap()).to_string()),
                            Range::default()
                        )
                    },
                    _ => {
                        if let Some(file) = session.st().get_file(*symbol_key) {
                            let path = session.st().path(file).to_string();
                            let range = if session.st().has_range(*symbol_key) {
                                let file_mgr = session.file_mgr();
                                let file_info = file_mgr.get_file_info(&path).map(|fik| &file_mgr[fik]);
                                let header_range = session.st().header_range(*symbol_key, file_info);
                                FileMgr::text_range_to_range(session, &path, header_range.unwrap_or(
                                    session.st().range(*symbol_key)
                                ))
                            } else {
                                Range::default()
                            };
                            (
                                Some(path),
                                range
                            )
                        } else {
                            (None, Range::default())
                        }
                    }
                };
                let Some(path) = path else {
                    return vec![];
                };
                vec![LocationLink{
                    origin_selection_range: def.origin_selection_range,
                    target_uri: FileMgr::pathname2uri(&path),
                    target_selection_range: range,
                    target_range: range,
                }]
            },
            GotoSourceType::Location { uri, range } => {
                vec![LocationLink{
                    origin_selection_range: def.origin_selection_range,
                    target_uri: FileMgr::pathname2uri(uri),
                    target_selection_range: FileMgr::text_range_to_range(session, uri, *range),
                    target_range: FileMgr::text_range_to_range(session, uri, *range),
                }]
            }
        }
    }
}
