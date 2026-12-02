//! LSP semantic tokens

use lsp_types::{Range, SemanticToken, SemanticTokenModifier, SemanticTokenType, SemanticTokens, SemanticTokensLegend};
use ruff_python_ast::visitor::{walk_expr, walk_parameter, walk_stmt, Visitor};
use ruff_python_ast::{Decorator, Expr, ExprStringLiteral, Parameter, Stmt};
use ruff_text_size::{Ranged, TextRange};

use crate::core::evaluation::{Evaluation, EvaluationSymbolPtr, ExprOrIdent};
use crate::core::file_mgr::FileInfoKey;
use crate::core::symbols::storage::SymbolTable;
use crate::core::symbols::symbol_keys::{SourceFileKey, SymbolKey};
use crate::features::ast_utils::{AstUtils, StringContext};
use crate::features::features_utils;
use crate::features::features_utils::{SegmentPick, StringResolution};
use crate::features::owl_component_utils::template_reference_resolves;
use crate::threads::SessionInfo;
use crate::utils::HashSet;

/// Single source of truth for token *type* indices. The order here MUST match the
/// order of `legend().token_types` so the `u32` we send to the client lines up.
///
/// Indices 0..=11 are laid out to exactly mirror tsserver's `ClassificationType`
/// numbering (class, enum, interface, namespace, typeParameter, type, parameter,
/// variable, enumMember, property, function, member). This lets the JS path forward
/// tsserver's decoded type index through *verbatim* — no translation table. tsserver's
/// `member` is LSP's `method` (slot 11). Slots 12+ are Python-only extras tsserver
/// never emits.
#[repr(u32)]
#[derive(Clone, Copy)]
#[allow(dead_code)] // Several slots exist only for the JS (tsserver) legend, not emitted by the Python path.
pub(crate) enum TokType {
    Class = 0,
    Enum = 1,
    Interface = 2,
    Namespace = 3,
    TypeParameter = 4,
    Type = 5,
    Parameter = 6,
    Variable = 7,
    EnumMember = 8,
    Property = 9,
    Function = 10,
    Method = 11, // tsserver "member"
    Decorator = 12,
    Keyword = 13,
}

/// Single source of truth for token *modifier* bit positions. The modifier bitset
/// sent to the client is the OR of `(1 << index)` for each active modifier, so this
/// order MUST match `legend().token_modifiers`.
///
/// Bits 0..=5 mirror tsserver's `TokenModifier` numbering (declaration, static, async,
/// readonly, defaultLibrary, local), so the JS path forwards tsserver's modifier bitset
/// through verbatim. `Definition` (bit 6) is Python-only reserved.
#[repr(u32)]
#[derive(Clone, Copy)]
#[allow(dead_code)] // Several bits exist only for the JS (tsserver) legend, not emitted by the Python path.
pub(crate) enum TokMod {
    Declaration = 0,
    Static = 1,
    Async = 2,
    Readonly = 3,
    DefaultLibrary = 4,
    Local = 5,
    Definition = 6,
}

impl TokMod {
    /// Bit mask for this modifier inside the per-token modifier bitset.
    pub(crate) fn bit(self) -> u32 {
        1 << (self as u32)
    }
}

/// Where a usage site came from, used to disambiguate the few cases that color
/// differently depending on syntactic position (a `Function` used bare is a
/// `function`, but accessed as a member it is a `method`, etc.).
#[derive(Clone, Copy)]
enum TokenOrigin {
    Name,
    Attr,
}

pub struct SemanticTokensFeature {}

impl SemanticTokensFeature {

    /// Single source of truth for the token legend advertised to the client.
    /// The vec order here is mirrored by `TokType` / `TokMod` indices above.
    pub fn legend() -> SemanticTokensLegend {
        SemanticTokensLegend {
            token_types: vec![
                SemanticTokenType::CLASS,          // TokType::Class (ts 0)
                SemanticTokenType::ENUM,           // TokType::Enum (ts 1)
                SemanticTokenType::INTERFACE,      // TokType::Interface (ts 2)
                SemanticTokenType::NAMESPACE,      // TokType::Namespace (ts 3)
                SemanticTokenType::TYPE_PARAMETER, // TokType::TypeParameter (ts 4)
                SemanticTokenType::TYPE,           // TokType::Type (ts 5)
                SemanticTokenType::PARAMETER,      // TokType::Parameter (ts 6)
                SemanticTokenType::VARIABLE,       // TokType::Variable (ts 7)
                SemanticTokenType::ENUM_MEMBER,    // TokType::EnumMember (ts 8)
                SemanticTokenType::PROPERTY,       // TokType::Property (ts 9)
                SemanticTokenType::FUNCTION,       // TokType::Function (ts 10)
                SemanticTokenType::METHOD,         // TokType::Method (ts 11 "member")
                SemanticTokenType::DECORATOR,      // TokType::Decorator (python-only)
                SemanticTokenType::KEYWORD,        // TokType::Keyword (python-only)
            ],
            token_modifiers: vec![
                SemanticTokenModifier::DECLARATION,     // TokMod::Declaration (ts 0)
                SemanticTokenModifier::STATIC,          // TokMod::Static (ts 1)
                SemanticTokenModifier::ASYNC,           // TokMod::Async (ts 2)
                SemanticTokenModifier::READONLY,        // TokMod::Readonly (ts 3)
                SemanticTokenModifier::DEFAULT_LIBRARY, // TokMod::DefaultLibrary (ts 4)
                SemanticTokenModifier::new("local"),    // TokMod::Local (ts 5)
                SemanticTokenModifier::DEFINITION,      // TokMod::Definition (python-only)
            ],
        }
    }

    pub fn tokens_python(session: &mut SessionInfo, file_symbol: SourceFileKey, file_info: FileInfoKey) -> SemanticTokens {
        // Raw, unsorted tokens: (range, token type index, modifier bitset). We
        // collect first, then sort by (line, char) and delta-encode at the end.
        let mut raw: Vec<(Range, u32, u32)> = vec![];

        if let Some(py_ast) = session.file_mgr()[file_info].file_info_ast.ast.as_py_ast().cloned() {
            let uri = session.file_mgr()[file_info].uri.clone();
            let mut visitor = SemanticTokenVisitor {
                session,
                file_symbol,
                file_info: &file_info,
                raw: &mut raw,
                in_manifest: uri.ends_with("__manifest__.py"),
                file_path: uri,
                string_ctx: None,
            };
            let stmts = py_ast.get_stmts();
            for stmt in stmts.iter() {
                visitor.visit_stmt(stmt);
            }
        }

        Self::encode(raw)
    }

    /// JavaScript/TypeScript semantic tokens: template-name tokens (in-house, works without
    /// tsserver) merged with tsserver's native classifier output — the legend mirrors
    /// tsserver's numbering, so the only work is converting its flat UTF-16 offsets into
    /// LSP positions. Mirrors `owl_virtual::semantic_tokens_xml` for the XML side.
    pub fn tokens_javascript(session: &mut SessionInfo, file_path: &str, file_info: FileInfoKey) -> SemanticTokens {
        // 1. Template-name tokens. Independent of tsserver: the ranges come from our own AST pass.
        let mut raw: Vec<(Range, u32, u32)> = Self::template_ref_tokens(session, file_info);

        // Borrow only the `file_mgr` field, so the bridge call below can borrow `tsserver_bridge` mutably
        let content = session.sync_odoo.file_mgr[file_info].file_info_ast.text_document.as_ref().map(|td| td.contents());

        // 2. tsserver's classifier. Without a bridge (CLI / most tests) we keep only the
        //    template-name tokens above and let the client's grammar handle the rest.
        if let Some(content) = content {
            let spans = match session.sync_odoo.tsserver_bridge.as_mut() {
                Some(bridge) => bridge.get_semantic_tokens(file_path),
                None => vec![],
            };

            // Spans arrive in ascending order, so one monotone pass converts them to bytes;
            // the file's own line index then encodes positions in the session encoding.
            let encoding = session.sync_odoo.encoding;
            let mut conv = U16ToByte::new(content);
            for (start, length, token_type, modifiers) in spans {
                let b_start = conv.advance_to(start) as u32;
                let b_end = conv.advance_to(start + length) as u32;
                let fi = &session.file_mgr()[file_info];
                let range = Range {
                    start: fi.offset_to_position(b_start, encoding),
                    end: fi.offset_to_position(b_end, encoding),
                };
                raw.push((range, token_type, modifiers));
            }
        }

        Self::encode(raw)
    }

    /// `type` tokens for `static template = "module.name"` strings. A template *reference*
    /// like `t-call` / `t-inherit`: no `declaration` modifier, and gated on resolving —
    /// highlighted exactly when Definition would navigate from it.
    fn template_ref_tokens(session: &SessionInfo, file_info: FileInfoKey) -> Vec<(Range, u32, u32)> {
        let encoding = session.sync_odoo.encoding;
        let file_path = session.file_mgr()[file_info].uri.clone();
        let template_refs = session.sync_odoo.component_mgr.template_refs_by_file(&file_path);
        template_refs
            .filter(|template_ref| template_reference_resolves(session, &template_ref.t_name))
            .map(|template_ref| {
                let range = session.file_mgr()[file_info].text_range_to_range(template_ref.range, encoding);
                (range, TokType::Type as u32, 0)
            })
            .collect()
    }

    /// Sort raw tokens by (line, char) and delta-encode into the flat LSP form.
    pub fn encode(mut raw: Vec<(Range, u32, u32)>) -> SemanticTokens {
        raw.sort_by_key(|(range, _, _)| (range.start.line, range.start.character));
        let mut data: Vec<SemanticToken> = Vec::with_capacity(raw.len());
        let mut prev_line: u32 = 0;
        let mut prev_start: u32 = 0;
        for (range, token_type, token_modifiers_bitset) in raw {
            // Identifiers are single-line; defensively skip anything multi-line.
            if range.start.line != range.end.line {
                continue;
            }
            let delta_line = range.start.line - prev_line;
            let delta_start = if delta_line == 0 {
                range.start.character - prev_start
            } else {
                range.start.character
            };
            data.push(SemanticToken {
                delta_line,
                delta_start,
                length: range.end.character - range.start.character,
                token_type,
                token_modifiers_bitset,
            });
            prev_line = range.start.line;
            prev_start = range.start.character;
        }
        SemanticTokens { result_id: None, data }
    }
}

/// Monotone UTF-16 code-unit offset → byte offset converter. tsserver reports semantic
/// classification spans as flat UTF-16 offsets from the file start, in ascending order;
/// converting them through one forward pass avoids re-scanning the content per span.
/// Offsets must be queried in ascending order; a target past the end of the content clamps
/// to `content.len()`, and a target inside a surrogate pair resolves past the character.
pub(crate) struct U16ToByte<'a> {
    chars: std::str::CharIndices<'a>,
    u16_pos: u32,
    byte_pos: usize,
}

impl<'a> U16ToByte<'a> {
    pub(crate) fn new(content: &'a str) -> Self {
        Self { chars: content.char_indices(), u16_pos: 0, byte_pos: 0 }
    }

    /// Byte offset of the (ascending) UTF-16 offset `target`.
    pub(crate) fn advance_to(&mut self, target: u32) -> usize {
        while self.u16_pos < target {
            let Some((i, c)) = self.chars.next() else { break };
            self.u16_pos += c.len_utf16() as u32;
            self.byte_pos = i + c.len_utf8();
        }
        self.byte_pos
    }
}

/// `self`/`cls` are left entirely to the client grammar's special-self/cls rule —
/// at both their signature binding and their body uses — so we never emit a token
/// for them.
fn is_grammar_owned_self(name: &str) -> bool {
    matches!(name, "self" | "cls")
}

/// Source-order traversal that resolves each usage site through the engine and
/// pushes one raw token per coloured site. Holds `&mut SessionInfo` directly; the
/// AST nodes are borrowed with lifetime `'a` from the file's `file_info_ast`.
struct SemanticTokenVisitor<'a, 'b, 's> {
    session: &'s mut SessionInfo<'b>,
    file_symbol: SourceFileKey,
    file_info: &'a FileInfoKey,
    raw: &'a mut Vec<(Range, u32, u32)>,
    file_path: String,
    in_manifest: bool,
    /// Narrowest context around the visited node, so strings resolve to fields/methods.
    string_ctx: Option<StringContext<'a>>,
}

impl<'a, 'b, 's> SemanticTokenVisitor<'a, 'b, 's> {

    /// Resolve `expr` at `offset` through the engine and, if it resolves to exactly
    /// one live symbol, push a token at `segment_range` classified per `origin`.
    fn resolve_and_push(&mut self, expr: &ExprOrIdent, offset: u32, segment_range: ruff_text_size::TextRange, origin: TokenOrigin) {
        let (analyze_result, _range) = AstUtils::get_symbol_from_expr(self.session, self.file_symbol, expr, offset);
        let Some(key) = Self::unambiguous_key(self.session, &analyze_result.evaluations) else {
            return;
        };
        let Some((token_type, modifiers)) = classify(self.session, key, origin) else {
            return;
        };
        let range = self.session.file_mgr()[*self.file_info].text_range_to_range(segment_range, self.session.sync_odoo.encoding);
        self.raw.push((range, token_type, modifiers));
    }

    /// Convert `range` to LSP and push one raw token.
    fn push_raw(&mut self, range: TextRange, token_type: u32, modifiers: u32) {
        let lsp_range = self.session.file_mgr()[*self.file_info].text_range_to_range(range, self.session.sync_odoo.encoding);
        self.raw.push((lsp_range, token_type, modifiers));
    }

    /// Apply the strict ambiguity rule: drop `UNBOUND` sentinels, follow import
    /// aliases to what they re-export, then require exactly one remaining
    /// `WEAK`/`SELF` pointer that upgrades to a live key. Anything else (zero,
    /// multiple, or a real eval alongside `ANY`/`NONE`/...) is ambiguous and yields
    /// `None` (no token).
    fn unambiguous_key(session: &mut SessionInfo, evaluations: &[Evaluation]) -> Option<SymbolKey> {
        let mut found: Option<SymbolKey> = None;
        for eval in evaluations.iter() {
            let ptr = eval.symbol.get_symbol_ptr();
            // Drop UNBOUND sentinels — they do not count toward ambiguity.
            if matches!(ptr, EvaluationSymbolPtr::UNBOUND(_)) {
                continue;
            }
            for followed in SymbolTable::follow_imported_ref(ptr, session, None) {
                if matches!(followed, EvaluationSymbolPtr::UNBOUND(_)) {
                    continue;
                }
                {
                    // Not a weak symbol (ARG, NONE, ANY) or expired, so it can't be resolved
                    let key = followed.upgrade_weak(session.st())?;
                    if found.is_some() {
                        // More than one real evaluation → ambiguous.
                        return None;
                    }
                    found = Some(key);
                }
            }
        }
        found
    }

    /// Tokenize a model-meaning string by what it resolves to:
    /// - model/module names as class/namespace over the whole string
    /// - field/method paths as property/method per dotted segment
    fn tokenize_string(&mut self, string_literal: &ExprStringLiteral) {
        let range = string_literal.range;
        let Some(resolved) = features_utils::resolve_string_symbols(
            self.session,
            self.file_symbol,
            &self.file_path,
            string_literal,
            self.string_ctx.as_ref(),
            SegmentPick::All
        ) else {
            return;
        };
        match resolved {
            StringResolution::Members(members) => {
                // A field defined in several classes gives several symbols: one token per range
                let mut tokenized = HashSet::default();
                for (sym, segment_range) in members {
                    if !tokenized.contains(&segment_range)
                        && let Some((token_type, modifiers)) = classify(self.session, sym, TokenOrigin::Attr) {
                        self.push_raw(segment_range, token_type, modifiers);
                        tokenized.insert(segment_range);
                    }
                }
            },
            StringResolution::Model(_) => self.push_raw(range, TokType::Class as u32, 0),
            StringResolution::Module(_) => self.push_raw(range, TokType::Namespace as u32, 0),
            StringResolution::SelectionValue { .. } => self.push_raw(range, TokType::EnumMember as u32, 0),
            StringResolution::XmlId(records) => {
                // Color as class only where definition can also jump (record has a file).
                if records.iter().any(|&record| self.session.st().get_file(record.into()).is_some()) {
                    self.push_raw(range, TokType::Class as u32, 0);
                }
            }
        }
    }
}

impl<'a, 'b, 's> Visitor<'a> for SemanticTokenVisitor<'a, 'b, 's> {

    fn visit_expr(&mut self, expr: &'a Expr) {
        match expr {
            Expr::Name(name) => {
                // Skip `self` and `cls`
                if !is_grammar_owned_self(name.id.as_str()) {
                    let offset = name.range().start().to_u32();
                    self.resolve_and_push(&ExprOrIdent::Expr(expr), offset, name.range(), TokenOrigin::Name);
                }
            }
            Expr::Attribute(attribute) => {
                // CRITICAL: resolve on the WHOLE attribute expr so the engine resolves the
                // base via `get_symbol` (running the Odoo hooks). Only the `.attr` range is
                // tokenized; the base is resolved independently when we descend below.
                // TODO: this is ineficient, as this resolves the base for each attribute in a chain.
                let offset = attribute.range().start().to_u32();
                self.resolve_and_push(&ExprOrIdent::Expr(expr), offset, attribute.attr.range(), TokenOrigin::Attr);
            }
            Expr::StringLiteral(string_literal) => {
                self.tokenize_string(string_literal);
            }
            Expr::Call(call) => {
                self.visit_expr(&call.func);
                // Only set the CallArgument context around the call arguments, not the call expression itself.
                let prev = self.string_ctx.replace(StringContext::CallArgument(call));
                self.visit_arguments(&call.arguments);
                self.string_ctx = prev;
                return;
            }
            Expr::Compare(compare) => {
                let prev = self.string_ctx.replace(StringContext::Comparison(compare));
                walk_expr(self, expr);
                self.string_ctx = prev;
                return;
            }
            Expr::Dict(dict) if self.in_manifest => {
                // Skip dictionary keys in manifest, only visit values
                for value in dict.iter_values() {
                    self.visit_expr(value);
                }
                return;
            }
            _ => {}
        }
        // Always descend fully (never stop early) so nested segments are visited.
        walk_expr(self, expr);
    }

    fn visit_parameter(&mut self, parameter: &'a Parameter) {
        let name = &parameter.name;
        // Tokenize parameter (name only), skip if `self` or `cls`.
        if !is_grammar_owned_self(name.as_str()) {
            let range = self.session.file_mgr()[*self.file_info].text_range_to_range(name.range(), self.session.sync_odoo.encoding);
            self.raw.push((range, TokType::Parameter as u32, TokMod::Declaration.bit()));
        }
        // Keep descending so the annotation expr still gets its own token.
        walk_parameter(self, parameter);
    }

    fn visit_decorator(&mut self, decorator: &'a Decorator) {
        // Visit only its args, leave the callee to the grammar.
        if let Expr::Call(call) = &decorator.expression {
            let prev = self.string_ctx.replace(StringContext::CallArgument(call));
            self.visit_arguments(&call.arguments);
            self.string_ctx = prev;
        }
    }

    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        // Expose the statement context (i.e. `_order = "..."` or `rec.state = "..."`) to its string value.
        let Some((ctx, _)) = StringContext::from_assignment(stmt) else {
            walk_stmt(self, stmt);
            return;
        };
        let prev = self.string_ctx.replace(ctx);
        walk_stmt(self, stmt);
        self.string_ctx = prev;
    }
}

/// Map a resolved `SymbolKey` to a (token type index, modifier bitset), taking the
/// syntactic `origin` into account. Returns `None` for symbol kinds we do not color
/// (files, roots, XML/CSV, etc.).
fn classify(session: &mut SessionInfo, key: SymbolKey, origin: TokenOrigin) -> Option<(u32, u32)> {
    let external_mod = |is_external: bool| if is_external { TokMod::DefaultLibrary.bit() } else { 0 };

    match key {
        SymbolKey::Class(class_key) => {
            let is_external = session.st()[class_key].is_external;
            Some((TokType::Class as u32, external_mod(is_external)))
        }
        SymbolKey::Function(function_key) => {
            let func = &session.st()[function_key];
            let is_external = func.is_external;
            let is_static = func.is_static;
            let is_property = func.is_property;
            let is_class_method = func.is_class_method;
            match origin {
                TokenOrigin::Name => {
                    // Bare function reference.
                    let mut modifiers = external_mod(is_external);
                    if is_static {
                        modifiers |= TokMod::Static.bit();
                    }
                    Some((TokType::Function as u32, modifiers))
                }
                TokenOrigin::Attr => {
                    if is_property {
                        // Property descriptors read as plain properties.
                        Some((TokType::Property as u32, external_mod(is_external)))
                    } else {
                        let mut modifiers = external_mod(is_external);
                        if is_static || is_class_method {
                            modifiers |= TokMod::Static.bit();
                        }
                        Some((TokType::Method as u32, modifiers))
                    }
                }
            }
        }
        SymbolKey::Variable(variable_key) => {
            let var = &session.st()[variable_key];
            let is_external = var.is_external;
            let is_parameter = var.is_parameter;
            if is_parameter {
                // Parameters are `parameter` regardless of origin.
                Some((TokType::Parameter as u32, external_mod(is_external)))
            } else {
                match origin {
                    // A variable accessed as a member reads as a property.
                    TokenOrigin::Attr => Some((TokType::Property as u32, external_mod(is_external))),
                    // Leave to the grammar, it has more complete info (e.g. constants, class vars...)
                    TokenOrigin::Name => None,
                }
            }
        }
        SymbolKey::Module(_) | SymbolKey::PythonPackage(_) | SymbolKey::Namespace(_) => {
            Some((TokType::Namespace as u32, 0))
        }
        _ => None,
    }
}
