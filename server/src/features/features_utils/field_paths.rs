use ruff_python_ast::ExprStringLiteral;
use ruff_text_size::{TextRange, TextSize};
use crate::core::evaluation_utils::DeepFieldEvalWalker;
use crate::core::symbols::symbol_keys::{ModelSymbolKey, ModuleKey, SymbolKey};
use crate::features::ast_utils::AstUtils;

use crate::threads::SessionInfo;

use super::string_resolution::SegmentPick;

pub(super) fn find_nested_fields(
    session: &mut SessionInfo,
    base_symbol: ModelSymbolKey,
    from_module: Option<ModuleKey>,
    string: &ExprStringLiteral,
    pick: SegmentPick,
) -> Vec<(SymbolKey, TextRange)> {
    if let SymbolKey::Class(class) = base_symbol.into()
    && session.st()[class]._model.is_none() {
        return vec![];
    }
    find_fields_by_path(session, base_symbol, from_module, string, string.value.to_str(), 0, pick)
}

/// Returns the fields of the field path `path`, written at the index `path_start` of the value of
/// `string`. Each name of the path is a field of the comodel of the one before, starting on `model`.
pub(super) fn find_fields_by_path(
    session: &mut SessionInfo,
    model: ModelSymbolKey,
    from_module: Option<ModuleKey>,
    string: &ExprStringLiteral,
    path: &str,
    path_start: usize,
    pick: SegmentPick,
) -> Vec<(SymbolKey, TextRange)> {
    // Fields of the path, as (start, end) indexes in the string
    let mut segments = vec![];
    let mut segment_start = path_start;
    for name in path.split('.') {
        segments.push((segment_start, segment_start + name.len()));
        segment_start += name.len() + 1;
    }
    let cursor_index = match pick {
        SegmentPick::All => None,
        SegmentPick::Cursor(offset) => {
            let Some(cursor) = AstUtils::index_in_string(string, TextSize::new(offset as u32)) else {
                return vec![]; // Offset is in between implicitly concatenated string parts, or string contains escape sequences
            };
            // The cursor belongs to a field up to the dot after it
            let Some(idx) = segments.iter().position(|&(start, end)| start <= cursor && cursor <= end) else {
                return vec![];
            };
            Some(idx)
        }
    };
    let mut results = vec![];
    let mut deep_field_walker = DeepFieldEvalWalker::new(model.into(), from_module);
    for (idx, field_sub_name) in path.split('.').enumerate() {
        let Some(base_symbol) = deep_field_walker.get_model_symbol(session) else {
            break;
        };
        let field_symbols = deep_field_walker.get_model_fields(session, base_symbol, field_sub_name);
        let (start, end) = segments[idx];
        let segment_range = AstUtils::range_in_file(string, start, end);
        match pick {
            SegmentPick::All => {
                // Not found in the file (escapes, split between parts): do nothing
                if let Some(segment_range) = segment_range {
                    results.extend(field_symbols.into_iter().map(|f| (f, segment_range)));
                }
            },
            SegmentPick::Cursor(_) if cursor_index == Some(idx) => {
                let segment_range = segment_range.unwrap_or(string.range);
                return field_symbols.into_iter().map(|f| (f, segment_range)).collect();
            },
            SegmentPick::Cursor(_) => {},
        }
    }
    results
}
