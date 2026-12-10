use std::path::Path;

use lsp_types::{PartialResultParams, Position, ReferenceContext, ReferenceParams, TextDocumentIdentifier, TextDocumentPositionParams, WorkDoneProgressParams};
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::{Odoo, SyncOdoo};
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::{PathSanitizer, ToFilePath};

use crate::common;

/// A field inside an inline subview belongs to the comodel, not to the enclosing record.
pub fn test_xml_subview_model(mut session: SessionInfo) {
    let module = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons").join("module_xml_subview");
    let views = module.join("views").join("subview_views.xml").sanitize();
    let models = module.join("models").join("subview_models.py").sanitize();
    let views_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&views)).unwrap();
    let views_info = session.file_mgr().get_file_info(&views).unwrap();
    let mut definition_lines = |line: u32, character: u32| {
        common::get_definition_locs(&mut session, views_symbol, views_info, line, character).iter()
            .map(|link| {
                assert_eq!(link.target_uri.to_file_path().unwrap().sanitize(), models);
                link.target_range.start.line
            })
            .collect::<Vec<_>>()
    };

    // directly under the arch: the model of the record
    assert_eq!(definition_lines(6, 29), [7]);
    // inside the inline list of a one2many: its comodel
    assert_eq!(definition_lines(9, 37), [18]);
    // a subview with no resolvable comodel resolves to nothing rather than to the parent
    assert_eq!(definition_lines(14, 37), [] as [u32; 0]);
    // a related one2many gives the comodel of the field it relates to
    assert_eq!(definition_lines(19, 37), [18]);
    // `<groupby>` names a field of the enclosing model
    assert_eq!(definition_lines(32, 31), [9]);
    // and its content resolves against that field's comodel
    assert_eq!(definition_lines(33, 33), [26]);

    // the references of a field of the parent leave out the same name in its subviews
    let params = ReferenceParams {
        text_document_position: TextDocumentPositionParams {
            text_document: TextDocumentIdentifier { uri: FileMgr::pathname2uri(&models) },
            position: Position::new(7, 4),
        },
        context: ReferenceContext { include_declaration: false },
        work_done_progress_params: WorkDoneProgressParams::default(),
        partial_result_params: PartialResultParams::default(),
    };
    let mut in_views = Odoo::handle_references(&mut session, params).unwrap().unwrap_or_default().into_iter()
        .filter(|location| location.uri.to_file_path().unwrap().sanitize() == views)
        .map(|location| (location.range.start.line, location.range.start.character))
        .collect::<Vec<_>>();
    in_views.sort();
    assert_eq!(in_views, [(6, 29), (31, 29)]);
}
