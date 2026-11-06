use std::{
    collections::{VecDeque, hash_map}, path::Path, sync::atomic::{AtomicU64, Ordering},
};

use lsp_types::{Diagnostic, DiagnosticTag, Range, SymbolKind};
use ruff_text_size::TextRange;

use crate::{
    Sy, constants::{
        BuildStatus, BuildSteps, LAMBDA_NAME, MissingDataSource, OYarn, PackageType, SymType,
    }, core::{
        build_scheduler::BuildScheduler,
        diagnostics::{DiagnosticCode, create_diagnostic},
        entry_point::EntryPointKey,
        evaluation::{Evaluation, EvaluationSymbolPtr},
        evaluation_context::{Context, ContextKey, ContextValue},
        file_mgr::{FileInfo, FileMgr, NoqaInfo},
        model::{Model, ModelClassesWalker, ModelKey},
        odoo::SyncOdoo,
        python_arch_eval_hooks::get_base_model_symbol,
        symbols::{
            Buildable, Dependencies, ModuleSymbol,
            storage::{
                FileContentParent, FileSystemSymbolParent, SymbolTable,
                buildable::ResettableBuildable as _,
                dependency_mgr::{DependenciesTable, DependentsTable},
                lifecycle::NameTakenError,
                xml::xml_field_symbol::XmlFieldName,
            },
            symbol_keys::{
                BuildableSymbolKey, ClassKey, FunctionKey, KeyValidator, ModuleKey, NamespaceKey,
                RootKey, SourceFileKey, SymbolKey, VariableKey, XmlDataKey, XmlRecordKey,
            },
            symbol_mgr::{ContentSymbols, SectionIndex, SectionRange, SymbolMgr, iter_symbol_keys},
        },
    }, oyarn, threads::SessionInfo, tree::{OYarnExt, Tree}, utils::{HashMap, HashSet, PathSanitizer}, weak_collections::WeakSet,
};

mod pending_invalidations;
pub(crate) use pending_invalidations::PendingInvalidations;

#[derive(Debug)]
pub enum CreateError {
    NothingOnDisk,
    Existing(SymbolKey)
}

impl From<NameTakenError> for CreateError {
    fn from(e: NameTakenError) -> Self { Self::Existing(e.0) }
}

/// State of a get_member_symbol search, shared by the classes it goes through
#[derive(Default)]
struct MemberSearch {
    visited_classes: HashSet<ClassKey>,
    /// ext symbols of the visited classes, grouped by class in the visit order: only used if
    /// no declared member is found in the whole hierarchy
    ext_symbols: Vec<Vec<SymbolKey>>,
}

/// Key of a search in [`MemberCache`]: (target, from_module, flags)
type MemberSearchKey = (SymbolKey, Option<ModuleKey>, u8);
/// Result of [`SymbolTable::get_member_symbol`]: (symbols, diagnostics)
type MemberSearchResult = (Vec<SymbolKey>, Vec<Diagnostic>);

/// Results of [`SymbolTable::get_member_symbol`], reused while the symbols can not change: the cache is only
/// enabled during read-only work (validation of a python file, search of references, see [`MemberCache::start`])
/// and is suspended during any ARCH or ARCH_EVAL build, and emptied when the classes of a model change, a symbol
/// is reset or unloaded. Not used by a search under a noqa, as it filters the diagnostics.
#[derive(Debug, Default)]
pub struct MemberCache {
    /// search key -> member name -> result
    results: HashMap<MemberSearchKey, HashMap<String, MemberSearchResult>>,
    /// Incremented each time the cache is emptied, so that a search during which symbols changed is not stored
    generation: u64,
}

impl MemberCache {
    /// Enables the cache if it is not already. Returns true if it was enabled by this call: [`MemberCache::end`] has then
    /// to be called with this value once the read-only work is done.
    pub fn start(session: &mut SessionInfo) -> bool {
        if session.sync_odoo.member_cache.is_some() {
            return false;
        }
        session.sync_odoo.member_cache = Some(MemberCache::default());
        true
    }

    pub fn end(session: &mut SessionInfo, started: bool) {
        if started {
            session.sync_odoo.member_cache = None;
        }
    }

    /// Disables the cache while symbols are built. Returns whether it was enabled, to give to [`MemberCache::resume`]
    pub fn suspend(session: &mut SessionInfo) -> bool {
        session.sync_odoo.member_cache.take().is_some()
    }

    /// Enables the cache again after [`MemberCache::suspend`], empty as symbols may have changed
    pub fn resume(session: &mut SessionInfo, was_enabled: bool) {
        if was_enabled {
            session.sync_odoo.member_cache = Some(MemberCache { results: HashMap::default(), generation: Self::next_generation() });
        }
    }

    /// Empties the cache, if enabled
    pub fn clear(session: &mut SessionInfo) {
        if let Some(cache) = &mut session.sync_odoo.member_cache {
            cache.results.clear();
            cache.generation = Self::next_generation();
        }
    }

    fn next_generation() -> u64 {
        static GENERATION: AtomicU64 = AtomicU64::new(1);
        GENERATION.fetch_add(1, Ordering::Relaxed)
    }
}

impl SymbolTable {

    pub fn as_symbol_mgr(&self, target: SymbolKey) -> &dyn SymbolMgr {
        self.try_as_symbol_mgr(target).expect("Not a symbol Mgr")
    }

    fn try_as_symbol_mgr(&self, target: SymbolKey) -> Option<&dyn SymbolMgr> {
        FileContentParent::try_from(target).map(|p| p.as_symbol_mgr(self)).ok()
    }

    pub fn as_mut_symbol_mgr(&mut self, target: SymbolKey) -> &mut dyn SymbolMgr {
        match target {
            SymbolKey::File(f) => &mut self[f],
            SymbolKey::Class(c) => &mut self[c],
            SymbolKey::Function(f) => &mut self[f],
            SymbolKey::Module(m) => &mut self[m],
            SymbolKey::PythonPackage(p) => &mut self[p],
            _ => {panic!("Not a symbol Mgr");}
        }
    }

    fn try_name(&self, target: SymbolKey) -> Option<&OYarn> {
        match target {
            SymbolKey::Root(k) => Some(&self[k].name),
            SymbolKey::DiskDir(k) => Some(&self[k].name),
            SymbolKey::Namespace(k) => Some(&self[k].name),
            SymbolKey::PythonPackage(k) => Some(&self[k].name),
            SymbolKey::Module(k) => Some(&self[k].name),
            SymbolKey::File(k) => Some(&self[k].name),
            SymbolKey::Compiled(k) => Some(&self[k].name),
            SymbolKey::Class(k) => Some(&self[k].name),
            SymbolKey::Function(k) => Some(&self[k].name),
            SymbolKey::Variable(k) => Some(&self[k].name),
            SymbolKey::XmlFile(k) => Some(&self[k].name),
            SymbolKey::CsvFile(k) => Some(&self[k].name),
            SymbolKey::JsFile(k) => Some(&self[k].name),
            SymbolKey::XmlRecord(_) => None,
            SymbolKey::XmlField(_) => None,
            SymbolKey::XmlMenuItem(_) => None,
            SymbolKey::XmlTemplate(_) => None,
            SymbolKey::XmlAsset(_) => None,
            SymbolKey::XmlDelete(_) => None,
        }
    }

    pub fn name(&self, target: impl Into<SymbolKey>) -> &OYarn {
        let sym_key = target.into();
        match self.try_name(sym_key) {
            Some(name) => name,
            None => panic!("{} does not have a name", sym_key.typ()),
        }
    }

    /// Representation of symbol for features like hover. For symbols without a name, use a fallback representation.
    pub fn repr(&self, target: impl Into<SymbolKey>) -> OYarn {
        let sym_key = target.into();
        match sym_key {
            SymbolKey::XmlRecord(key) => oyarn!(
                "<xml record>{}",
                self[key]
                    .xml_id
                    .as_ref()
                    .map(|id| format!(" xml_id: ({id})"))
                    .unwrap_or_default()
            ),
            SymbolKey::XmlField(key) => oyarn!(
                "<xml field> (name: {}){}",
                self[key]
                    .field_name,
                self[key]
                    .text
                    .as_ref()
                    .map(|t| format!(", text_value: ({t})"))
                    .unwrap_or_default()
            ),
            SymbolKey::XmlMenuItem(key) => oyarn!(
                "<xml menuitem>{}",
                self[key]
                    .xml_id
                    .as_ref()
                    .map(|id| format!(" xml_id: ({id})"))
                    .unwrap_or_default()
            ),
            SymbolKey::XmlTemplate(key) => oyarn!(
                "<xml template>{}",
                self[key]
                    .xml_id
                    .as_ref()
                    .map(|id| format!(" xml_id: ({id})"))
                    .unwrap_or_default()
            ),
            SymbolKey::XmlAsset(key) => oyarn!(
                "<xml asset>{}",
                self[key]
                    .xml_id
                    .as_ref()
                    .map(|id| format!(" xml_id: ({id})"))
                    .unwrap_or_default()
            ),
            SymbolKey::XmlDelete(key) => oyarn!(
                "<xml delete>{}",
                self[key]
                    .xml_id
                    .as_ref()
                    .map(|id| format!(" xml_id: ({id})"))
                    .unwrap_or_default()
            ),
            _ => self.try_name(sym_key).cloned().unwrap_or_else(|| oyarn!("unknown")),
        }
    }

    pub fn doc_string(&self, target: impl Into<SymbolKey>) -> Option<&String> {
        match target.into() {
            SymbolKey::Class(k) => self[k].doc_string.as_ref(),
            SymbolKey::Function(k) => self[k].doc_string.as_ref(),
            _ => None
        }
    }

    pub fn is_external(&self, target: SymbolKey) -> bool {
        match target {
            SymbolKey::Root(_) => true,
            SymbolKey::DiskDir(d) => self[d].is_external,
            SymbolKey::Namespace(n) => self[n].is_external,
            SymbolKey::PythonPackage(p) => self[p].is_external,
            SymbolKey::Module(m) => self[m].is_external,
            SymbolKey::File(f) => self[f].is_external,
            SymbolKey::Compiled(c) => self[c].is_external,
            SymbolKey::Class(c) => self[c].is_external,
            SymbolKey::Function(f) => self[f].is_external,
            SymbolKey::Variable(v) => self[v].is_external,
            SymbolKey::XmlFile(x) => self[x].is_external,
            SymbolKey::XmlRecord(x) => self[x].is_external,
            SymbolKey::XmlField(x) => self[x].is_external,
            SymbolKey::XmlMenuItem(x) => self[x].is_external,
            SymbolKey::XmlTemplate(x) => self[x].is_external,
            SymbolKey::XmlAsset(x) => self[x].is_external,
            SymbolKey::XmlDelete(x) => self[x].is_external,
            SymbolKey::CsvFile(c) => self[c].is_external,
            SymbolKey::JsFile(j) => self[j].is_external,
        }
    }

    pub fn set_is_external(&mut self, target: SymbolKey, external: bool) {
        match target {
            SymbolKey::Root(_) => {},
            SymbolKey::DiskDir(d) => self[d].is_external = external,
            SymbolKey::Namespace(n) => self[n].is_external = external,
            SymbolKey::Module(m) => self[m].is_external = external,
            SymbolKey::PythonPackage(p) => self[p].is_external = external,
            SymbolKey::File(f) => self[f].is_external = external,
            SymbolKey::Compiled(c) => self[c].is_external = external,
            SymbolKey::Class(c) => self[c].is_external = external,
            SymbolKey::Function(f) => self[f].is_external = external,
            SymbolKey::Variable(v) => self[v].is_external = external,
            SymbolKey::XmlFile(x) => self[x].is_external = external,
            SymbolKey::XmlRecord(x) => self[x].is_external = external,
            SymbolKey::XmlField(x) => self[x].is_external = external,
            SymbolKey::XmlMenuItem(x) => self[x].is_external = external,
            SymbolKey::XmlTemplate(x) => self[x].is_external = external,
            SymbolKey::XmlAsset(x) => self[x].is_external = external,
            SymbolKey::XmlDelete(x) => self[x].is_external = external,
            SymbolKey::CsvFile(c) => self[c].is_external = external,
            SymbolKey::JsFile(j) => self[j].is_external = external,
        }
    }

    pub fn has_range(&self, target: SymbolKey) -> bool {
        match target {
            SymbolKey::Root(_) => false,
            SymbolKey::DiskDir(_) => false,
            SymbolKey::Namespace(_) => false,
            SymbolKey::PythonPackage(_) => false,
            SymbolKey::Module(_) => false,
            SymbolKey::File(_) => false,
            SymbolKey::Compiled(_) => false,
            SymbolKey::Class(_) => true,
            SymbolKey::Function(_) => true,
            SymbolKey::Variable(_) => true,
            SymbolKey::XmlFile(_) => false,
            SymbolKey::XmlRecord(_) => true,
            SymbolKey::XmlField(_) => true,
            SymbolKey::XmlMenuItem(_) => true,
            SymbolKey::XmlTemplate(_) => true,
            SymbolKey::XmlAsset(_) => true,
            SymbolKey::XmlDelete(_) => true,
            SymbolKey::CsvFile(_) => false,
            SymbolKey::JsFile(_) => false,
        }
    }

    pub fn range(&self, target: SymbolKey) -> TextRange {
        match target {
            SymbolKey::Root(_) => panic!(),
            SymbolKey::DiskDir(_) => panic!(),
            SymbolKey::Namespace(_) => panic!(),
            SymbolKey::PythonPackage(_) => panic!(),
            SymbolKey::Module(_) => panic!(),
            SymbolKey::File(_) => panic!(),
            SymbolKey::Compiled(_) => panic!(),
            SymbolKey::Class(c) => self[c].range,
            SymbolKey::Function(f) => self[f].range,
            SymbolKey::Variable(v) => self[v].range,
            SymbolKey::XmlFile(_) => panic!(),
            SymbolKey::XmlRecord(x) => self[x].range,
            SymbolKey::XmlField(x) => self[x].range,
            SymbolKey::XmlMenuItem(x) => self[x].range,
            SymbolKey::XmlTemplate(x) => self[x].range,
            SymbolKey::XmlAsset(x) => self[x].range,
            SymbolKey::XmlDelete(x) => self[x].range,
            SymbolKey::CsvFile(_) => panic!(),
            SymbolKey::JsFile(_) => panic!(),
        }
    }

    pub fn body_range(&self, target: SymbolKey) -> Option<TextRange> {
        match target {
            SymbolKey::Root(_) => None,
            SymbolKey::DiskDir(_) => None,
            SymbolKey::Namespace(_) => None,
            SymbolKey::PythonPackage(_) => None,
            SymbolKey::Module(_) => None,
            SymbolKey::File(_) => None,
            SymbolKey::Compiled(_) => None,
            SymbolKey::Class(c) => Some(self[c].body_range),
            SymbolKey::Function(f) => Some(self[f].body_range),
            SymbolKey::Variable(_) => None,
            SymbolKey::XmlFile(_) => None,
            SymbolKey::XmlRecord(_) => None,
            SymbolKey::XmlField(_) => None,
            SymbolKey::XmlMenuItem(_) => None,
            SymbolKey::XmlTemplate(_) => None,
            SymbolKey::XmlAsset(_) => None,
            SymbolKey::XmlDelete(_) => None,
            SymbolKey::CsvFile(_) => None,
            SymbolKey::JsFile(_) => None,
        }
    }

    /* 
    * Return the header range of a class or function, by substracting the body of the element from the full range.
    * Require a fileInfo key to use the lineIndex and get the line before the body, or a less precise end range will be returned
    */
    pub fn header_range(&self, target: SymbolKey, file_info: Option<&FileInfo>) -> Option<TextRange> {
        let range = self.range(target);
        if let Some(body_range) = self.body_range(target)
        && body_range.start() > range.start() {
            let end = match file_info {
                Some(file_info)=> {
                    file_info.prev_line_end(body_range.start())
                        .filter(|&end| end > range.start())
                        .unwrap_or(body_range.start())
                },
                None => body_range.start(),
            };
            return Some(TextRange::new(range.start(), end));
        }
        None
    }

    pub fn parent(&self, target: impl Into<SymbolKey>) -> Option<SymbolKey> {
        match target.into() {
            SymbolKey::Root(_) => None,
            SymbolKey::DiskDir(k) => Some(self[k].parent().into()),
            SymbolKey::Namespace(k) => Some(self[k].parent().into()),
            SymbolKey::PythonPackage(k) => Some(self[k].parent().into()),
            SymbolKey::Module(k) => Some(self[k].parent().into()),
            SymbolKey::File(k) => Some(self[k].parent().into()),
            SymbolKey::Compiled(k) => Some(self[k].parent().into()),
            SymbolKey::Class(k) => Some(self[k].parent().into()),
            SymbolKey::Function(k) => Some(self[k].parent().into()),
            SymbolKey::Variable(k) => Some(self[k].parent().into()),
            SymbolKey::XmlFile(x) => Some(self[x].parent().into()),
            SymbolKey::XmlRecord(x) => Some(self[x].parent().into()),
            SymbolKey::XmlField(x) => Some(self[x].parent().into()),
            SymbolKey::XmlMenuItem(x) => Some(self[x].parent().into()),
            SymbolKey::XmlTemplate(x) => Some(self[x].parent().into()),
            SymbolKey::XmlAsset(x) => Some(self[x].parent().into()),
            SymbolKey::XmlDelete(x) => Some(self[x].parent().into()),
            SymbolKey::CsvFile(c) => Some(self[c].parent().into()),
            SymbolKey::JsFile(j) => Some(self[j].parent().into()),
        }
    }

    pub fn paths(&self, target: SymbolKey) -> Vec<String> {
        match target {
            SymbolKey::Root(_) => vec![],
            SymbolKey::Namespace(n) => self[n].paths(),
            SymbolKey::DiskDir(d) => vec![self[d].path.clone()],
            SymbolKey::PythonPackage(p) => vec![self[p].path.clone()],
            SymbolKey::Module(m) => vec![self[m].path.clone()],
            SymbolKey::File(f) => vec![self[f].path.clone()],
            SymbolKey::Compiled(c) => vec![self[c].path.clone()],
            SymbolKey::Class(_) => vec![],
            SymbolKey::Function(_) => vec![],
            SymbolKey::Variable(_) => vec![],
            SymbolKey::XmlFile(x) => vec![self[x].path.clone()],
            SymbolKey::XmlRecord(_) => vec![],
            SymbolKey::XmlField(_) => vec![],
            SymbolKey::XmlMenuItem(_) => vec![],
            SymbolKey::XmlTemplate(_) => vec![],
            SymbolKey::XmlAsset(_) => vec![],
            SymbolKey::XmlDelete(_) => vec![],
            SymbolKey::CsvFile(c) => vec![self[c].path.clone()],
            SymbolKey::JsFile(j) => vec![self[j].path.clone()],
        }
    }

    pub fn path(&self, target: SourceFileKey) -> &str {
        match target {
            SourceFileKey::PythonPackage(p) => &self[p].path,
            SourceFileKey::Module(m) => &self[m].path,
            SourceFileKey::File(f) => &self[f].path,
            SourceFileKey::XmlFile(x) => &self[x].path,
            SourceFileKey::CsvFile(c) => &self[c].path,
            SourceFileKey::JsFile(j) => &self[j].path,
        }
    }

    /// like `path`, but with `__init__.py` for packages and modules.
    pub fn file_path(&self, target: SourceFileKey) -> &str {
        match target {
            SourceFileKey::PythonPackage(p) => &self[p].init_path,
            SourceFileKey::Module(m) => &self[m].init_path,
            SourceFileKey::File(f) => &self[f].path,
            SourceFileKey::XmlFile(x) => &self[x].path,
            SourceFileKey::CsvFile(c) => &self[c].path,
            SourceFileKey::JsFile(j) => &self[j].path,
        }
    }

    fn dependencies_mut(&mut self, target: SourceFileKey) -> &mut DependenciesTable {
        match target {
            SourceFileKey::File(k) => &mut self[k].dependencies,
            SourceFileKey::XmlFile(k) => &mut self[k].dependencies,
            SourceFileKey::CsvFile(k) => &mut self[k].dependencies,
            SourceFileKey::PythonPackage(p) => &mut self[p].dependencies,
            SourceFileKey::Module(k) => &mut self[k].dependencies,
            SourceFileKey::JsFile(j) => &mut self[j].dependencies,
        }
    }

    pub fn dependents(&self, target: SourceFileKey) -> &DependentsTable {
        match target {
            SourceFileKey::PythonPackage(p) => self[p].dependents(),
            SourceFileKey::Module(m) => self[m].dependents(),
            SourceFileKey::File(f) => self[f].dependents(),
            SourceFileKey::XmlFile(x) => self[x].dependents(),
            SourceFileKey::CsvFile(c) => self[c].dependents(),
            SourceFileKey::JsFile(j) => self[j].dependents(),
        }
    }

    fn dependents_as_mut(&mut self, target: SourceFileKey) -> &mut DependentsTable {
        match target {
            SourceFileKey::File(f) => &mut self[f].dependents,
            SourceFileKey::XmlFile(x) => &mut self[x].dependents,
            SourceFileKey::CsvFile(c) => &mut self[c].dependents,
            SourceFileKey::PythonPackage(p) => &mut self[p].dependents,
            SourceFileKey::Module(k) => &mut self[k].dependents,
            SourceFileKey::JsFile(j) => &mut self[j].dependents,
        }
    }

    pub fn in_workspace(&self, target: SymbolKey) -> bool {
        match target {
            SymbolKey::Root(_) => false,
            SymbolKey::Namespace(n) => self[n].in_workspace,
            SymbolKey::DiskDir(d) => self[d].in_workspace,
            SymbolKey::Module(m) => self[m].is_in_workspace(),
            SymbolKey::PythonPackage(p) => self[p].is_in_workspace(),
            SymbolKey::File(f) => self[f].is_in_workspace(),
            SymbolKey::Compiled(_) => panic!(),
            SymbolKey::Class(_) => panic!(),
            SymbolKey::Function(_) => panic!(),
            SymbolKey::Variable(_) => panic!(),
            SymbolKey::XmlFile(x) => self[x].is_in_workspace(),
            SymbolKey::XmlRecord(_) => panic!(),
            SymbolKey::XmlField(_) => panic!(),
            SymbolKey::XmlMenuItem(_) => panic!(),
            SymbolKey::XmlTemplate(_) => panic!(),
            SymbolKey::XmlAsset(_) => panic!(),
            SymbolKey::XmlDelete(_) => panic!(),
            SymbolKey::CsvFile(c) => self[c].is_in_workspace(),
            SymbolKey::JsFile(j) => self[j].is_in_workspace(),
        }
    }

    pub fn set_in_workspace(&mut self, target: SymbolKey, in_workspace: bool) {
        match target {
            SymbolKey::Root(_) => panic!(),
            SymbolKey::Namespace(n) => { self[n].in_workspace = in_workspace },
            SymbolKey::DiskDir(d) => { self[d].in_workspace = in_workspace; },
            SymbolKey::Module(m) => self[m].set_in_workspace(in_workspace),
            SymbolKey::PythonPackage(p) => self[p].set_in_workspace(in_workspace),
            SymbolKey::File(f) => self[f].set_in_workspace(in_workspace),
            SymbolKey::Compiled(_) => panic!(),
            SymbolKey::Class(_) => panic!(),
            SymbolKey::Function(_) => panic!(),
            SymbolKey::Variable(_) => panic!(),
            SymbolKey::XmlFile(x) => self[x].set_in_workspace(in_workspace),
            SymbolKey::XmlRecord(_) => panic!(),
            SymbolKey::XmlField(_) => panic!(),
            SymbolKey::XmlMenuItem(_) => panic!(),
            SymbolKey::XmlTemplate(_) => panic!(),
            SymbolKey::XmlAsset(_) => panic!(),
            SymbolKey::XmlDelete(_) => panic!(),
            SymbolKey::CsvFile(c) => self[c].set_in_workspace(in_workspace),
            SymbolKey::JsFile(j) => self[j].set_in_workspace(in_workspace),
        }
    }


    pub fn build_status(&self, target: BuildableSymbolKey, step: BuildSteps) -> BuildStatus {
        debug_assert!(self.is_key_valid(target)); // expect valid key (self in Symbol method)
        match target {
            BuildableSymbolKey::PythonPackage(k) => self[k].get_build_status(step),
            BuildableSymbolKey::Module(k) => self[k].get_build_status(step),
            BuildableSymbolKey::File(k) => self[k].get_build_status(step),
            BuildableSymbolKey::Function(k) => self[k].get_build_status(step),
            BuildableSymbolKey::XmlFile(k) => self[k].get_build_status(step),
            BuildableSymbolKey::CsvFile(k) => self[k].get_build_status(step),
            BuildableSymbolKey::JsFile(j) => self[j].get_build_status(step),
        }
    }

    pub fn set_build_status(&mut self, target: BuildableSymbolKey, step: BuildSteps, status: BuildStatus) {
        debug_assert!(self.is_key_valid(target)); // expect valid key (self in Symbol method)
        match target {
            BuildableSymbolKey::PythonPackage(k) => self[k].set_build_status(step, status),
            BuildableSymbolKey::Module(k) => self[k].set_build_status(step, status),
            BuildableSymbolKey::File(k) => self[k].set_build_status(step, status),
            BuildableSymbolKey::Function(k) => self[k].set_build_status(step, status),
            BuildableSymbolKey::XmlFile(k) => self[k].set_build_status(step, status),
            BuildableSymbolKey::CsvFile(k) => self[k].set_build_status(step, status),
            BuildableSymbolKey::JsFile(j) => self[j].set_build_status(step, status),
        }
    }

    pub fn ready_for_step(&self, target: BuildableSymbolKey, step: BuildSteps) -> bool {
        debug_assert!(self.is_key_valid(target)); // expect valid key (self in Symbol method)
        let previous_step = self.previous_build_step(target, step);
        if let Some(prev_step) = previous_step
        && self.build_status(target, prev_step) != BuildStatus::DONE {
            return false;
        }
        //To do a function, we have to check that the file ARCH and ARCH_EVAL is done, as we could need variables in it.
        if matches!(target, BuildableSymbolKey::Function(_)) {
            let file = self.get_file(target.into()).unwrap();
            if step == BuildSteps::ARCH_EVAL && self.build_status(file.into(), BuildSteps::ARCH) != BuildStatus::DONE
            || step == BuildSteps::VALIDATION && self.build_status(file.into(), BuildSteps::ARCH_EVAL) != BuildStatus::DONE {
                return false;
            }
        }
        self.build_status(target, step) == BuildStatus::PENDING
    }

    pub fn get_current_build_step(&self, target: BuildableSymbolKey) -> BuildSteps {
        match target {
            BuildableSymbolKey::Function(k) => self[k].get_current_build_step(),
            BuildableSymbolKey::File(k) => self[k].get_current_build_step(),
            BuildableSymbolKey::Module(k) => self[k].get_current_build_step(),
            BuildableSymbolKey::PythonPackage(k) => self[k].get_current_build_step(),
            BuildableSymbolKey::XmlFile(k) => self[k].get_current_build_step(),
            BuildableSymbolKey::CsvFile(k) => self[k].get_current_build_step(),
            BuildableSymbolKey::JsFile(j) => self[j].get_current_build_step(),
        }
    }

    pub fn previous_build_step(&self, target: BuildableSymbolKey, step: BuildSteps) -> Option<BuildSteps> {
        match target {
            BuildableSymbolKey::PythonPackage(k) => self[k].previous_build_step(step),
            BuildableSymbolKey::Module(k) => self[k].previous_build_step(step),
            BuildableSymbolKey::File(k) => self[k].previous_build_step(step),
            BuildableSymbolKey::Function(k) => self[k].previous_build_step(step),
            BuildableSymbolKey::XmlFile(k) => self[k].previous_build_step(step),
            BuildableSymbolKey::CsvFile(k) => self[k].previous_build_step(step),
            BuildableSymbolKey::JsFile(j) => self[j].previous_build_step(step),
        }
    }

    pub fn first_step(&self, target: BuildableSymbolKey) -> BuildSteps {
        match target {
            BuildableSymbolKey::Function(k) => self[k].first_step(),
            BuildableSymbolKey::File(k) => self[k].first_step(),
            BuildableSymbolKey::Module(k) => self[k].first_step(),
            BuildableSymbolKey::PythonPackage(k) => self[k].first_step(),
            BuildableSymbolKey::XmlFile(k) => self[k].first_step(),
            BuildableSymbolKey::CsvFile(k) => self[k].first_step(),
            BuildableSymbolKey::JsFile(j) => self[j].first_step(),
        }
    }

    pub fn iter_symbols(&self, target: SymbolKey) -> hash_map::Iter<'_, OYarn, HashMap<u32, Vec<SymbolKey>>> {
        match target {
            SymbolKey::File(f) => {
                self[f].symbols().iter()
            }
            SymbolKey::Root(_) => panic!(),
            SymbolKey::Namespace(_) => panic!(),
            SymbolKey::DiskDir(_) => panic!(),
            SymbolKey::Module(m) => self[m].symbols().iter(),
            SymbolKey::PythonPackage(p) => self[p].symbols().iter(),
            SymbolKey::Compiled(_) => panic!(),
            SymbolKey::Class(c) => {
                self[c].symbols().iter()
            },
            SymbolKey::Function(f) => {
                self[f].symbols().iter()
            },
            SymbolKey::Variable(_) => panic!(),
            SymbolKey::XmlFile(_) => panic!("despite having symbols, XmlFileSymbol doesn't support sections"),
            SymbolKey::XmlRecord(_) => panic!(),
            SymbolKey::XmlField(_) => panic!(),
            SymbolKey::XmlMenuItem(_) => panic!(),
            SymbolKey::XmlTemplate(_) => panic!(),
            SymbolKey::XmlAsset(_) => panic!(),
            SymbolKey::XmlDelete(_) => panic!(),
            SymbolKey::CsvFile(_) => panic!(),
            SymbolKey::JsFile(_) => panic!(),
        }
    }

    pub fn evaluations(&self, target: SymbolKey) -> Option<&Vec<Evaluation>> {
        match target {
            SymbolKey::File(_) => { None },
            SymbolKey::Root(_) => { None },
            SymbolKey::Namespace(_) => { None },
            SymbolKey::DiskDir(_) => { None },
            SymbolKey::PythonPackage(_) => { None },
            SymbolKey::Module(_) => { None },
            SymbolKey::Compiled(_) => { None },
            SymbolKey::Class(_) => { None },
            SymbolKey::Function(f) => Some(&self[f].evaluations),
            SymbolKey::Variable(v) => Some(&self[v].evaluations),
            SymbolKey::XmlFile(_) => None,
            SymbolKey::XmlRecord(_) => None,
            SymbolKey::XmlField(_) => None,
            SymbolKey::XmlMenuItem(_) => None,
            SymbolKey::XmlTemplate(_) => None,
            SymbolKey::XmlAsset(_) => None,
            SymbolKey::XmlDelete(_) => None,
            SymbolKey::CsvFile(_) => None,
            SymbolKey::JsFile(_) => None,
        }
    }

    pub fn set_evaluations(&mut self, target: SymbolKey, data: Vec<Evaluation>) {
        match target {
            SymbolKey::File(_) => { panic!() },
            SymbolKey::Root(_) => { panic!() },
            SymbolKey::Namespace(_) => { panic!() },
            SymbolKey::DiskDir(_) => { panic!() },
            SymbolKey::PythonPackage(_) => { panic!() },
            SymbolKey::Module(_) => { panic!() },
            SymbolKey::Compiled(_) => { panic!() },
            SymbolKey::Class(_) => { panic!() },
            SymbolKey::Function(f) => { self[f].evaluations = data; },
            SymbolKey::Variable(v) => { self[v].evaluations = data; },
            SymbolKey::XmlFile(_) => { panic!() },
            SymbolKey::XmlRecord(_) => { panic!() },
            SymbolKey::XmlField(_) => { panic!() },
            SymbolKey::XmlMenuItem(_) => { panic!() },
            SymbolKey::XmlTemplate(_) => { panic!() },
            SymbolKey::XmlAsset(_) => { panic!() },
            SymbolKey::XmlDelete(_) => { panic!() },
            SymbolKey::CsvFile(_) => { panic!() },
            SymbolKey::JsFile(_) => { panic!() },
        }
    }

    pub fn not_found_paths(&self, target: SourceFileKey) -> &[(BuildSteps, Vec<OYarn>)] {
        match target {
            SourceFileKey::File(f) => { &self[f].not_found_paths },
            SourceFileKey::Module(m) => &self[m].not_found_paths,
            SourceFileKey::PythonPackage(p) => &self[p].not_found_paths,
            SourceFileKey::XmlFile(x) => &self[x].not_found_paths,
            SourceFileKey::CsvFile(c) => &self[c].not_found_paths,
            SourceFileKey::JsFile(j) => &self[j].not_found_paths,
        }
    }

    pub fn not_found_paths_mut(&mut self, target: SourceFileKey) -> &mut Vec<(BuildSteps, Vec<OYarn>)> {
        match target {
            SourceFileKey::File(f) => &mut self[f].not_found_paths,
            SourceFileKey::Module(m) => &mut self[m].not_found_paths,
            SourceFileKey::PythonPackage(p) => &mut self[p].not_found_paths,
            SourceFileKey::XmlFile(x) => &mut self[x].not_found_paths,
            SourceFileKey::CsvFile(x) => &mut self[x].not_found_paths,
            SourceFileKey::JsFile(j) => &mut self[j].not_found_paths,
        }
    }

    pub fn not_found_models(&self, target: SourceFileKey) -> Option<&HashMap<OYarn, BuildSteps>> {
        match target {
            SourceFileKey::File(f) => Some(&self[f].not_found_models),
            SourceFileKey::XmlFile(f) => Some(&self[f].not_found_models),
            SourceFileKey::Module(m) => Some(&self[m].not_found_models),
            SourceFileKey::PythonPackage(_) => None,
            SourceFileKey::CsvFile(_) => None,
            SourceFileKey::JsFile(_) => None,
        }
    }

    pub fn not_found_models_mut(&mut self, target: SourceFileKey) -> Option<&mut HashMap<OYarn, BuildSteps>> {
        match target {
            SourceFileKey::File(f) => Some(&mut self[f].not_found_models),
            SourceFileKey::XmlFile(f) => Some(&mut self[f].not_found_models),
            SourceFileKey::Module(m) => Some(&mut self[m].not_found_models),
            SourceFileKey::PythonPackage(_) => None,
            SourceFileKey::CsvFile(_) => None,
            SourceFileKey::JsFile(_) => None,
        }
    }

    pub fn not_found_data_ids(&self, target: SourceFileKey) -> Option<&HashMap<MissingDataSource, BuildSteps>> {
        match target {
            SourceFileKey::File(f) => Some(&self[f].not_found_data_ids),
            SourceFileKey::XmlFile(f) => Some(&self[f].not_found_data_ids),
            SourceFileKey::Module(m) => Some(&self[m].not_found_data_ids),
            SourceFileKey::PythonPackage(_) => None,
            SourceFileKey::CsvFile(c) => Some(&self[c].not_found_data_ids),
            SourceFileKey::JsFile(j) => Some(&self[j].not_found_data_ids),
        }
    }

    pub fn not_found_data_ids_mut(&mut self, target: SourceFileKey) -> Option<&mut HashMap<MissingDataSource, BuildSteps>> {
        match target {
            SourceFileKey::File(f) => Some(&mut self[f].not_found_data_ids),
            SourceFileKey::XmlFile(f) => Some(&mut self[f].not_found_data_ids),
            SourceFileKey::Module(m) => Some(&mut self[m].not_found_data_ids),
            SourceFileKey::PythonPackage(_) => None,
            SourceFileKey::CsvFile(c) => Some(&mut self[c].not_found_data_ids),
            SourceFileKey::JsFile(j) => Some(&mut self[j].not_found_data_ids),
        }
    }

    /* Helper to merge dependencies eval_from_ast will fill when called. To be called on a file/package... */
    pub fn insert_dependencies(&mut self, target: SourceFileKey, deps: &[Vec<SourceFileKey>], current_step: BuildSteps) {
        for (step, dependencies) in deps.iter().enumerate() {
            let dep_level = BuildSteps::from(step as i32);
            for &dependency in dependencies {
                if target != dependency {
                    self.add_dependency(target, dependency, current_step, dep_level);
                }
            }
        }
    }

    ///Given a path, create the appropriated symbol and attach it to the given parent
    pub fn create_from_path(session: &mut SessionInfo, path: &Path, parent: FileSystemSymbolParent, require_module: bool) -> Result<SymbolKey, CreateError> {
        // a new member of `parent`
        MemberCache::clear(session);
        if require_module {
            let FileSystemSymbolParent::Namespace(addons) = parent else {
                return Err(CreateError::NothingOnDisk);
            };
            return Self::create_module_from_path(session, path, addons).map(SymbolKey::from)
        }
        let name: String = if path.is_dir() {
            path.components().next_back().unwrap().as_os_str().to_str().unwrap().to_string()
        } else {
            path.with_extension("").components().next_back().unwrap().as_os_str().to_str().unwrap().to_string()
        };
        let path_str = path.sanitize_cow();
        if path_str.ends_with(".py") || path_str.ends_with(".pyi") || FileMgr::is_untitled(&path_str) {
            return Ok(session.st_mut().add_new_file(parent, &name, &path_str)?.into());
        }
        if path_str.ends_with(".js") && !session.sync_odoo.config.is_javascript_disabled()
            && let FileSystemSymbolParent::DiskDir(d) = parent
        {
            //js file created here is because of js in a custom entrypoint, and that should be created under a diskdir.
            //JS files under a Module should be created by the module loading, through load_assets
            let js_file = session.sync_odoo.symbol_table.add_new_js_file(&mut session.sync_odoo.entry_point_mgr, d.into(), &name, &path_str)?;
            return Ok(js_file.into());
        }
        let main_entry_tree = session.sync_odoo.get_main_entry_tree(parent);
        if main_entry_tree == (&["odoo", "addons"], &[]) && path.join("__manifest__.py").exists() {
            if let FileSystemSymbolParent::Namespace(addons) = parent {
                let module = Self::add_new_module_package(session, addons, &name, path)?;
                let dir_name = session.st()[module].dir_name.clone();
                session.sync_odoo.modules.insert(dir_name, module.into());
                return Ok(module.into());
            } else {
                if path.join("__init__.py").exists() || path.join("__init__.pyi").exists() {
                    let i_ext = if path.join("__init__.py").exists() { "" } else { "i" };
                    let package_key = session.st_mut().add_new_python_package(parent, &name, &path_str, i_ext)?;
                    return Ok(package_key.into());
                } else {
                    return Err(CreateError::NothingOnDisk);
                }
            }
        } else {
            let symbol_table = session.st_mut();
            if path.join("__init__.py").exists() || path.join("__init__.pyi").exists() {
                if main_entry_tree == (&["odoo"], &[]) && path_str.ends_with("addons") {
                    //Force namespace for odoo/addons
                    let namespace_key = symbol_table.add_new_namespace(parent, &name, &path_str)?;
                    return Ok(namespace_key.into());
                } else {
                    let i_ext = if path.join("__init__.py").exists() { "" } else { "i" };
                    let package_key = symbol_table.add_new_python_package(parent, &name, &path_str, i_ext)?;
                    return Ok(package_key.into());
                }
            } else if path.is_dir() {
                let namespace_key = symbol_table.add_new_namespace(parent, &name, &path_str)?;
                return Ok(namespace_key.into());
            }
        }
        Err(CreateError::NothingOnDisk)
    }

    pub fn create_module_from_path(session: &mut SessionInfo, path: &Path, addons: NamespaceKey) -> Result<ModuleKey, CreateError> {
        let main_entry_tree = session.sync_odoo.get_main_entry_tree(addons);
        if !(main_entry_tree == (&["odoo", "addons"], &[]) && path.join("__manifest__.py").exists()) {
            return Err(CreateError::NothingOnDisk);
        }
        let name = path.components().next_back().unwrap().as_os_str().to_str().unwrap();
        let module = Self::add_new_module_package(session, addons, name, path)?;
        let dir_name = session.sync_odoo.symbol_table[module].dir_name.clone();
        session.sync_odoo.modules.insert(dir_name, module.into());
        Ok(module)
    }

    fn get_tree_helper(&self, symbol_key: SymbolKey) -> (Tree, RootKey) {
        let mut tree = Tree::default();
        let mut current_key = symbol_key;
        while !matches!(current_key, SymbolKey::Root(_)) {
            if self.is_file_content(current_key) {
                tree.1.push(self.name(current_key).clone());
            } else {
                tree.0.push(self.name(current_key).clone());
            }
            current_key = self.parent(current_key).unwrap();
        }
        let root = current_key.unwrap_root_key();
        tree.0.reverse();
        tree.1.reverse();
        (tree, root)
    }


    pub fn get_tree(&self, symbol_key: impl Into<SymbolKey>) -> Tree {
        self.get_tree_helper(symbol_key.into()).0
    }

    pub fn get_tree_and_entry(&self, symbol_key: SymbolKey) -> (Tree, EntryPointKey) {
        let (tree, root_key) = self.get_tree_helper(symbol_key);
        let entry = self[root_key].entry_point();
        (tree, entry)
    }

    /**
     * Return the tree without the entrypoint tree.
     * As long as the tree starts with the entrypoint tree,
     * otherwise return the full tree, even if it is related to an entrypoint.
     * Which is possible due to relative imports e.g. `from ..module import X`.
     */
    pub fn get_local_tree(session: &SessionInfo, symbol_key: SymbolKey) -> Tree {
        let (mut tree, entry) = session.st().get_tree_and_entry(symbol_key);
        let entry_tree = &session.ep_mgr()[entry].tree();
        if tree.0.starts_with(entry_tree) {
            tree.0.drain(0..entry_tree.len());
        }
        tree
    }

    /// Searches for a symbol at the given tree, starting from the target symbol.
    ///
    /// Note:
    /// The generic type `S` allows for flexibility: `tree` can be a tuple of `&[OYarn]` or `&[&str]`
    /// To call this function with a param of type `Tree`, transform it into its slice form: `tree.as_slice()`
    pub fn get_symbol<S: AsRef<str>>(
        &self,
        target: SymbolKey,
        tree: (&[S], &[S]),
        position: u32,
    ) -> Vec<SymbolKey> {
        let (symbol_tree_files, symbol_tree_content) = tree;
        if symbol_tree_files.is_empty() && symbol_tree_content.is_empty() {
            return vec![];
        }
        let mut iter_sym: Vec<SymbolKey> = vec![target];
        // Walk the file paths
        for section_name in symbol_tree_files {
            iter_sym = iter_sym
                .iter()
                .filter_map(|&sym| self.get_module_symbol(sym, section_name.as_ref()))
                .collect();
            if iter_sym.is_empty() {
                return vec![];
            }
        }
        // Walk the content paths, capturing every symbol
        for content_name in symbol_tree_content {
            iter_sym = iter_sym
                .iter()
                .flat_map(|&sym| {
                    self.get_sub_symbol(sym, content_name.as_ref(), position)
                        .symbols
                })
                .collect();
            if iter_sym.is_empty() {
                return vec![];
            }
        }
        iter_sym
    }

    /*
    Return a symbol that is in module symbols (symbol that represent something on disk - file, package, namespace)
     */
    pub fn get_module_symbol(&self, target: SymbolKey, name: &str) -> Option<SymbolKey> {
        FileSystemSymbolParent::try_from(target).ok()?.get_child(self, name)
    }

    /**
     * Return all symbol before the given position that match the name in the body of the symbol
     * Return all the symbols that are valid as last declaration for the given position
     */
    pub fn get_content_symbol(&self, target: SymbolKey, name: &str, position: u32) -> ContentSymbols {
        let Some(target_sym_mgr) = self.try_as_symbol_mgr(target) else {
            return ContentSymbols::default();
        };
        let sections = target_sym_mgr.symbols().get(name);
        let mut content = if let Some(sections) = sections {
            let section: SectionRange = target_sym_mgr.get_section_for(position);
            self.get_loc_symbol(target_sym_mgr, sections, position, &SectionIndex::INDEX(section.index), &mut HashSet::default())
        } else {
            ContentSymbols::default()
        };
        // ext symbols of a class are instance attributes, not names of its body: they are handled by get_member_symbol.
        // Functions are not modules either: their ext symbols are attributes of the function object (see get_sub_symbol)
        if matches!(target, SymbolKey::File(_) | SymbolKey::Module(_) | SymbolKey::PythonPackage(_)) {
            let ext_sym = self.get_ext_symbol(target, name);
            if !ext_sym.is_empty() {
                content.symbols.extend(ext_sym.into_iter().map(SymbolKey::from));
                content.always_defined = true;
            }
        }
        content
    }

    /// Return all symbols before the given position that are visible in the body of this symbol.
    pub fn get_all_visible_symbols(&self, target: SymbolKey, name_prefix: &str, position: u32) -> HashMap<OYarn, Vec<SymbolKey>> {
        let Some(target_sym_mgr) = self.try_as_symbol_mgr(target) else {
            return HashMap::default();
        };
        let mut result = HashMap::default();
        let current_section = target_sym_mgr.get_section_for(position);
        let current_index = SectionIndex::INDEX(current_section.index);

        for (name, section_map) in target_sym_mgr.symbols().iter() {
            if !name.starts_with(name_prefix) {
                continue;
            }
            let mut seen = HashSet::default();
            let content = self.get_loc_symbol(target_sym_mgr, section_map, position, &current_index, &mut seen);

            if !content.symbols.is_empty() {
                result.insert(name.clone(), content.symbols);
            }
        }
        // only ext symbols injected into a file are names of its body (see get_content_symbol)
        if matches!(target, SymbolKey::File(_)) {
            for (name, ext_symbols) in self.get_all_ext_symbols(target, name_prefix) {
                result.entry(name).or_default().extend(ext_symbols.into_iter().map(SymbolKey::from));
            }
        }
        result
    }


    /**
     * Return a symbol that can be called from outside of the body of the symbol
     */
    pub fn get_sub_symbol(&self, target: SymbolKey, name: &str, position: u32) -> ContentSymbols {
        match target {
            SymbolKey::Class(_) | SymbolKey::File(_) | SymbolKey::PythonPackage(_) | SymbolKey::Module(_) => {
                self.get_content_symbol(target, name, position)
            },
            SymbolKey::Function(_) | SymbolKey::Namespace(_) => ContentSymbols {
                symbols: self.get_ext_symbol(target, name).into_iter().map(SymbolKey::from).collect(),
                always_defined: true,
            },
            _ => ContentSymbols::default(),
        }
    }

    ///given all the sections of a symbol and a position, return all the Symbols that can represent the symbol
    pub fn get_loc_symbol(&self, target: &dyn SymbolMgr, map: &HashMap<u32, Vec<SymbolKey>>, position: u32, index: &SectionIndex, acc: &mut HashSet<u32>) -> ContentSymbols {
        let mut res = ContentSymbols::default();
        match index {
                SectionIndex::NONE => { return res; },
                SectionIndex::INDEX(index) => {
                if acc.contains(index){
                    res.always_defined = true;
                    return res;
                }
                let section = target.get_sections().get(*index as usize).unwrap();
                //take index and try to find an evaluation. if no evaluation is found, search in previous index, and mix evaluation if there is multiple precedences
                if let Some(symbols) = map.get(index) {
                    for &sym_key in symbols.iter().rev() {
                        if self.range(sym_key).start().to_u32() < position {
                            res.symbols.push(sym_key);
                            break;
                        }
                    }
                }
                acc.insert(*index);
                if !res.symbols.is_empty() {
                    res.always_defined = true;
                    return res;
                }
                res = self.get_loc_symbol(target, map, position, &section.previous_indexes, acc);
            },
            SectionIndex::OR(indexes) => {
                if indexes.is_empty() {
                    unreachable!("Or indexes should not be empty")
                }
                res.always_defined = true;
                for index in indexes.iter() {
                    let sub_result = self.get_loc_symbol(target, map, position, index, acc);
                    res.symbols.extend(sub_result.symbols);
                    res.always_defined = res.always_defined && sub_result.always_defined;
                }
            }
        }
        res
   }

    pub fn get_all_dependencies(&self, target: SourceFileKey, step: BuildSteps) -> &[WeakSet<SourceFileKey>] {
        match target {
            SourceFileKey::Module(m) => self[m].get_all_dependencies(step as usize),
            SourceFileKey::PythonPackage(p) => self[p].get_all_dependencies(step as usize),
            SourceFileKey::File(f) => self[f].get_all_dependencies(step as usize),
            SourceFileKey::XmlFile(x) => self[x].get_all_dependencies(step as usize),
            SourceFileKey::CsvFile(c) => self[c].get_all_dependencies(step as usize),
            SourceFileKey::JsFile(j) => self[j].get_all_dependencies(step as usize),
        }
    }

    /**Add a symbol as dependency on the step of the other symbol for the build level.
    * -> The build of the 'step' of 'target' requires the build of 'dep_level' of 'dependency' to be done */
    pub fn add_dependency(&mut self, target: SourceFileKey, dependency: SourceFileKey, step:BuildSteps, dep_level:BuildSteps) {
        if dep_level > step {
            panic!("Can't add dependency for step {:?} and level {:?}", step, dep_level)
        }
        if target == dependency {
            return;
        }
        if !self.in_workspace(target.into()) || !self.in_workspace(dependency.into()) {
            return;
        }
        let step_i = step as usize;
        let level_i = dep_level as usize;

        // register `depends_on` as a dependency of `target`
        self.dependencies_mut(target)[step_i][level_i].insert(dependency);

        // register `target` as a dependent of `depends_on`
        self.dependents_as_mut(dependency)[level_i][step_i - level_i].insert(target);
    }

    /// Invalidate `symbol` from `step`: it is reset to `step` and queued to be built again, and so are the
    /// steps of its dependents that depend on it.
    ///
    /// As this function can delete symbols (ext_symbols), it should not be run inside any build. That's why the
    /// build loops defer the invalidations, and apply them at the end of each build phase (see
    /// `BuildScheduler::build_one`). Use `BuildScheduler::defer_invalidations` if you have to use this method in
    /// another build scope, to avoid cache misses.
    pub fn invalidate(session: &mut SessionInfo, symbol: SourceFileKey, step: BuildSteps) {
        Self::request_reset(session, symbol, step);
        let pending = session.sync_odoo.build_scheduler.pending_invalidations();
        if pending.are_deferred() {
            // The dependents are read once `symbol` is reset: until then, a symbol can be built with what `symbol`
            // built before, and register as its dependent. It has to be built again too.
            pending.request_dependents_invalidation(symbol, step);
        } else {
            Self::invalidate_dependents(session, symbol, step);
        }
    }

    /// Invalidate the steps of the dependents of `symbol` (and of the files of `symbol` if it's a module or a
    /// package) that depend on its steps from `step` (see [`Self::invalidate`]). The dependents are read right
    /// away. Used alone for an unloaded `symbol`, that does not have to be reset, and whose dependents are
    /// removed with it.
    pub fn invalidate_dependents(session: &mut SessionInfo, symbol: SourceFileKey, step: BuildSteps) {
        let mut vec_to_invalidate = VecDeque::from([symbol]);
        while let Some(ref_to_inv) = vec_to_invalidate.pop_front() {
            let in_workspace = session.st().in_workspace(ref_to_inv.into());
            // every level from `step` is not reached anymore: dependents have to rebuild the step that depends on it
            for level in (step as usize)..=(BuildSteps::VALIDATION as usize) {
                if !in_workspace {
                    break;
                }
                let dependents = &session.st().dependents(ref_to_inv)[level];
                let mut build_queue = vec![];
                for (offset, hashset) in dependents.iter().enumerate() {
                    for sym in hashset.iter_valid(session.st()) {
                        if !session.st().is_symbol_in_parents(sym.into(), ref_to_inv.into()) {
                            build_queue.push((BuildSteps::from((level + offset) as i32), sym));
                        }
                    }
                }
                for (dep_step, sym) in build_queue {
                    Self::request_reset(session, sym, dep_step);
                }
                if level == BuildSteps::ARCH_EVAL as usize {
                    for (model, from_module) in session.st().iter_all_model_keys(session, ref_to_inv.into()) {
                        Model::add_dependents_to_validation(session, model, from_module);
                    }
                }
            }
            if let Ok(parent) = FileSystemSymbolParent::try_from(SymbolKey::from(ref_to_inv)) {
                let all_module_symbols = parent.children(session.st());
                for sym in all_module_symbols.into_iter().filter_map(|s| s.as_source_file_key()) {
                    vec_to_invalidate.push_back(sym);
                }
            }
        }
    }

    /// Reset `symbol` to `step`, or request it while something is being built (see [`Self::invalidate`])
    fn request_reset(session: &mut SessionInfo, symbol: SourceFileKey, step: BuildSteps) {
        if !session.sync_odoo.build_scheduler.pending_invalidations().are_deferred() {
            Self::reset(session, symbol, step);
            return;
        }
        let current_step = session.st().get_current_build_step(symbol.into());
        let status = session.st().build_status(symbol.into(), current_step);
        // The reset is overtaken if `symbol` did not build `step` yet: it will build it with what changed. Same
        // if `symbol` is building it, as it is the build that changes it: resetting it would rebuild it again and
        // again. But not if the change is made by the build of another symbol nested in its build, that may have
        // used what changed already (see `BuildScheduler::is_innermost_build`). Only its sub functions, that are
        // not built with it, are invalidated (and its validation done again if it is done by then, see
        // `apply_pending_invalidations`).
        let overtaken = step > current_step || (step == current_step && match status {
            BuildStatus::PENDING => true,
            BuildStatus::IN_PROGRESS => BuildScheduler::is_innermost_build(session, symbol),
            _ => false,
        });
        if overtaken {
            // still queued, as a reset would: a pending symbol can be out of the queues
            BuildScheduler::queue(session, symbol);
            //even if VALIDATION is not done, maybe sub_function already are when this reset is required, so we have to invalidate them
            session.sync_odoo.build_scheduler.pending_invalidations().request_sub_functions_invalidation(symbol);
        } else {
            session.sync_odoo.build_scheduler.pending_invalidations().request_reset(symbol, step);
        }
    }

    /// Reset `symbol` to `step` and queue it to be built again. Its sub functions are reset too, to be built
    /// again before its validation, and the ext symbols it injected if its ARCH_EVAL is reset, as it injects
    /// them again.
    fn reset(session: &mut SessionInfo, symbol: SourceFileKey, step: BuildSteps) {
        let already_queued = session.st().build_status(symbol.into(), step) == BuildStatus::PENDING
            && BuildScheduler::is_queued(session, symbol);
        let functions_reset = Self::invalidate_sub_functions(session, symbol);
        if already_queued && !functions_reset {
            // already waiting for `step` with the same functions to build: nothing to reset or queue again
            return;
        }
        if step <= BuildSteps::ARCH_EVAL {
            // cached members may be ext symbols of `symbol`
            MemberCache::clear(session);
            session.st_mut().remove_ext_symbols(symbol.into());
        }
        session.st_mut().reset_build_status(symbol.into(), step, BuildStatus::PENDING);
        BuildScheduler::queue(session, symbol);
    }

    /// Apply the invalidations requested while something was being built (see [`Self::invalidate`]).
    /// Must be called while nothing is being built: at the end of a build phase.
    /// Returns true if anything was invalidated, as symbols may have been queued again.
    pub fn apply_pending_invalidations(session: &mut SessionInfo) -> bool {
        let mut applied = false;
        loop {
            let resets = session.sync_odoo.build_scheduler.pending_invalidations().take_resets();
            for &(symbol, step) in &resets {
                // not if the step was built too many times by the current rebuild, invalidated in a loop
                if session.st().is_key_valid(symbol) && BuildScheduler::may_reset(session, symbol, step) {
                    Self::reset(session, symbol, step);
                    applied = true;
                }
            }
            // after the resets: the dependents request their own resets. They are applied right away, or by the
            // next turn of the loop if the invalidations are still deferred (`BuildScheduler::process_rebuilds`
            // defers them until it ends): they must not wait for the end of the next phase, as its builds would
            // use what the dependents built before.
            let dependents = session.sync_odoo.build_scheduler.pending_invalidations().take_dependents_invalidations();
            for &(symbol, step) in &dependents {
                if session.st().is_key_valid(symbol) {
                    Self::invalidate_dependents(session, symbol, step);
                    applied = true;
                }
            }
            if resets.is_empty() && dependents.is_empty() {
                break;
            }
        }
        while let Some(file) = session.sync_odoo.build_scheduler.pending_invalidations()
            .pop_sub_functions_invalidation(&session.sync_odoo.symbol_table)
        {
            if session.st().build_status(file.into(), BuildSteps::VALIDATION) == BuildStatus::DONE {
                // the validation of `file` used the evaluations of its functions: validate it again with
                // them (resetting its sub functions, and queuing them with its validation)
                Self::reset(session, file, BuildSteps::VALIDATION);
            } else {
                // its functions are queued with its validation, still to come
                Self::invalidate_sub_functions(session, file);
            }
            applied = true;
        }
        applied
    }

    /* set a build status, but any value is allowed.
     * /!\ This should only be used by invalidate, so it's why it's private.
     */
    fn reset_build_status(&mut self, target: BuildableSymbolKey, step: BuildSteps, status: BuildStatus) {
        match target {
            BuildableSymbolKey::File(f) => self[f].reset_build_status(step, status),
            BuildableSymbolKey::Module(m) => self[m].reset_build_status(step, status),
            BuildableSymbolKey::PythonPackage(p) => self[p].reset_build_status(step, status),
            BuildableSymbolKey::XmlFile(x) => self[x].reset_build_status(step, status),
            BuildableSymbolKey::CsvFile(c) => self[c].reset_build_status(step, status),
            BuildableSymbolKey::JsFile(j) => self[j].reset_build_status(step, status),
            BuildableSymbolKey::Function(f) => self[f].reset_build_status(step, status),
        }
    }

    /// Reset the functions of `target` back to ARCH_EVAL, clearing their evaluations. They are built
    /// again by the function queues of the BuildScheduler once `target` is queued for its validation.
    /// Applied right away (unless held, see `BuildScheduler::hold_sub_functions_invalidations`): it must
    /// not be called while something is being built, see [`Self::invalidate`].
    /// Returns true if a function has been reset now (and so may have to be queued again). Always false if
    /// the invalidation is held.
    pub fn invalidate_sub_functions(session: &mut SessionInfo, target: SourceFileKey) -> bool {
        let pending = session.sync_odoo.build_scheduler.pending_invalidations();
        if pending.are_sub_functions_held() {
            pending.request_sub_functions_invalidation(target);
            return false;
        }
        let mut reset = false;
        for func_key in session.st().iter_inner_functions(target.into()) {
            let func = &session.st()[func_key];
            if func.evaluations.is_empty() && func.get_build_status(BuildSteps::ARCH_EVAL) == BuildStatus::PENDING {
                continue; // already reset: its ext symbols are already removed
            }
            // the ext symbols injected by the function are created again by its ARCH_EVAL
            // (and cached members may be some of them, or depend on its evaluations)
            MemberCache::clear(session);
            session.st_mut().remove_ext_symbols(func_key.into());
            let func = &mut session.st_mut()[func_key];
            func.evaluations.clear();
            func.reset_build_status(BuildSteps::ARCH_EVAL, BuildStatus::PENDING);
            reset = true;
        }
        BuildScheduler::queue_functions(session, target);
        reset
    }

    pub fn previous_step_done(&self, target: BuildableSymbolKey, step: BuildSteps) -> bool {
        let current_step = self.get_current_build_step(target);
        let Some(previous_step) = self.previous_build_step(target, step) else {return true};
        if current_step == previous_step {
            return self.build_status(target, previous_step) == BuildStatus::DONE
        }
        current_step > previous_step
    }

    pub fn is_file_content(&self, target: SymbolKey) -> bool {
        match target {
            SymbolKey::Root(_)
            | SymbolKey::Namespace(_)
            | SymbolKey::DiskDir(_)
            | SymbolKey::PythonPackage(_)
            | SymbolKey::Module(_)
            | SymbolKey::File(_)
            | SymbolKey::Compiled(_)
            | SymbolKey::XmlFile(_)
            | SymbolKey::CsvFile(_)
            | SymbolKey::JsFile(_) => false,
            SymbolKey::Class(_)
            | SymbolKey::Function(_)
            | SymbolKey::Variable(_)
            | SymbolKey::XmlRecord(_)
            | SymbolKey::XmlField(_)
            | SymbolKey::XmlMenuItem(_)
            | SymbolKey::XmlTemplate(_)
            | SymbolKey::XmlAsset(_)
            | SymbolKey::XmlDelete(_) => true,
        }
    }


    ///return true if to_test is in parents of symbol or equal to it.
    pub fn is_symbol_in_parents(&self, symbol: SymbolKey, to_test: SymbolKey) -> bool {
        self.has_in_parents(symbol, to_test, false)
    }

    pub fn set_processed_text_hash(&mut self, target: SourceFileKey, hash: u64) {
        match target {
            SourceFileKey::File(f) => self[f].processed_text_hash = hash,
            SourceFileKey::Module(m) => self[m].processed_text_hash = hash,
            SourceFileKey::PythonPackage(p) => self[p].processed_text_hash = hash,
            SourceFileKey::XmlFile(x) => self[x].processed_text_hash = hash,
            SourceFileKey::CsvFile(c) => self[c].processed_text_hash = hash,
            SourceFileKey::JsFile(j) => self[j].processed_text_hash = hash,
        }
    }

    pub fn get_processed_text_hash(&self, target: SourceFileKey) -> u64 {
        match target {
            SourceFileKey::File(f) => self[f].processed_text_hash,
            SourceFileKey::Module(m) => self[m].processed_text_hash,
            SourceFileKey::PythonPackage(p) => self[p].processed_text_hash,
            SourceFileKey::XmlFile(x) => self[x].processed_text_hash,
            SourceFileKey::CsvFile(c) => self[c].processed_text_hash,
            SourceFileKey::JsFile(j) => self[j].processed_text_hash,
        }
    }

    pub fn set_noqas(&mut self, target: SymbolKey, noqa: NoqaInfo) {
        match target {
            SymbolKey::File(f) => self[f].noqas = noqa,
            SymbolKey::DiskDir(_) => panic!("set_noqas called on DiskDir"),
            SymbolKey::Module(m) => self[m].noqas = noqa,
            SymbolKey::PythonPackage(p) => self[p].noqas = noqa,

            SymbolKey::Function(f) => self[f].noqas = noqa,
            SymbolKey::Root(_) => panic!("set_noqas called on Root"),
            SymbolKey::Namespace(_) => panic!("set_noqas called on Namespace"),
            SymbolKey::Compiled(_) => panic!("set_noqas called on Compiled"),
            SymbolKey::Class(c) => self[c].noqas = noqa,
            SymbolKey::Variable(_) => panic!("set_noqas called on Variable"),
            SymbolKey::XmlFile(x) => self[x].noqas = noqa,
            SymbolKey::XmlRecord(_) => panic!("set_noqas called on XmlRecord"),
            SymbolKey::XmlField(_) => panic!("set_noqas called on XmlField"),
            SymbolKey::XmlMenuItem(_) => panic!("set_noqas called on XmlMenuItem"),
            SymbolKey::XmlTemplate(_) => panic!("set_noqas called on XmlTemplate"),
            SymbolKey::XmlAsset(_) => panic!("set_noqas called on XmlAsset"),
            SymbolKey::XmlDelete(_) => panic!("set_noqas called on XmlDelete"),
            SymbolKey::CsvFile(c) => self[c].noqas = noqa,
            SymbolKey::JsFile(j) => self[j].noqas = noqa,
        }
    }

    pub fn get_noqas(&self, target: SymbolKey) -> NoqaInfo {
        match target {
            SymbolKey::File(f) => self[f].noqas.clone(),
            SymbolKey::Module(m) => self[m].noqas.clone(),
            SymbolKey::PythonPackage(p) => self[p].noqas.clone(),
            SymbolKey::DiskDir(_) => panic!("get_noqas called on DiskDir"),
            SymbolKey::Function(f) => self[f].noqas.clone(),
            SymbolKey::Root(_) => panic!("get_noqas called on Root"),
            SymbolKey::Namespace(_) => panic!("get_noqas called on Namespace"),
            SymbolKey::Compiled(_) => panic!("get_noqas called on Compiled"),
            SymbolKey::Class(c) => self[c].noqas.clone(),
            SymbolKey::Variable(_) => panic!("get_noqas called on Variable"),
            SymbolKey::XmlFile(x) => self[x].noqas.clone(),
            SymbolKey::XmlRecord(_) => panic!("get_noqas called on XmlRecord"),
            SymbolKey::XmlField(_) => panic!("set_noqas called on XmlField"),
            SymbolKey::XmlMenuItem(_) => panic!("get_noqas called on XmlMenuItem"),
            SymbolKey::XmlTemplate(_) => panic!("get_noqas called on XmlTemplate"),
            SymbolKey::XmlAsset(_) => panic!("get_noqas called on XmlAsset"),
            SymbolKey::XmlDelete(_) => panic!("get_noqas called on XmlDelete"),
            SymbolKey::CsvFile(c) => self[c].noqas.clone(),
            SymbolKey::JsFile(j) => self[j].noqas.clone(),
        }
    }

    pub fn get_in_parents(&self, target: SymbolKey, sym_types: &[SymType], stop_same_file: bool) -> Option<SymbolKey> {
        let mut current = target;
        loop {
            let current_type = current.typ();
            if sym_types.contains(&current_type) {
                return Some(current);
            }
            if stop_same_file && matches!(current_type, SymType::FILE | SymType::PACKAGE(_)) {
                return None;
            }
            current = self.parent(current)?;
        }
    }

    pub fn get_root(&self, target: SymbolKey) -> RootKey {
        let mut current = target;
        while let Some(parent) = self.parent(current) {
            current = parent;
        }
        current.unwrap_root_key()
    }

    pub fn get_entry(&self, target: impl Into<SymbolKey>) -> EntryPointKey {
        let root = self.get_root(target.into());
        self[root].entry_point()
    }

    pub fn has_in_parents(&self, symbol: SymbolKey, to_test: SymbolKey, stop_same_file: bool) -> bool {
        let mut current = symbol;
        loop {
            if current == to_test {
                return true;
            }
            if stop_same_file && matches!(current.typ(), SymType::FILE | SymType::PACKAGE(_)) {
                return false;
            }
            let Some(parent) = self.parent(current) else {
                return false;
            };
            current = parent;
        }
    }

    /// get a Symbol that has the same given range and name
    pub fn get_positioned_symbol(&self, target: SymbolKey, name: &str, range: &TextRange) -> Option<SymbolKey> {
        if let Some(symbols) = match target {
            SymbolKey::Class(c) => { self[c].symbols().get(name) },
            SymbolKey::File(f) => {self[f].symbols().get(name)},
            SymbolKey::Function(f) => {self[f].symbols().get(name)},
            SymbolKey::Module(m) => {self[m].symbols().get(name)},
            SymbolKey::PythonPackage(p) => {self[p].symbols().get(name)},
            _ => {None}
        } {
            for sym_list in symbols.values() {
                for &key in sym_list.iter() {
                    if self.range(key).start() == range.start() {
                        return Some(key);
                    }
                }
            }
        }
        None
    }

    pub fn get_file(&self, target: SymbolKey) -> Option<SourceFileKey> {
        let mut key = target;
        loop {
            match key {
                SymbolKey::File(f) => return Some(f.into()),
                SymbolKey::Module(m) => return Some(m.into()),
                SymbolKey::PythonPackage(p) => return Some(p.into()),
                SymbolKey::XmlFile(x) => return Some(x.into()),
                SymbolKey::CsvFile(c) => return Some(c.into()),
                SymbolKey::JsFile(js) => return Some(js.into()),
                _ => {}
            }
            key = self.parent(key)?;
        }
    }

    pub fn parent_file_or_function(&self, target: SymbolKey) -> Option<SymbolKey> {
        self.get_in_parents(
            target,
            &[
                SymType::FILE,
                SymType::JS_FILE,
                SymType::XML_FILE,
                SymType::CSV_FILE,
                SymType::PACKAGE(PackageType::PYTHON_PACKAGE),
                SymType::PACKAGE(PackageType::MODULE),
                SymType::FUNCTION,
            ],
            false,
        )
    }

    pub fn find_module(&self, key: impl Into<SymbolKey>) -> Option<ModuleKey> {
        let mut key = key.into();
        loop {
            if let SymbolKey::Module(module) = key {
                return Some(module);
            }
            key = self.parent(key)?;
        }
    }

    fn next_refs_class(session: &mut SessionInfo, class_key: ClassKey, context: Option<&Context>, symbol_context: &Context) -> Vec<EvaluationSymbolPtr> {
        //if current symbol is a descriptor, we have to resolve __get__ method before going further
        let mut res = Vec::new();
        let mut base_attr = symbol_context.get(ContextKey::BaseAttr);
        if base_attr.is_none() {
            //search in context (used in decorators to indicate on which base the field is searched)
            if let Some(context) = context {
                base_attr = context.get(ContextKey::BaseAttr);
            }
        }
        let Some(base_attr) = base_attr else {
            return res;
        };
        let Some(base_attr) = base_attr.as_symbol().upgrade(session.st()) else {
            return res;
        };
        if !matches!(base_attr, SymbolKey::Class(_)) {
            return res;
        }

        let get_method = Self::get_member_symbol(session, class_key.into(), "__get__", None, true, false, false, true, false).0.first().copied();
        let Some(SymbolKey::Function(get_method)) = get_method else {
            return res;
        };
        SyncOdoo::ensure_func_evaluations(session, get_method);
        let evaluations = session.st()[get_method].evaluations.clone();
        let merged_context = if let Some(context) = context {
            &Context::merge(context, symbol_context)
        } else {
            symbol_context
        };
        for get_method_eval in evaluations.iter() {
            let get_result = get_method_eval.symbol.get_symbol_as_weak(session, Some(merged_context), &mut vec![], None);
            if !get_result.weak.is_expired(session.st()) {
                let mut eval = Evaluation::eval_from_symbol(session.st(), get_result.weak, get_result.instance);
                match eval.symbol.get_mut_symbol_ptr() {
                    EvaluationSymbolPtr::WEAK(weak) | EvaluationSymbolPtr::SELF(weak) => {
                        if let Some(eval_sym) = weak.weak.upgrade(session.st())
                            && eval_sym == class_key {
                                continue;
                            }
                        weak.context.insert(ContextKey::BaseAttr, ContextValue::SYMBOL(base_attr.into()));
                        res.push(eval.symbol.get_symbol_ptr().clone());
                    },
                    _ => {}
                }
            }
        }
        res
    }

    fn next_refs_variable(session: &mut SessionInfo, key: VariableKey, context: Option<&Context>, symbol_context: &Context) -> Vec<EvaluationSymbolPtr> {
        let evaluations = session.sync_odoo.symbol_table[key].evaluations.clone();
        Self::next_refs_of_evaluations(session, evaluations, context, symbol_context)
    }

    /* A property (including cached_property/lazy_property) exposes the type of its return value
    when accessed as an attribute, so we follow the function's evaluations just like a variable's.
    This also lets evaluation hooks placed on the property (e.g. Environment.user) contribute. */
    fn next_refs_property_function(session: &mut SessionInfo, key: FunctionKey, context: Option<&Context>, symbol_context: &Context) -> Vec<EvaluationSymbolPtr> {
        SyncOdoo::ensure_func_evaluations(session, key);
        let evaluations = session.sync_odoo.symbol_table[key].evaluations.clone();
        Self::next_refs_of_evaluations(session, evaluations, context, symbol_context)
    }

    fn next_refs_of_evaluations(session: &mut SessionInfo, evaluations: Vec<Evaluation>, context: Option<&Context>, symbol_context: &Context) -> Vec<EvaluationSymbolPtr> {
        let mut res = Vec::new();
        let ctx = if let Some(context) = context {
            &Context::merge(symbol_context, context)
        } else {
            symbol_context
        };
        for eval in evaluations.iter() {
            let mut sym = eval.symbol.get_symbol(session, Some(ctx), &mut vec![], None);
            if let EvaluationSymbolPtr::WEAK(w) | EvaluationSymbolPtr::SELF(w) = &mut sym {
                if let Some(base_attr) = symbol_context.get(ContextKey::BaseAttr)
                    && !w.context.get(ContextKey::IsAttrOfInstance).map(|x| x.as_bool()).unwrap_or(false) {
                        w.context.insert(ContextKey::BaseAttr, base_attr.clone());
                    }
                if let Some(base_attr) = symbol_context.get(ContextKey::IsAttrOfInstance)
                    && !w.context.get(ContextKey::IsAttrOfInstance).map(|x| x.as_bool()).unwrap_or(false) {
                        w.context.insert(ContextKey::IsAttrOfInstance, base_attr.clone());
                    }
            }
            if !sym.is_expired_if_weak(&session.sync_odoo.symbol_table) {
                res.push(sym);
            }
        }
        res
    }

    /* /!\ we want to keep instance = True if the evaluation we are following was set to True! */
    fn propagate_instance(next_refs: Vec<EvaluationSymbolPtr>, instance: Option<bool>) -> Vec<EvaluationSymbolPtr> {
        if instance.is_none_or(|instance|!instance) {
            return next_refs;
        }
        next_refs.into_iter().map(|mut next_ref| {
            if let EvaluationSymbolPtr::WEAK(ref mut weak) | EvaluationSymbolPtr::SELF(ref mut weak) = next_ref {
                weak.instance = Some(true);
            }
            next_ref
        }).collect()
    }

    /*given a Symbol, give all the Symbol that are evaluated as valid evaluation for it.
    example:
    ====
    a = 5
    if X:
        a = Test()
    else:
        a = Object()
    print(a)
    ====
    next_refs on the 'a' in the print will return a SymbolRef to Test and one to Object
    */
    fn next_refs(session: &mut SessionInfo, symbol_key: SymbolKey, context: Option<&Context>, symbol_context: &Context, stop_on_type: bool) -> Vec<EvaluationSymbolPtr> {
        match symbol_key {
            SymbolKey::Class(c) if !stop_on_type => Self::next_refs_class(session, c, context, symbol_context),
            SymbolKey::Variable(v) => Self::next_refs_variable(session, v, context, symbol_context),
            SymbolKey::Function(f) if session.sync_odoo.symbol_table[f].is_property => Self::next_refs_property_function(session, f, context, symbol_context),
            _ => vec![],
        }
    }

    /*
    Follow evaluation of current symbol until type, value or end of the chain, depending or the parameters.
    If a symbol in the chain is a descriptor, return the __get__ return evaluation.
    If filter_on_tree is set, stop following when one of the symbols in the chain is in the tree, and only return those symbols.
        */
    pub fn follow_ref(evaluation: &EvaluationSymbolPtr, session: &mut SessionInfo, context: Option<&Context>, stop_on_type: bool, stop_on_value: bool, filter_on_tree: Option<(&[&str], &[&str])>, max_scope: Option<SymbolKey>) -> Vec<EvaluationSymbolPtr> {
        /// Symbol Identity inside follow_ref
        /// SymbolKey + instance + context (identity keys only)
        #[derive(Hash, PartialEq, Eq)]
        struct FollowRefSymID {
            sym: SymbolKey,
            instance: Option<bool>,
            context: Context,
        }
        let default_result = match filter_on_tree.as_ref() {
            Some(_) => vec![],
            None => vec![evaluation.clone()],
        };
        let stop_on_tree_syms = filter_on_tree.map(|tree| session.sync_odoo.get_symbol("", tree, u32::MAX));
        if matches!(stop_on_tree_syms.as_ref(), Some(syms) if syms.is_empty()) {
            // can't find the tree symbol, stop here
            return default_result;
        }
        let EvaluationSymbolPtr::WEAK(w) = evaluation else {
            // Non-weak evaluations are final
            return default_result
        };
        let Some(symbol_key) = w.weak.upgrade(session.st()) else {
            return default_result;
        };
        if stop_on_value
            && let Some(evals) = session.st().evaluations(symbol_key) {
                for eval in evals.iter() {
                    if eval.value.is_some() {
                        return default_result;
                    }
                }
            }
        let can_eval_external = !session.st().is_external(symbol_key);
        //return a list of all possible evaluation: a weak ptr to the final symbol, and a bool indicating if this is an instance or not
        let mut work_queue: VecDeque<_> = Self::next_refs(session, symbol_key, context, &w.context, stop_on_type).into_iter().collect();
        if work_queue.is_empty() {
            return default_result;
        }
        if w.instance.is_some_and(|v| v) {
            //if the previous evaluation was set to True, we want to keep it
            work_queue = work_queue.into_iter().map(|mut r| {
                if let EvaluationSymbolPtr::WEAK(ref mut weak) = r {
                    weak.instance = Some(true);
                }
                r
            }).collect();
        }
        let mut results = Vec::new();
        let mut visited = HashSet::default();
        while let Some(current_eval) = work_queue.pop_front() {
            let next_ref_weak = match &current_eval {
                EvaluationSymbolPtr::WEAK(weak)
                | EvaluationSymbolPtr::SELF(weak) => weak,
                _ => {
                    // Non-weak references are final
                    results.push(current_eval);
                    continue;
                }
            };
            let Some(sym_key) = next_ref_weak.weak.upgrade(session.st()) else {
                // Discard evaluation to expired reference
                continue;
            };
            // Avoid cycles
            let key = FollowRefSymID {
                sym: sym_key,
                instance: next_ref_weak.instance,
                context: next_ref_weak.context.identity_view(),
            };
            if visited.contains(&key) {
                continue;
            }
            visited.insert(key);
            let next_ref_weak_instance = next_ref_weak.instance;
            match sym_key {
                SymbolKey::Variable(v) => {
                    // let sym = sym_key.borrow();
                    // let var = sym.as_variable();
                    let var = &session.st()[v];
                    if (stop_on_type && matches!(next_ref_weak.is_instance(), Some(false)) && !var.is_import_variable) ||
                        (stop_on_value && var.evaluations.len() == 1 && var.evaluations[0].value.is_some()) ||
                        (max_scope.is_some() && !session.st().has_in_parents(sym_key, max_scope.unwrap(), true)) {
                        // current evaluation is final
                        results.push(current_eval);
                        continue;
                    }
                    if let Some(stop_on_tree_syms) = stop_on_tree_syms.as_ref()
                        && stop_on_tree_syms.contains(&sym_key) {
                            results.push(current_eval);
                            continue;
                        }
                    if var.evaluations.is_empty() && var.name != "__all__" && can_eval_external {
                        //no evaluation? let's check that the file has been evaluated
                        if let Some(file_symbol) = session.st().get_file(sym_key) {
                            BuildScheduler::build_now(session, file_symbol, BuildSteps::ARCH_EVAL);
                        }
                    }
                    let next_sym_refs = Self::next_refs_variable(session, v, context, &next_ref_weak.context);
                    if next_sym_refs.is_empty() {
                        // keep current evaluation
                        results.push(current_eval);
                        continue;
                    }
                    // enqueue evaluations to follow, replacing current evaluation
                    work_queue.extend(Self::propagate_instance(next_sym_refs, next_ref_weak_instance));
                },
                SymbolKey::Class(c) if !stop_on_type => {
                    //On class, follow descriptor declarations
                    let next_sym_refs = Self::next_refs_class(session, c, context, &next_ref_weak.context);
                    if next_sym_refs.is_empty() {
                        // keep current evaluation
                        results.push(current_eval);
                    } else {
                        // enqueue evaluations to follow, replacing current evaluation
                        work_queue.extend(next_sym_refs);
                    }
                },
                SymbolKey::Function(f) if session.st()[f].is_property => {
                    // A property reached mid-chain, e.g. through a variable holding it
                    let next_sym_refs = Self::next_refs_property_function(session, f, context, &next_ref_weak.context);
                    if next_sym_refs.is_empty() {
                        // keep current evaluation
                        results.push(current_eval);
                        continue;
                    }
                    work_queue.extend(Self::propagate_instance(next_sym_refs, next_ref_weak_instance));
                },
                _ => {
                    results.push(current_eval);
                }
            }
        }
        if let Some(stop_on_tree_syms) = stop_on_tree_syms.as_ref() {
            results.retain(|r| {
                match r {
                    EvaluationSymbolPtr::WEAK(weak) | EvaluationSymbolPtr::SELF(weak) => {
                        if let Some(key) = weak.weak.upgrade(session.st()) {
                            stop_on_tree_syms.contains(&key)
                        } else {
                            false
                        }
                    },
                    _ => false
                }
            });
        }
        results
    }

    pub fn follow_imported_ref(evaluation: &EvaluationSymbolPtr, session: &mut SessionInfo, context: Option<&Context>) -> Vec<EvaluationSymbolPtr> {
        let mut res = vec![];
        let mut symbols = VecDeque::new();
        symbols.push_back(evaluation.clone());
        while let Some(current_sym) = symbols.pop_front() {
            let EvaluationSymbolPtr::WEAK(w) = &current_sym else {
                res.push(current_sym.clone());
                continue;
            };
            let Some(symbol) = w.weak.upgrade(session.st()) else {
                res.push(current_sym.clone());
                continue;
            };
            if let SymbolKey::Variable(variable_key) = symbol && session.st()[variable_key].is_import_variable {
                let evaluations = session.st()[variable_key].evaluations.clone();
                for eval in evaluations {
                    symbols.push_back(eval.symbol.get_symbol(session, context, &mut vec![], None));
                }
            } else {
                res.push(current_sym);
            }
        }
        res
    }

    pub fn all_symbols(&self, target: SymbolKey) -> Vec<SymbolKey> {
        //return an iterator on all symbols of self. only symbols in symbols and module_symbols will
        //be returned.
        let mut iter: Vec<SymbolKey> = Vec::new();
        match target {
            SymbolKey::File(f) => iter.extend(iter_symbol_keys(&self[f])),
            SymbolKey::Class(c) => iter.extend(iter_symbol_keys(&self[c])),
            SymbolKey::Function(f) => iter.extend(iter_symbol_keys(&self[f])),
            SymbolKey::Module(m) => {
                let module = &self[m];
                iter.extend(iter_symbol_keys(module));
                iter.extend(module.module_symbols().values());
            },
            SymbolKey::PythonPackage(p) => {
                let package = &self[p];
                iter.extend(iter_symbol_keys(package));
                iter.extend(package.module_symbols().values());
            },
            SymbolKey::Namespace(n) => {
                let symbols = self[n].directories().iter().flat_map(|d| d.module_symbols().values());
                iter.extend(symbols);
            },
            SymbolKey::Root(r) => iter.extend(self[r].module_symbols().values()),
            SymbolKey::DiskDir(d) => iter.extend(self[d].module_symbols().values()),
            _ => {}
        }
        iter
    }

    /// Returns all members of a symbol, including sub-symbols, base class elements, and model symbols.
    /// Result is HashMap<name, Vec<symbol)>
    /// where name is the member name, symbol is the SymbolKey of the member.
    //store in result all available members for symbol: sub symbols, base class elements and models symbols
    //TODO is order right of Vec in HashMap? if we take first or last in it, do we have the last effective value?
    pub fn all_members(
        symbol: SymbolKey,
        session: &mut SessionInfo,
        with_co_models: bool,
        only_fields: bool,
        only_methods: bool,
        from_module: Option<ModuleKey>,
        is_super: bool
    ) -> HashMap<OYarn, Vec<SymbolKey>> {
        let mut result: HashMap<OYarn, Vec<SymbolKey>> = HashMap::default();
        let mut acc = HashSet::default();
        Self::_all_members(symbol, session, &mut result, with_co_models, only_fields, only_methods, from_module, &mut acc, is_super);
        // Every class implicitly inherits from object, but this base is not stored in the bases list
        if !only_fields && matches!(symbol, SymbolKey::Class(_))
            && let Some(object) = session.sync_odoo.get_ts_object().upgrade(session.st()) {
            Self::_all_members(object, session, &mut result, false, only_fields, only_methods, from_module, &mut acc, false);
        }
        result
    }

    fn _all_members(
        symbol_key: SymbolKey,
        session: &mut SessionInfo,
        result: &mut HashMap<OYarn, Vec<SymbolKey>>,
        with_co_models: bool,
        only_fields: bool,
        only_methods: bool,
        from_module: Option<ModuleKey>,
        acc: &mut HashSet<SymbolKey>,
        is_super: bool
    ) {
        if acc.contains(&symbol_key) {
            return;
        }
        acc.insert(symbol_key);
        let mut append_result = |name: OYarn, symbol: SymbolKey| {
            // lambda functions are not real call members
            if name == LAMBDA_NAME { return; }
            if let Some(vec) = result.get_mut(&name) {
                vec.push(symbol);
            } else {
                result.insert(name, vec![symbol]);
            }
        };
        match symbol_key {
            SymbolKey::Class(class_key) => {
                // Skip current class symbols for super
                if !is_super{
                    for symbol in session.st().all_symbols(symbol_key) {
                        if (only_fields && !Self::is_field(session, symbol)) || (only_methods && !matches!(symbol, SymbolKey::Function(_))) {
                            continue;
                        }
                        let name = session.st().name(symbol).clone();
                        append_result(name, symbol);
                    }
                }
                let model_option = session.st()[class_key]._model.as_ref().and_then(|model_data|
                    session.model_mgr().get_model_key(&model_data.name)
                );
                if let Some(model) = model_option && with_co_models {
                    // no recursion because the walker browses the whole inheritance
                    let mut walker = ModelClassesWalker::new(model);
                    while let Some((model_classes, through_inherits)) = walker.next_model(session, from_module) {
                        //only fields are visible on inherits, not methods
                        let only_fields = only_fields || through_inherits;
                        for (model_class_key, _) in model_classes {
                            if class_key == model_class_key {
                                continue;
                            }
                            let model_sym = &session.st()[model_class_key];
                            let all_symbols: Vec<_> = iter_symbol_keys(model_sym).copied().collect();
                            for s in all_symbols {
                                if (only_fields && !Self::is_field(session, s)) || (only_methods && !matches!(s, SymbolKey::Function(_))) {
                                    continue;
                                }
                                let name = session.st().name(s).clone();
                                append_result(name, s);
                            }
                        }
                    }
                }
                let bases = session.st()[class_key].bases.iter()
                    .filter_map(|base| base.upgrade(session.st()))
                    .collect::<Vec<_>>();
                for base in bases {
                    //no comodel as we will search for co-model from original class (what about overrided _name?)
                    //TODO what about base of co-models classes?
                    Self::_all_members(base.into(), session, result, false, only_fields, only_methods, from_module, acc, false);
                }
            }
            SymbolKey::XmlRecord(xml_record_key) => {
                // If it is a model-defining record
                // return the field symbols of the record alongside their names
                let Some(model) = SymbolTable::get_xml_defined_model(session, xml_record_key) else {
                    return;
                };
                let fields = session.model_mgr()[model].get_xml_model_field_symbols(session.st(), from_module);
                let fields_with_names = fields.filter_map(|f_key| {
                    let field_name =
                        session.st()[f_key].get_field_text(XmlFieldName::Name, session.st())?;
                    Some((f_key, Sy!(field_name)))
                });
                for (field_key, field_name) in fields_with_names {
                    append_result(field_name, field_key.into());
                }
            }
            SymbolKey::Function(_) => {
                // A function does not expose its symbols
            },
            // otherwise just add it to result
            _ => {
                session.st().all_symbols(symbol_key).into_iter().for_each(|s|
                    if !only_fields || Self::is_field(session, s) {
                        let name = session.st().name(s).clone();
                        append_result(name, s);
                    }
                )
            }
        }
        // Add Ext variables
        if !only_fields && !only_methods && !(is_super && matches!(symbol_key, SymbolKey::Class(_))) {
            for (name, ext_symbols) in session.st().get_all_ext_symbols(symbol_key, "") {
                result.entry(name).or_default().extend(ext_symbols.into_iter().map(SymbolKey::from));
            }
        }
    }

    /* return the Symbol (class, function or file) the closest to the given offset */
    pub fn get_scope_symbol(&self, file: impl Into<SymbolKey>, offset: u32, is_param: bool) -> SymbolKey {
        let mut result = file.into();
        let file_sym_mgr = self.as_symbol_mgr(result); // formely Rc (strong)
        let section_id = file_sym_mgr.get_section_for(offset);
        for sym_map in file_sym_mgr.symbols().values() {
            let Some(symbols) = sym_map.get(&section_id.index) else { continue };
            for &key in symbols {
                match key {
                    SymbolKey::Class(c) => {
                        let class = &self[c];
                        let range = match is_param {
                            true => class.range.start().to_u32(),
                            false => class.body_range.start().to_u32(),
                        };
                        if range <= offset && class.body_range.end().to_u32() > offset {
                            result = self.get_scope_symbol(key, offset, is_param);
                        }
                    },
                    SymbolKey::Function(f) => {
                        let function = &self[f];
                        let range = match is_param {
                            true => function.range.start().to_u32(),
                            false => function.body_range.start().to_u32(),
                        };
                        if range <= offset && function.body_range.end().to_u32() > offset {
                            result = self.get_scope_symbol(key, offset, is_param);
                        }
                    }
                    _ => {}
                }
            }
        }
        result
    }

    pub fn get_all_inferred_names(&self, on_symbol: SymbolKey, name: &str, position: u32) -> HashMap<OYarn, Vec<SymbolKey>> {
        fn helper(
            symbol_table: &SymbolTable, on_symbol: SymbolKey, name: &str, position: u32, acc: &mut HashMap<OYarn, Vec<SymbolKey>>
        ) {
            // Add symbols from files and functions
            if matches!(on_symbol.typ(), SymType::FILE | SymType::FUNCTION) {
                let symbols_map = symbol_table.get_all_visible_symbols(on_symbol, name, position);
                for (sym_name, sym_vec) in symbols_map {
                    acc.entry(sym_name)
                        .or_default()
                        .extend(sym_vec);
                }
            }
            // Traverse upwards if we are under a class or a function
            if matches!(on_symbol.typ(), SymType::CLASS | SymType::FUNCTION)
                && let Some(parent) = symbol_table.parent(on_symbol) {
                    helper(symbol_table, parent, name, position, acc);
                }
        }
        let mut results = HashMap::default();
        helper(self, on_symbol, name, position, &mut results);
        results
    }

    //infer a name, given a position
    pub fn infer_name(odoo: &SyncOdoo, on_symbol: SymbolKey, name: &str, position: Option<u32>) -> ContentSymbols {
        let symbol_table = &odoo.symbol_table;
        let results = symbol_table.get_content_symbol(on_symbol, name, position.unwrap_or(u32::MAX));
        if !results.symbols.is_empty() {
            return results;
        }
        let on_symbol_type = on_symbol.typ();
        if !matches!(on_symbol_type, SymType::FILE | SymType::PACKAGE(_) | SymType::ROOT) {
            let mut parent = symbol_table.parent(on_symbol).unwrap();
            while let SymbolKey::Class(c) = parent {
                parent = symbol_table[c].parent().into();
            }
            // A function can reference another name from the full outer scope so no position is needed
            Self::infer_name(odoo, parent, name, None)
        } else if symbol_table.name(on_symbol) != "builtins" || on_symbol_type != SymType::FILE {
            let builtins = odoo.get_symbol("", (&["builtins"], &[]), u32::MAX)[0];
            Self::infer_name(odoo, builtins, name, None)
        } else {
            ContentSymbols::default()
        }
    }

    /* Hook for get_member_symbol
    Position is set to [0,0], because inside the method there is no concept of the current position.
    The setting of the position is then delegated to the calling function.
    TODO Consider refactoring.
        */
    fn member_symbol_hook(session: &SessionInfo, target: SymbolKey, name: &str, diagnostics: &mut Vec<Diagnostic>){
        if session.sync_odoo.version.major >= 17 && name == "Form"{
            let tree = session.sync_odoo.symbol_table.get_tree(target);
            if tree.0.ends_with_strs(&["odoo", "tests", "common"]) && tree.1.is_empty()
                && let Some(diagnostic_base) = create_diagnostic(session, DiagnosticCode::OLS03301, &[]) {
                    diagnostics.push(
                        Diagnostic {
                            range: Range::default(),
                            tags: Some(vec![DiagnosticTag::DEPRECATED]),
                            ..diagnostic_base.clone()
                        }
                    );
                }
        }
    }


    pub fn is_field(session: &mut SessionInfo, target: SymbolKey) -> bool {
        let SymbolKey::Variable(v) = target else {
            return false;
        };
        let var_symbol = &session.sync_odoo.symbol_table[v];
        let evaluations = var_symbol.evaluations.clone();
        for eval in evaluations {
            let symbol = eval.symbol.get_symbol(session, None,  &mut vec![], None);
            let eval_weaks = Self::follow_ref(&symbol, session, None, true, false, None, None);
            for eval_weak in eval_weaks.iter() {
                if let Some(key) = eval_weak.upgrade_weak(&session.sync_odoo.symbol_table)
                    && Self::is_field_class(session, key) {
                        return true;
                    }
            }
        }
        false
    }


    fn is_method(session: &mut SessionInfo, target: SymbolKey) -> bool {
        if matches!(target, SymbolKey::Function(_)) {
            return true;
        }
        let SymbolKey::Variable(v) = target else {
            return false;
        };
        let var_symbol = &session.sync_odoo.symbol_table[v];
        let evals = var_symbol.evaluations.clone();
        for eval in evals.iter() {
            let symbol = eval.symbol.get_symbol(session, None,  &mut vec![], None);
            let eval_weaks = Self::follow_ref(&symbol, session, None, true, false, None, None);
            for eval_weak in eval_weaks.iter() {
                if let Some(key) = eval_weak.upgrade_weak(&session.sync_odoo.symbol_table)
                    && matches!(key, SymbolKey::Function(_)) {
                        return true;
                    }
            }
        }
        false
    }


    pub fn is_inheriting_from_field(session: &SessionInfo, class_key: ClassKey) -> bool {
        let tree = session.sync_odoo.get_main_entry_tree(class_key).flatten();
        if session.sync_odoo.version <= (18, 0) {
            if tree == ["odoo", "fields", "Field"] {
                return true;
            }

        } else {
            if tree == ["odoo", "orm", "fields", "Field"] {
                return true;
            }
        }
        // Follow class inheritance
        let symbol_table = &session.sync_odoo.symbol_table;
        let class_symbol = &symbol_table[class_key];
        for base_key in class_symbol.bases.iter().filter_map(|w| w.upgrade(symbol_table)) {
            if Self::is_inheriting_from_field(session, base_key) {
                return true;
            }
        }
        false
    }

    pub fn is_field_class(session: &SessionInfo, symbol_key: SymbolKey) -> bool {
        // if not class return false
        let SymbolKey::Class(class_key) = symbol_key else {
            return false;
        };
        let symbol_table = &session.sync_odoo.symbol_table;
        let class_symbol = &symbol_table[class_key];
        let cache = &class_symbol._is_field_class;
        if let Some(is_field_class) = *cache.borrow() {
            return is_field_class;
        }
        let result = Self::is_field_class_uncached(session, class_key);
        cache.borrow_mut().replace(result);
        result
    }

    fn is_field_class_uncached(session: &SessionInfo, class_key: ClassKey) -> bool {
        let tree = &session.sync_odoo.get_main_entry_tree(class_key);
        if session.sync_odoo.version >= (18, 1) {
            if tree.0.len() == 3 && tree.1.len() == 1 && tree.0[0] == "odoo" && tree.0[1] == "orm" && (
                    tree.0[2] == "fields_misc" && tree.1[0] == "Boolean" ||
                    tree.0[2] == "fields_numeric" && tree.1[0] == "Integer" ||
                    tree.0[2] == "fields_numeric" && tree.1[0] == "Float" ||
                    tree.0[2] == "fields_numeric" && tree.1[0] == "Monetary" ||
                    tree.0[2] == "fields_textual" && tree.1[0] == "Char" ||
                    tree.0[2] == "fields_textual" && tree.1[0] == "Text" ||
                    tree.0[2] == "fields_textual" && tree.1[0] == "Html" ||
                    tree.0[2] == "fields_temporal" && tree.1[0] == "Date" ||
                    tree.0[2] == "fields_temporal" && tree.1[0] == "Datetime" ||
                    tree.0[2] == "fields_binary" && tree.1[0] == "Binary" ||
                    tree.0[2] == "fields_binary" && tree.1[0] == "Image" ||
                    tree.0[2] == "fields_selection" && tree.1[0] == "Selection" ||
                    tree.0[2] == "fields_reference" && tree.1[0] == "Reference" ||
                    tree.0[2] == "fields_relational" && tree.1[0] == "Many2one" ||
                    tree.0[2] == "fields_reference" && tree.1[0] == "Many2oneReference" ||
                    tree.0[2] == "fields_misc" && tree.1[0] == "Json" ||
                    tree.0[2] == "fields_properties" && tree.1[0] == "Properties" ||
                    tree.0[2] == "fields_properties" && tree.1[0] == "PropertiesDefinition" ||
                    tree.0[2] == "fields_relational" && tree.1[0] == "One2many" ||
                    tree.0[2] == "fields_relational" && tree.1[0] == "Many2many" ||
                    tree.0[2] == "fields_misc" && tree.1[0] == "Id"
            ){
                return true;
            }
        } else {
            if tree.0.len() == 2 && tree.1.len() == 1 && tree.0[0] == "odoo" && tree.0[1] == "fields"
                && matches!(tree.1[0].as_str(), "Boolean" | "Integer" | "Float" | "Monetary" | "Char" | "Text" | "Html" | "Date" | "Datetime" |
            "Binary" | "Image" | "Selection" | "Reference" | "Json" | "Properties" | "PropertiesDefinition" | "Id" | "Many2one" | "One2many" | "Many2many" | "Many2oneReference") {
                    return true;
                }
        }
        Self::is_inheriting_from_field(session, class_key)
    }

    pub fn is_specific_field_class(session: &SessionInfo, target: SymbolKey, field_names: &[&str]) -> bool {
        let tree = session.sync_odoo.get_main_entry_tree(target).flatten();
        let Some(tree_last) = tree.last() else {
            return false;
        };
        Self::is_field_class(session, target)
            && field_names.iter().any(|&name| { tree_last == name })
    }

    pub fn is_specific_field(session: &mut SessionInfo, target: SymbolKey, field_names: &[&str]) -> bool {
        let SymbolKey::Variable(v) = target else {
            return false;
        };
        let evaluations = session.st()[v].evaluations.clone();
        for eval in evaluations.iter() {
            let symbol = eval.symbol.get_symbol(session, None, &mut vec![], None);
            let eval_weaks = Self::follow_ref(&symbol, session, None, true, false, None, None);
            for eval_weak in eval_weaks.iter() {
                if let Some(symbol) = eval_weak.upgrade_weak(session.st())
                    && Self::is_specific_field_class(session, symbol, field_names){
                        return true;
                    }
            }
        }
        false
    }

    pub fn all_fields(
        symbol: SymbolKey,
        session: &mut SessionInfo,
        from_module: Option<ModuleKey>,
    ) -> HashMap<OYarn, Vec<SymbolKey>> {
        Self::all_members(symbol, session, true, true, false, from_module, false)
    }


    /* similar to get_symbol: will return the symbol that is under this one with the specified name.
    However, if the symbol is a class or a model, it will search in the base class or in comodel classes
    if not all, it will return the first found. If all, the all found symbols are returned, but the first one
    is the one that is overriding others.
    :param: from_module: optional, can change the from_module of the given class */
    pub fn get_member_symbol(
        session: &mut SessionInfo,
        target: SymbolKey,
        name: &str,
        from_module: Option<ModuleKey>,
        prevent_comodel: bool,
        only_fields: bool,
        only_methods: bool,
        all: bool,
        is_super: bool
    ) -> (Vec<SymbolKey>, Vec<Diagnostic>) {
        let flags = prevent_comodel as u8 | (only_fields as u8) << 1 | (only_methods as u8) << 2 | (all as u8) << 3 | (is_super as u8) << 4;
        let cache_key = (target, from_module, flags);
        // the diagnostics depend on the noqa of the searching scope (see `create_diagnostic`), that is not part of the
        // cache key: only the searches without noqa use the cache
        let Some(cache) = session.sync_odoo.member_cache.as_ref().filter(|_| session.current_noqa == NoqaInfo::None) else {
            return Self::get_member_symbol_uncached(session, target, name, from_module, prevent_comodel, only_fields, only_methods, all, is_super);
        };
        if let Some(cached) = cache.results.get(&cache_key).and_then(|by_name| by_name.get(name)) {
            return cached.clone();
        }
        let generation = cache.generation;
        let result = Self::get_member_symbol_uncached(session, target, name, from_module, prevent_comodel, only_fields, only_methods, all, is_super);
        // not stored if symbols may have changed during the search (a build suspended or emptied the cache)
        if let Some(cache) = &mut session.sync_odoo.member_cache
            && cache.generation == generation {
            cache.results.entry(cache_key).or_default().insert(name.to_string(), result.clone());
        }
        result
    }

    fn get_member_symbol_uncached(
        session: &mut SessionInfo,
        target: SymbolKey,
        name: &str,
        from_module: Option<ModuleKey>,
        prevent_comodel: bool,
        only_fields: bool,
        only_methods: bool,
        all: bool,
        is_super: bool
    ) -> (Vec<SymbolKey>, Vec<Diagnostic>) {
        let mut search = MemberSearch::default();
        let (mut result, diagnostics) = Self::get_member_symbol_helper(session, target, name, from_module, prevent_comodel, only_fields, only_methods, all, is_super, &mut search);
        // Every class implicitly inherits from object, but this base is not stored in the bases list
        if result.is_empty() && !only_fields && matches!(target, SymbolKey::Class(_))
            && let Some(object) = session.sync_odoo.get_ts_object().upgrade(session.st())
            && object != target {
            result = session.st().get_sub_symbol(object, name, u32::MAX).symbols;
            if only_methods {
                result.retain(|&x| Self::is_method(session, x));
            }
        }
        // Add Ext symbols as results only as a fallback, if we found nothing else
        if result.is_empty() {
            'classes: for class_ext_symbols in search.ext_symbols {
                for symbol in class_ext_symbols {
                    if !result.contains(&symbol) {
                        result.push(symbol);
                        if !all {
                            break 'classes;
                        }
                    }
                }
            }
        }
        (result, diagnostics)
    }

    fn get_member_symbol_helper(
        session: &mut SessionInfo,
        target: SymbolKey,
        name: &str,
        from_module: Option<ModuleKey>,
        prevent_comodel: bool,
        only_fields: bool,
        only_methods: bool,
        all: bool,
        is_super: bool,
        search: &mut MemberSearch,
    ) -> (Vec<SymbolKey>, Vec<Diagnostic>) {
        let mut result: Vec<SymbolKey> = vec![];
        let mut visited_symbols: HashSet<SymbolKey> = HashSet::default();
        let extend_result = |syms: Vec<SymbolKey>, result: &mut Vec<SymbolKey>, visited_symbols: &mut HashSet<SymbolKey>| {
            syms.iter().for_each(|&sym|{
                if !visited_symbols.contains(&sym){
                    visited_symbols.insert(sym);
                    result.push(sym);
                }
            });
        };
        let mut diagnostics: Vec<Diagnostic> = vec![];
        Self::member_symbol_hook(session, target, name, &mut diagnostics);
        let mod_sym = session.st().get_module_symbol(target, name);
        if let Some(mod_sym) = mod_sym
            && !only_fields
        {
            let in_deps = match (mod_sym, from_module) {
                (SymbolKey::Module(member_module), Some(module)) => {
                    ModuleSymbol::is_in_deps(session.st(), module, session.st().name(member_module))
                }
                _ => true,
            };
            if in_deps {
                if all {
                    extend_result(vec![mod_sym], &mut result, &mut visited_symbols);
                } else {
                    return (vec![mod_sym], diagnostics);
                }
            }
        }
        if !is_super {
            let mut content_syms = session.st().get_sub_symbol(target, name, u32::MAX).symbols;
            if only_fields {
                content_syms.retain(|&x| Self::is_field(session, x));
            }
            if only_methods {
                content_syms.retain(|&x| Self::is_method(session, x));
            }
            if !content_syms.is_empty() {
                if all {
                    extend_result(content_syms, &mut result, &mut visited_symbols);
                } else {
                    return (content_syms, diagnostics);
                }
            }
        }
        if let SymbolKey::XmlRecord(xml_record_key) = target
            && let Some(model) = SymbolTable::get_xml_defined_model(session, xml_record_key)
        {
            let fields = session.model_mgr()[model].get_xml_model_field_symbols(session.st(), from_module);
            let matching_fields = fields.filter_map(|f_key| {
                let field_name =
                    session.st()[f_key].get_field_text(XmlFieldName::Name, session.st())?;
                if field_name == name {
                    Some(SymbolKey::from(f_key))
                } else {
                    None
                }
            });
            extend_result(matching_fields.collect(), &mut result, &mut visited_symbols);
            if let Some(base_model) = get_base_model_symbol(session.sync_odoo) {
                let (s, s_diagnostic) = Self::get_member_symbol(
                    session,
                    base_model,
                    name,
                    from_module,
                    prevent_comodel,
                    only_fields,
                    only_methods,
                    all,
                    false,
                );
                diagnostics.extend(s_diagnostic);
                if !s.is_empty() {
                    if all {
                        extend_result(s, &mut result, &mut visited_symbols);
                    } else {
                        return (s, diagnostics);
                    }
                }
            }
        }
        let SymbolKey::Class(c) = target else {
            return (result, diagnostics);
        };
        let model_data = &session.st()[c]._model;
        if model_data.is_some() && !prevent_comodel {
            let model = session.model_mgr().get_model_key(&model_data.as_ref().unwrap().name);
            if let Some(model) = model {
                let mut walker = ModelClassesWalker::new(model);
                while let Some((model_symbols, through_inherits)) = walker.next_model(session, from_module) {
                    for (model_symbol, member_from_module) in model_symbols {
                        if target == model_symbol || search.visited_classes.contains(&model_symbol) {
                            continue;
                        }
                        search.visited_classes.insert(model_symbol);
                        //only fields are visible on inherits, not methods
                        let only_fields = only_fields || through_inherits;
                        let (attributs, att_diagnostic) = Self::get_member_symbol_helper(session, model_symbol.into(), name, member_from_module, true, only_fields, only_methods, all, false, search);
                        diagnostics.extend(att_diagnostic);
                        if all {
                            extend_result(attributs, &mut result, &mut visited_symbols);
                        } else {
                            if !attributs.is_empty() {
                                return (attributs, diagnostics);
                            }
                        }
                    }
                }
            }
        }
        if result.is_empty() { // if we already have something, do not go up in bases
            let class_sym = &session.st()[c];
            let bases = class_sym.bases.iter().filter_map(|w| w.upgrade(session.st())).collect::<Vec<_>>();
            for base in bases {
                if search.visited_classes.contains(&base){
                    continue;
                }
                search.visited_classes.insert(base);
                let mut base_search = MemberSearch { visited_classes: HashSet::default(), ext_symbols: std::mem::take(&mut search.ext_symbols) };
                let (s, s_diagnostic) = Self::get_member_symbol_helper(session, base.into(), name, from_module, prevent_comodel, only_fields, only_methods, all, false, &mut base_search);
                search.ext_symbols = base_search.ext_symbols;
                    diagnostics.extend(s_diagnostic);
                if !s.is_empty() {
                    if all {
                        extend_result(s, &mut result, &mut visited_symbols);
                    } else {
                        return (s, diagnostics);
                    }
                }
            }
        }
        // Only add ext symbols if result is empty, to not pollute "official" values
        if !is_super && !only_fields && !only_methods && result.is_empty() {
            let class_ext_symbols: Vec<SymbolKey> = session.st().get_ext_symbol(target, name).into_iter().map(SymbolKey::from).collect();
            if !class_ext_symbols.is_empty() {
                search.ext_symbols.push(class_ext_symbols);
            }
        }
        (result, diagnostics)
    }

    /// The symbols that `evaluations` evaluate to and that can host an attribute assigned from outside
    /// (`base.x = ...`): classes (or class instances), namespaces, packages, files and functions
    pub fn evaluated_ext_targets(session: &mut SessionInfo, evaluations: &[Evaluation]) -> Vec<SymbolKey> {
        let mut targets = HashSet::default();
        for evaluation in evaluations.iter() {
            let symbol = evaluation.symbol.get_symbol(session, None, &mut vec![], None);
            for followed in SymbolTable::follow_ref(&symbol, session, None, false, false, None, None) {
                if let Some(target) = followed.upgrade_weak(session.st())
                    && matches!(target, SymbolKey::Class(_) | SymbolKey::Namespace(_) | SymbolKey::PythonPackage(_)
                        | SymbolKey::Module(_) | SymbolKey::File(_) | SymbolKey::Function(_))
                    && !targets.contains(&target) {
                        targets.insert(target);
                    }
            }
        }
        targets.into_iter().collect::<Vec<_>>()
    }

    /**
     * Only browse file content, do not use on namespace or packages to browse disk
     * return a list of subfunctions
     */
    pub fn iter_inner_functions(&self, key: SymbolKey) -> Vec<FunctionKey> {
        let mut res = vec![];

        fn iter_recursive(table: &SymbolTable, key: SymbolKey, res: &mut Vec<FunctionKey>) {
            match key {
                SymbolKey::Class(c) => {
                    for child_key in iter_symbol_keys(&table[c]) {
                        iter_recursive(table, *child_key, res);
                    }
                },
                SymbolKey::Function(f) => {
                    res.push(f);
                    for child_key in iter_symbol_keys(&table[f]) {
                        iter_recursive(table, *child_key, res);
                    }
                },
                _ => {},
            }
        }

        if let Ok(parent) = FileContentParent::try_from(key) {
            for child_key in parent.children(self) {
                iter_recursive(self, child_key, &mut res);
            }
        }
        res
    }

    pub fn iter_classes(&self, key: SymbolKey) -> Vec<ClassKey> {
        let mut res = vec![];

        fn iter_recursive(table: &SymbolTable, key: SymbolKey, res: &mut Vec<ClassKey>) {
            match key {
                SymbolKey::Class(c) => {
                    res.push(c);
                    let class_sym = &table[c];
                    for child_key in iter_symbol_keys(class_sym) {
                        iter_recursive(table, *child_key, res);
                    }
                },
                SymbolKey::File(f) => {
                    let file_sym = &table[f];
                    for child_key in iter_symbol_keys(file_sym) {
                        iter_recursive(table, *child_key, res);
                    }
                },
                SymbolKey::Function(f) => {
                    let func_sym = &table[f];
                    for child_key in iter_symbol_keys(func_sym) {
                        iter_recursive(table, *child_key, res);
                    }
                },
                SymbolKey::DiskDir(_)
                | SymbolKey::Root(_)
                | SymbolKey::Namespace(_)
                | SymbolKey::PythonPackage(_)
                | SymbolKey::Module(_)
                | SymbolKey::Compiled(_)
                | SymbolKey::Variable(_)
                | SymbolKey::XmlFile(_)
                | SymbolKey::XmlRecord(_)
                | SymbolKey::XmlField(_)
                | SymbolKey::XmlMenuItem(_)
                | SymbolKey::XmlTemplate(_)
                | SymbolKey::XmlAsset(_)
                | SymbolKey::XmlDelete(_)
                | SymbolKey::CsvFile(_)
                | SymbolKey::JsFile(_) => {},
            }
        }

        iter_recursive(self, key, &mut res);

        res
    }

    /// Look for symbols that are implementing models, starting from a given symbol key.
    fn iter_all_model_keys(
        &self,
        session: &SessionInfo,
        key: SymbolKey,
    ) -> Vec<(ModelKey, Option<ModuleKey>)> {
        let mut res = vec![];

        fn iter_recursive(
            session: &SessionInfo,
            key: SymbolKey,
            res: &mut Vec<(ModelKey, Option<ModuleKey>)>,
        ) {
            let table = session.st();
            match key {
                SymbolKey::Class(class) => {
                    if let Some(model_key) =
                        session.st()[class]._model.as_ref().and_then(|model_data| {
                            session.model_mgr().get_model_key(&model_data.name)
                        })
                    {
                        res.push((model_key, session.st().find_module(class)));
                    }
                    let class_sym = &table[class];
                    for child_key in iter_symbol_keys(class_sym) {
                        iter_recursive(session, *child_key, res);
                    }
                }
                SymbolKey::File(f) => {
                    let file_sym = &table[f];
                    for child_key in iter_symbol_keys(file_sym) {
                        iter_recursive(session, *child_key, res);
                    }
                }
                SymbolKey::Function(f) => {
                    let func_sym = &table[f];
                    for child_key in iter_symbol_keys(func_sym) {
                        iter_recursive(session, *child_key, res);
                    }
                }
                SymbolKey::XmlFile(xml_file) => {
                    let xml_file_sym = &table[xml_file];
                    for &child_key in xml_file_sym.data_symbols() {
                        iter_recursive(session, child_key.into(), res);
                    }
                }
                SymbolKey::XmlRecord(xml_record_key) => {
                    let xml_record_sym = &table[xml_record_key];
                    if let Some(model) = SymbolTable::get_xml_defined_model(session, xml_record_key)
                    {
                        res.push((model, session.st().find_module(xml_record_key)));
                    }
                    for &child_key in xml_record_sym.fields().values() {
                        iter_recursive(session, child_key.into(), res);
                    }
                }
                SymbolKey::DiskDir(_)
                | SymbolKey::Root(_)
                | SymbolKey::Namespace(_)
                | SymbolKey::PythonPackage(_)
                | SymbolKey::Module(_)
                | SymbolKey::Compiled(_)
                | SymbolKey::Variable(_)
                | SymbolKey::XmlField(_)
                | SymbolKey::XmlMenuItem(_)
                | SymbolKey::XmlTemplate(_)
                | SymbolKey::XmlAsset(_)
                | SymbolKey::XmlDelete(_)
                | SymbolKey::CsvFile(_)
                | SymbolKey::JsFile(_) => {}
            }
        }

        iter_recursive(session, key, &mut res);

        res
    }



    pub fn get_lsp_symbol_kind(target: SymbolKey) -> SymbolKind {
        match target.typ() {
            SymType::CLASS => SymbolKind::CLASS,
            SymType::FUNCTION => SymbolKind::FUNCTION,
            SymType::VARIABLE => SymbolKind::VARIABLE,
            SymType::FILE | SymType::CSV_FILE | SymType::XML_FILE => SymbolKind::FILE,
            SymType::XML_RECORD => SymbolKind::CONSTANT,
            SymType::XML_FIELD => SymbolKind::CONSTANT,
            SymType::XML_MENUITEM => SymbolKind::CONSTANT,
            SymType::XML_TEMPLATE => SymbolKind::CONSTANT,
            SymType::XML_ASSET => SymbolKind::CONSTANT,
            SymType::XML_DELETE => SymbolKind::CONSTANT,
            SymType::PACKAGE(_) => SymbolKind::PACKAGE,
            SymType::NAMESPACE => SymbolKind::NAMESPACE,
            SymType::DISK_DIR | SymType::COMPILED | SymType::JS_FILE => SymbolKind::FILE,
            SymType::ROOT => SymbolKind::NAMESPACE,
        }
    }

    pub fn get_xml_id(&self, xml_data_key: XmlDataKey) -> Option<OYarn> {
        match xml_data_key {
            XmlDataKey::XmlRecord(r) => self[r].xml_id.clone(),
            XmlDataKey::XmlMenuItem(m) => self[m].xml_id.clone(),
            XmlDataKey::XmlTemplate(t) => self[t].xml_id.clone(),
            XmlDataKey::XmlAsset(a) => self[a].xml_id.clone(),
            XmlDataKey::XmlDelete(d) => self[d].xml_id.clone(),
        }
    }

    /// Util for debug logs
    pub fn debug_path(&self, target: SymbolKey) -> String {
        self.paths(target).first().cloned().unwrap_or(self.name(target).to_string())
    }
    pub fn get_xml_defined_model(session: &SessionInfo, xml_record_key: XmlRecordKey) -> Option<ModelKey> {
        let model_name = session.st().get_declared_model(xml_record_key)?;
        session.model_mgr().get_model_key(model_name)
    }
}

#[cfg(test)]
mod get_symbol_tests {
    use super::*;
    use crate::core::entry_point::EntryPointMgr;
    use ruff_text_size::TextSize;

    /// Build an empty symbol table with a single root and return `(table, root_key)`.
    fn empty_table_with_root() -> (SymbolTable, RootKey) {
        let mut st = SymbolTable::new();
        let mut ep_mgr = EntryPointMgr::new();
        let entry_key = ep_mgr.create_main_entry_for_test(&mut st, "/test");
        let root = ep_mgr[entry_key].root();
        (st, root)
    }

    /// Build a one-character range starting at `start`.
    fn range_at(start: u32) -> TextRange {
        TextRange::new(TextSize::new(start), TextSize::new(start + 1))
    }

    #[test]
    fn empty_tree_returns_empty() {
        let (st, root) = empty_table_with_root();
        let files: &[&str] = &[];
        let content: &[&str] = &[];
        assert!(st.get_symbol(root.into(), (files, content), u32::MAX).is_empty());
    }

    #[test]
    fn file_only() {
        let (mut st, root) = empty_table_with_root();
        let file = st.add_new_file(root.into(), "my_file", "/test/my_file.py").unwrap();

        let files: &[&str] = &["my_file"];
        let content: &[&str] = &[];
        assert_eq!(
            st.get_symbol(root.into(), (files, content), u32::MAX),
            vec![SymbolKey::File(file)]
        );
    }

    #[test]
    fn file_plus_one_content() {
        let (mut st, root) = empty_table_with_root();
        let file = st.add_new_file(root.into(), "my_file", "/test/my_file.py").unwrap();
        let class = st.add_new_class(file.into(), "MyClass", range_at(0), TextSize::new(0));

        let files: &[&str] = &["my_file"];
        let content: &[&str] = &["MyClass"];
        assert_eq!(
            st.get_symbol(root.into(), (files, content), u32::MAX),
            vec![SymbolKey::Class(class)]
        );
    }

    #[test]
    fn file_plus_nested_content() {
        let (mut st, root) = empty_table_with_root();
        let file = st.add_new_file(root.into(), "my_file", "/test/my_file.py").unwrap();
        let class = st.add_new_class(file.into(), "MyClass", range_at(0), TextSize::new(0));
        let method = st.add_new_function(class.into(), "method", range_at(1), TextSize::new(1));

        let files: &[&str] = &["my_file"];
        let content: &[&str] = &["MyClass", "method"];
        assert_eq!(
            st.get_symbol(root.into(), (files, content), u32::MAX),
            vec![SymbolKey::Function(method)]
        );
    }

    #[test]
    fn deeply_nested_content() {
        // Content path longer than 2: file -> Outer -> Inner -> v
        let (mut st, root) = empty_table_with_root();
        let file = st.add_new_file(root.into(), "my_file", "/test/my_file.py").unwrap();
        let outer = st.add_new_class(file.into(), "Outer", range_at(0), TextSize::new(0));
        let inner = st.add_new_class(outer.into(), "Inner", range_at(1), TextSize::new(1));
        let var = st.add_new_variable(SymbolKey::Class(inner), "v", range_at(2));

        let files: &[&str] = &["my_file"];
        let content: &[&str] = &["Outer", "Inner", "v"];
        assert_eq!(
            st.get_symbol(root.into(), (files, content), u32::MAX),
            vec![SymbolKey::Variable(var)]
        );
    }

    #[test]
    fn nested_file_paths() {
        // File tree with several levels: package -> file -> class
        let (mut st, root) = empty_table_with_root();
        let package = st.add_new_python_package(root.into(), "pkg", "/test/pkg", "").unwrap();
        let file = st.add_new_file(package.into(), "mod", "/test/pkg/mod.py").unwrap();
        let class = st.add_new_class(file.into(), "Cls", range_at(0), TextSize::new(0));

        let files: &[&str] = &["pkg", "mod"];
        let content: &[&str] = &["Cls"];
        assert_eq!(
            st.get_symbol(root.into(), (files, content), u32::MAX),
            vec![SymbolKey::Class(class)]
        );
    }

    #[test]
    fn missing_file_returns_empty() {
        let (mut st, root) = empty_table_with_root();
        _ = st.add_new_file(root.into(), "my_file", "/test/my_file.py");

        let files: &[&str] = &["does_not_exist"];
        let content: &[&str] = &[];
        assert!(st.get_symbol(root.into(), (files, content), u32::MAX).is_empty());
    }

    #[test]
    fn missing_content_returns_empty() {
        let (mut st, root) = empty_table_with_root();
        let file = st.add_new_file(root.into(), "my_file", "/test/my_file.py").unwrap();
        st.add_new_class(file.into(), "MyClass", range_at(0), TextSize::new(0));

        let files: &[&str] = &["my_file"];
        let content: &[&str] = &["Missing"];
        assert!(st.get_symbol(root.into(), (files, content), u32::MAX).is_empty());
    }

    #[test]
    fn same_name_returns_latest_declaration() {
        // Two variables with the same name in the same section: only the last
        // declaration visible before the position is returned.
        let (mut st, root) = empty_table_with_root();
        let file = st.add_new_file(root.into(), "my_file", "/test/my_file.py").unwrap();
        let _first = st.add_new_variable(SymbolKey::File(file), "x", range_at(5));
        let second = st.add_new_variable(SymbolKey::File(file), "x", range_at(15));

        let files: &[&str] = &["my_file"];
        let content: &[&str] = &["x"];
        assert_eq!(
            st.get_symbol(root.into(), (files, content), u32::MAX),
            vec![SymbolKey::Variable(second)]
        );
    }

    #[test]
    fn same_name_respects_position() {
        // Querying before the second declaration returns the first one.
        let (mut st, root) = empty_table_with_root();
        let file = st.add_new_file(root.into(), "my_file", "/test/my_file.py").unwrap();
        let first = st.add_new_variable(SymbolKey::File(file), "x", range_at(5));
        let _second = st.add_new_variable(SymbolKey::File(file), "x", range_at(15));

        let files: &[&str] = &["my_file"];
        let content: &[&str] = &["x"];
        // position 10 is after `first` (at 5) but before `second` (at 15)
        assert_eq!(
            st.get_symbol(root.into(), (files, content), 10),
            vec![SymbolKey::Variable(first)]
        );
    }

    #[test]
    fn same_name_across_branches_returns_all() {
        // A name defined in two mutually-exclusive branches (if / else) must
        // resolve to both symbols once the branches merge.
        let (mut st, root) = empty_table_with_root();
        let file = st.add_new_file(root.into(), "my_file", "/test/my_file.py").unwrap();
        let file_key = SymbolKey::File(file);

        // sections: 0 base | 1 if-test | 2 if-body | 3 else-body | 4 merge(OR[2,3])
        {
            let mgr = st.as_mut_symbol_mgr(file_key);
            mgr.add_section(TextSize::new(10), None); // if test
            mgr.add_section(TextSize::new(20), None); // if body
            mgr.add_section(TextSize::new(30), Some(SectionIndex::INDEX(1))); // else body
            mgr.add_section(
                TextSize::new(40),
                Some(SectionIndex::OR(vec![
                    SectionIndex::INDEX(2),
                    SectionIndex::INDEX(3),
                ])),
            );
        }
        let x_if = st.add_new_variable(file_key, "x", range_at(21)); // if body
        let x_else = st.add_new_variable(file_key, "x", range_at(31)); // else body

        let files: &[&str] = &["my_file"];
        let content: &[&str] = &["x"];
        let result = st.get_symbol(root.into(), (files, content), u32::MAX);
        assert_eq!(result.len(), 2);
        assert!(result.contains(&SymbolKey::Variable(x_if)));
        assert!(result.contains(&SymbolKey::Variable(x_else)));
    }

    #[test]
    fn same_name_branches_propagate_to_nested_content() {
        // The same name resolving to multiple symbols must keep walking every
        // branch for the remaining content path (tests the flat_map behaviour).
        let (mut st, root) = empty_table_with_root();
        let file = st.add_new_file(root.into(), "my_file", "/test/my_file.py").unwrap();
        let file_key = SymbolKey::File(file);

        {
            let mgr = st.as_mut_symbol_mgr(file_key);
            mgr.add_section(TextSize::new(10), None); // if test
            mgr.add_section(TextSize::new(20), None); // if body
            mgr.add_section(TextSize::new(30), Some(SectionIndex::INDEX(1))); // else body
            mgr.add_section(
                TextSize::new(40),
                Some(SectionIndex::OR(vec![
                    SectionIndex::INDEX(2),
                    SectionIndex::INDEX(3),
                ])),
            );
        }
        let class_if = st.add_new_class(file_key, "A", range_at(21), TextSize::new(21));
        let m_if = st.add_new_function(class_if.into(), "m", range_at(22), TextSize::new(22));
        let class_else = st.add_new_class(file_key, "A", range_at(31), TextSize::new(31));
        let m_else = st.add_new_function(class_else.into(), "m", range_at(32), TextSize::new(32));

        let files: &[&str] = &["my_file"];
        let content: &[&str] = &["A", "m"];
        let result = st.get_symbol(root.into(), (files, content), u32::MAX);
        assert_eq!(result.len(), 2);
        assert!(result.contains(&SymbolKey::Function(m_if)));
        assert!(result.contains(&SymbolKey::Function(m_else)));
    }

    #[test]
    fn compiled_child_is_found_by_name() {
        let (mut st, root) = empty_table_with_root();
        let parent = st.add_new_compiled(root.into(), "cmod", "/test/cmod.so").unwrap();
        let child = st.add_new_compiled(parent.into(), "sub", "/test/cmod/sub").unwrap();
    
        assert_eq!(st.get_module_symbol(parent.into(), "sub"), Some(child.into()));
    }

    #[test]
    fn resolving_a_compiled_child_twice_keeps_one_key() {
        let (mut st, root) = empty_table_with_root();
        let parent: SymbolKey = st.add_new_compiled(root.into(), "cmod", "/test/cmod.so").unwrap().into();
    
        fn resolve(st: &mut SymbolTable, parent: SymbolKey) -> SymbolKey {
            match st.get_module_symbol(parent, "sub") {
                Some(found) => found,
                None => st.add_new_compiled(parent.try_into().unwrap(), "sub", "/test/cmod/sub").unwrap().into(),
            }
        }
    
        let first = resolve(&mut st, parent);
        let second = resolve(&mut st, parent);
    
        assert_eq!(first, second, "the second resolution created a new symbol");
        assert!(st.is_key_valid(first), "the second resolution deleted the first key");
    }
}
