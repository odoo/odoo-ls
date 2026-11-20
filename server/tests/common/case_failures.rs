use std::path::PathBuf;

use lsp_types::{Diagnostic, DiagnosticSeverity, NumberOrString};
use odoo_ls_server::core::diagnostics::{DIAGNOSTIC_INFOS, DiagnosticCode, DiagnosticSetting};
use odoo_ls_server::{threads::SessionInfo, utils::PathSanitizer};

use super::{diag_on_line, get_diagnostics_for_path};

/// Returns the failures of `cases` in `file` of `module_for_diagnostics/models`.
/// Each case is a statement as written, found by its line, then the expected code and the text it
/// points at if invalid, as the only diagnostic of that line, with the code's default severity.
pub fn case_failures(
    session: &mut SessionInfo,
    file: &str,
    cases: &[(&str, Option<(&str, &str)>)],
) -> Vec<String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("data")
        .join("addons")
        .join("module_for_diagnostics")
        .join("models")
        .join(file)
        .sanitize();
    let diagnostics = get_diagnostics_for_path(session, &path);
    let content = std::fs::read_to_string(&path).unwrap();
    let lines: Vec<&str> = content.lines().collect();
    let mut failures = vec![];
    for &(statement, expected) in cases {
        let Some(line) = lines.iter().position(|text| text.trim() == statement) else {
            failures.push(format!("{statement}: no such line in {file}"));
            continue;
        };
        let text = &lines[line];
        let found = diag_on_line(&diagnostics, line as u32);
        let as_expected = match expected {
            None => found.is_empty(),
            Some((code, pointed)) => matches!(found.as_slice(), [diagnostic]
                if matches!(&diagnostic.code, Some(NumberOrString::String(c)) if c == code)
                && diagnostic.severity == default_severity(code)
                && pointed_text(diagnostic, text) == Some(pointed)),
        };
        if !as_expected {
            let found: Vec<_> = found
                .iter()
                .map(|diagnostic| describe(diagnostic, text))
                .collect();
            failures.push(format!("{statement}: expected {expected:?}, got {found:?}"));
        }
    }
    failures
}

/// The severity `code` has by default.
fn default_severity(code: &str) -> Option<DiagnosticSeverity> {
    let code = code.parse::<DiagnosticCode>().ok()?;
    match DIAGNOSTIC_INFOS[&code].default_setting {
        DiagnosticSetting::Error => Some(DiagnosticSeverity::ERROR),
        DiagnosticSetting::Warning => Some(DiagnosticSeverity::WARNING),
        DiagnosticSetting::Info => Some(DiagnosticSeverity::INFORMATION),
        DiagnosticSetting::Hint => Some(DiagnosticSeverity::HINT),
        DiagnosticSetting::Disabled => None,
    }
}

fn pointed_text<'a>(diagnostic: &Diagnostic, line: &'a str) -> Option<&'a str> {
    let range = diagnostic.range;
    if range.start.line != range.end.line {
        return None;
    }
    line.get(range.start.character as usize..range.end.character as usize)
}

fn describe(diagnostic: &Diagnostic, line: &str) -> String {
    let code = match &diagnostic.code {
        Some(NumberOrString::String(code)) => code.clone(),
        other => format!("{other:?}"),
    };
    format!(
        "{code} {:?} on {:?}: {}",
        diagnostic.severity,
        pointed_text(diagnostic, line),
        diagnostic.message
    )
}
