use std::path::Path;

use oxc_linter::{ConfigStore, ConfigStoreBuilder, ExternalPluginStore, LintOptions, Linter, Oxlintrc};
use tracing::{error, info};

use crate::lsp_types_custom::{ConfigDiagnosticAction, ConfigDiagnosticMessage, ConfigDiagnosticMessageLevel};
use crate::threads::SessionInfo;
use crate::utils::HashMap;

/// Tries to build oxlinter with user-provided config file, if present.
/// Falls back to our default config if:
/// - config file not provided
/// - config file content is invalid (e.g. not json, unknown lint rule)
pub fn build_oxlinter(session: &SessionInfo) -> Linter {
    if let Some(path) = session.sync_odoo.config.oxlint_config_path() {
        match load_user_linter(&path) {
            Ok(linter) => {
                info!("Using oxlint config from {path}");
                return linter;
            }
            Err(e) => {
                error!("Invalid oxlint config {path}: {e}");
                session.send_config_diagnostic(ConfigDiagnosticAction::EXTEND, &[
                    ConfigDiagnosticMessage {
                        level: ConfigDiagnosticMessageLevel::ERROR,
                        message: format!("Invalid oxlint config {path}: {e}. Using the default oxlint config."),
                    }
                ]);
            }
        }
    }
    info!("Using default oxlint config");
    default_linter()
}

/// Build Linter using the user provided config file
fn load_user_linter(path: &str) -> Result<Linter, String> {
    Oxlintrc::from_file(Path::new(path))
        .map_err(|e| e.to_string())
        .and_then(build_linter_from)
}

/// Build Linter using our default config
pub fn default_linter() -> Linter {
    let default_rc = Oxlintrc::from_string(include_str!("../default_oxlintrc.json"))
        .expect("valid default oxlint config");
    build_linter_from(default_rc).expect("valid default oxlint config")
}

fn build_linter_from(oxlintrc: Oxlintrc) -> Result<Linter, String> {
    let mut external_plugin_store = ExternalPluginStore::new(false);
    let config = ConfigStoreBuilder::from_oxlintrc(false, oxlintrc, None, &mut external_plugin_store, None)
        .and_then(|builder| builder.build(&mut external_plugin_store))
        .map_err(|e| e.to_string())?;
    let config_store = ConfigStore::new(
        config,
        HashMap::default(),
        external_plugin_store,
    );
    Ok(Linter::new(LintOptions::default(), config_store, None))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::ConfigKey;
    use crate::core::file_mgr::parse_js_inner;
    use crate::core::odoo::{OdooNotification, SyncOdoo};
    use assert_fs::{TempDir, prelude::*};
    use lsp_server::Message;
    use serde_json::Value;

    #[test]
    fn no_unused_expressions_allows_ternary_and_short_circuit_with_calls() {
        let linter = default_linter();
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
        let linter = default_linter();
        let parsed = parse_js_inner("for (const node of [...nodes]) { node.remove(); }", "/mod/static/src/x.js", Some(&linter));
        assert!(!parsed.lint_diagnostics.iter().any(|d| d.code.to_string() == "unicorn(no-useless-spread)"));
    }

    const VALID_CONFIG: &str = r#"{"rules": {"no-unused-expressions": "warn"}}"#;

    fn write_config(temp: &TempDir, contents: &str) -> String {
        let file = temp.child("oxlintrc.json");
        file.write_str(contents).unwrap();
        file.path().display().to_string()
    }

    fn load_user_config(contents: &str) -> Result<Linter, String> {
        let temp = TempDir::new().unwrap();
        load_user_linter(&write_config(&temp, contents))
    }

    /// Config diagnostics sent by `build_oxlinter` with `contents` as user file (none: no path set).
    fn config_messages_on_build(contents: Option<&str>) -> Vec<Value> {
        let temp = TempDir::new().unwrap();
        let mut sync_odoo = SyncOdoo::new();
        if let Some(contents) = contents {
            sync_odoo.config.set_str(ConfigKey::OxlintConfigPath, write_config(&temp, contents));
        }
        let session = SessionInfo::new(&mut sync_odoo);
        build_oxlinter(&session);
        let mut messages = vec![];
        while let Some(message) = session._consume_message() {
            if let Message::Notification(n) = message
                && n.method == OdooNotification::DiagnosticConfig.as_str()
            {
                messages.extend(n.params["messages"].as_array().unwrap().iter().cloned());
            }
        }
        messages
    }

    #[test]
    fn valid_user_config_loads() {
        assert!(load_user_config(VALID_CONFIG).is_ok());
    }

    #[test]
    fn non_json_user_config_does_not_load() {
        assert!(load_user_config("{ not json").is_err());
    }

    #[test]
    fn unknown_rule_in_user_config_does_not_load() {
        assert!(load_user_config(r#"{"rules": {"non-existant-rule": "warn"}}"#).is_err());
    }

    #[test]
    fn build_reports_nothing_without_user_config_or_with_a_valid_one() {
        assert!(config_messages_on_build(None).is_empty());
        assert!(config_messages_on_build(Some(VALID_CONFIG)).is_empty());
    }

    #[test]
    fn build_reports_an_error_when_falling_back_to_default() {
        let messages = config_messages_on_build(Some("{ not json"));
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["level"], 2);
        assert!(messages[0]["message"].as_str().unwrap().ends_with("Using the default oxlint config."));
    }
}
