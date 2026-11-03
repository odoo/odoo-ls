/// Whether an LSP position falls within `range` (end-inclusive)
pub fn position_in_lsp_range(line: u32, character: u32, range: &lsp_types::Range) -> bool {
    let after_start = line > range.start.line
        || (line == range.start.line && character >= range.start.character);
    let before_end = line < range.end.line
        || (line == range.end.line && character <= range.end.character);
    after_start && before_end
}
