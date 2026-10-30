use std::fs;
use std::path::Path;

use lsp_types::{
    CompletionResponse, PartialResultParams, SemanticTokenModifier, SemanticTokenType, SemanticTokensParams,
    SemanticTokensResult, TextDocumentIdentifier, WorkDoneProgressParams,
};
use odoo_ls_server::core::file_mgr::{FileInfoKey, FileMgr};
use odoo_ls_server::core::odoo::{Odoo, SyncOdoo};
use odoo_ls_server::core::symbols::symbol_keys::SourceFileKey;
use odoo_ls_server::features::completion::CompletionFeature;
use odoo_ls_server::features::semantic_tokens::SemanticTokensFeature;
use odoo_ls_server::threads::SessionInfo;

use super::{get_definition_locs, get_hover_markdown};

/// The labels of a completion response.
pub fn labels(response: Option<CompletionResponse>) -> Vec<String> {
    let items = match response {
        Some(CompletionResponse::Array(items)) => items,
        Some(CompletionResponse::List(list)) => list.items,
        None => vec![],
    };
    items.into_iter().map(|i| i.label).collect()
}

/// One decoded semantic token: absolute position, and the legend entries its indices name.
pub struct Tok {
    pub line: u32,
    pub start: u32,
    pub len: u32,
    pub typ: SemanticTokenType,
    pub mods: Vec<SemanticTokenModifier>,
}

/// The semantic tokens of the file at `path`.
pub fn semantic_tokens(session: &mut SessionInfo, path: &str) -> Vec<Tok> {
    let params = SemanticTokensParams {
        text_document: TextDocumentIdentifier { uri: FileMgr::pathname2uri(path) },
        work_done_progress_params: WorkDoneProgressParams::default(),
        partial_result_params: PartialResultParams::default(),
    };
    let tokens = match Odoo::handle_semantic_tokens(session, params) {
        Ok(Some(SemanticTokensResult::Tokens(tokens))) => tokens,
        other => panic!("expected semantic tokens for {path}, got {other:?}"),
    };
    // The wire format is delta-encoded and indexes into the legend; decoding through
    // `legend()` is also what keeps the indices and the legend in sync.
    let legend = SemanticTokensFeature::legend();
    let (mut line, mut start) = (0, 0);
    tokens.data.iter().map(|token| {
        line += token.delta_line;
        start = if token.delta_line == 0 { start + token.delta_start } else { token.delta_start };
        Tok {
            line,
            start,
            len: token.length,
            typ: legend.token_types.get(token.token_type as usize)
                .unwrap_or_else(|| panic!("token type {} is not in the legend", token.token_type)).clone(),
            mods: legend.token_modifiers.iter().enumerate()
                .filter(|(bit, _)| token.token_modifiers_bitset & (1u32 << *bit) != 0)
                .map(|(_, modifier)| modifier.clone())
                .collect(),
        }
    }).collect()
}

/// A fixture file of the session, located by text rather than by hard-coded lines and columns.
pub struct Fixture {
    pub path: String,
    pub lines: Vec<String>,
    file_symbol: SourceFileKey,
    file_info: FileInfoKey,
}

impl Fixture {
    pub fn open(session: &mut SessionInfo, path: &str) -> Fixture {
        let file_info = session.file_mgr().get_file_info(path).unwrap();
        let Some(file_symbol) = SyncOdoo::get_symbol_of_opened_file(session, Path::new(path)) else {
            panic!("Failed to get file symbol of {path}");
        };
        let lines = fs::read_to_string(path).unwrap().lines().map(str::to_string).collect();
        Fixture { path: path.to_string(), lines, file_symbol, file_info }
    }

    /// Returns the 0-based number of the only line containing `anchor`.
    pub fn find_line(&self, anchor: &str) -> u32 {
        let lines: Vec<usize> = self.lines.iter().enumerate()
            .filter(|(_, line)| line.contains(anchor))
            .map(|(index, _)| index)
            .collect();
        assert_eq!(lines.len(), 1, "`{anchor}` must be on exactly one line, found on {lines:?}");
        lines[0] as u32
    }

    /// Returns the 0-based number of the only line of the body of `class` containing `anchor`.
    pub fn find_line_in(&self, class: &str, anchor: &str) -> u32 {
        let header = |line: &String| line.strip_prefix("class ")
            .and_then(|rest| rest.strip_prefix(class))
            .is_some_and(|rest| rest.starts_with(['(', ':']));
        let first = self.lines.iter().position(header)
            .unwrap_or_else(|| panic!("no `class {class}` in {}", self.path));
        let body = self.lines[first + 1..].iter()
            .take_while(|line| line.is_empty() || line.starts_with([' ', '\t']));
        let lines: Vec<usize> = body.enumerate()
            .filter(|(_, line)| line.contains(anchor))
            .map(|(index, _)| first + index + 1)
            .collect();
        assert_eq!(lines.len(), 1, "`{anchor}` must be on exactly one line of `class {class}`, found on {lines:?}");
        lines[0] as u32
    }

    /// LSP position (UTF-16) of the `char_index`-th char of `needle`, which must appear exactly
    /// once on `line`.
    pub fn position(&self, line: u32, needle: &str, char_index: usize) -> (u32, u32) {
        let text = &self.lines[line as usize];
        assert_eq!(text.matches(needle).count(), 1, "`{needle}` must appear exactly once on line {line}: `{text}`");
        let byte = text.find(needle).unwrap() + needle.char_indices().nth(char_index).unwrap().0;
        (line, text[..byte].encode_utf16().count() as u32)
    }

    /// LSP position (UTF-16) right after `needle`, which must appear exactly once on `line`.
    pub fn position_after(&self, line: u32, needle: &str) -> (u32, u32) {
        let (line, start) = self.position(line, needle, 0);
        (line, start + needle.encode_utf16().count() as u32)
    }

    pub fn hover(&self, session: &mut SessionInfo, (line, character): (u32, u32)) -> String {
        get_hover_markdown(session, self.file_symbol, self.file_info, line, character).unwrap_or_default()
    }

    pub fn definition(&self, session: &mut SessionInfo, (line, character): (u32, u32)) -> Vec<(lsp_types::Uri, lsp_types::Range)> {
        get_definition_locs(session, self.file_symbol, self.file_info, line, character)
            .into_iter().map(|loc| (loc.target_uri, loc.target_range)).collect()
    }

    pub fn completion_labels(&self, session: &mut SessionInfo, (line, character): (u32, u32)) -> Vec<String> {
        labels(CompletionFeature::autocomplete(session, self.file_symbol, self.file_info, None, line, character))
    }

    pub fn semantic_tokens(&self, session: &mut SessionInfo) -> Vec<Tok> {
        semantic_tokens(session, &self.path)
    }
}
