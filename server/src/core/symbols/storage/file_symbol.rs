use crate::core::symbols::symbol_mgr::NarrowingTable;
use crate::{constants::{BuildStatus, BuildSteps, MissingDataSource, OYarn}, core::{file_mgr::NoqaInfo, symbols::{storage::{FileSystemSymbolParent, dependency_mgr::{DependenciesTable, DependentsTable}}, symbol_keys::SymbolKey}}, oyarn};
use crate::utils::HashMap;

use super::symbol_mgr::{SectionRange, SymbolMgr};

#[derive(Debug, Clone)]
pub struct FileSymbol {
    pub name: OYarn,
    pub path: String,
    pub is_external: bool,
    pub(super) current_build_step: BuildSteps,
    pub(super) build_status: BuildStatus,
    pub not_found_paths: Vec<(BuildSteps, Vec<OYarn>)>,
    pub not_found_models: HashMap<OYarn, BuildSteps>,
    pub not_found_data_ids: HashMap<MissingDataSource, BuildSteps>,
    pub (super) in_workspace: bool,
    pub self_import: bool,
    pub dependencies: DependenciesTable,
    pub dependents: DependentsTable,
    pub processed_text_hash: u64,
    pub noqas: NoqaInfo,

    //Trait SymbolMgr
    pub sections: Vec<SectionRange>,

    // parent / child symbols
    parent: FileSystemSymbolParent,
    pub(super) symbols: HashMap<OYarn, HashMap<u32, Vec<SymbolKey>>>,
    pub(super) narrowings: NarrowingTable,
}

impl FileSymbol {

    pub fn new(name: &str, path: &str, parent: FileSystemSymbolParent, is_external: bool) -> Self {
        let mut res = Self {
            name: oyarn!("{}", name),
            path: path.to_string(),
            is_external,
            parent,
            current_build_step: BuildSteps::ARCH,
            build_status: BuildStatus::PENDING,
            not_found_paths: vec![],
            not_found_data_ids: HashMap::default(),
            in_workspace: false,
            self_import: false,
            sections: vec![],
            symbols: HashMap::default(),
            narrowings: NarrowingTable::default(),
            dependencies: DependenciesTable::default(),
            dependents: DependentsTable::default(),
            processed_text_hash: 0,
            not_found_models: HashMap::default(),
            noqas: NoqaInfo::None,
        };
        res._init_symbol_mgr();
        res
    }

    pub fn parent(&self) -> FileSystemSymbolParent {
        self.parent
    }
}
