use std::{ops::{Index, IndexMut}, path::Path, sync::atomic::Ordering};

use lsp_types::MessageType;
use tracing::{error, info, trace, warn};

use crate::{S, constants::{BuildStatus, BuildSteps, DEBUG_REBUILD_NOW, DEBUG_STEPS, DEBUG_THREADS, MAX_WATCHED_FILES_UPDATES_BEFORE_RESTART}, core::{csv_validation::CsvValidator, entry_point::EntryPointKey, import_resolver::ImportCache, js_validator::JsValidator, odoo::{InitState, OdooNotification}, python_arch_builder::PythonArchBuilder, python_arch_eval::PythonArchEval, python_validator::PythonValidator, symbols::{SymbolTable, symbol_keys::{BuildableSymbolKey, FunctionKey, SourceFileKey, SymbolKey}, symbol_table_impl::{CreateError, PendingInvalidations}}, xml_validation::XmlValidator}, fifo_ptr_weak_hash_set::FifoWeakHashSet, progress_reporter::ProgressReporterRemaining, threads::SessionInfo, utils::{HashMap, HashSet}};

/// Maximum number of builds of the same step (ARCH or ARCH_EVAL) of a symbol in one `process_rebuilds`: once
/// reached, the symbol is not reset to that step anymore until its end. An invalidation loop then ends, with every
/// symbol built (see `BuildScheduler::may_reset`).
const MAX_REBUILDS_PER_SYMBOL: u32 = 10;

/// The phases of the build loops (`BuildScheduler::build_one` and `BuildScheduler::process_rebuilds`): one per
/// queue, built in this order
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum BuildPhase {
    Arch,
    ArchEval,
    FunctionArch,
    FunctionArchEval,
    Validation,
}

impl BuildPhase {
    const ALL: [BuildPhase; 5] = [Self::Arch, Self::ArchEval, Self::FunctionArch, Self::FunctionArchEval, Self::Validation];

    /// The step built by the phase
    fn step(self) -> BuildSteps {
        match self {
            Self::Arch | Self::FunctionArch => BuildSteps::ARCH,
            Self::ArchEval | Self::FunctionArchEval => BuildSteps::ARCH_EVAL,
            Self::Validation => BuildSteps::VALIDATION,
        }
    }

    fn builds_functions(self) -> bool {
        matches!(self, Self::FunctionArch | Self::FunctionArchEval)
    }
}

/// The build queues, one per phase
#[derive(Debug, Default)]
struct BuildQueues([FifoWeakHashSet<BuildableSymbolKey>; BuildPhase::ALL.len()]);

impl BuildQueues {
    /// Number of items queued in each phase
    fn lens(&self) -> [usize; BuildPhase::ALL.len()] {
        BuildPhase::ALL.map(|phase| self[phase].len())
    }
}

impl Index<BuildPhase> for BuildQueues {
    type Output = FifoWeakHashSet<BuildableSymbolKey>;

    fn index(&self, phase: BuildPhase) -> &Self::Output {
        &self.0[phase as usize]
    }
}

impl IndexMut<BuildPhase> for BuildQueues {
    fn index_mut(&mut self, phase: BuildPhase) -> &mut Self::Output {
        &mut self.0[phase as usize]
    }
}

#[derive(Debug, Default)]
pub struct BuildScheduler {
    queues: BuildQueues,
    /// Invalidations requested while something is being built
    pending_invalidations: PendingInvalidations,
    /// Phase of the last item built by the build loops, `None` once the pending invalidations are applied
    phase: Option<BuildPhase>,
    /// Symbols being built by `build_now`, with the step being built, the innermost last: the builds that need
    /// another symbol build it with `build_now`, nested in theirs (see `nested_build`)
    nested_builds: Vec<(BuildableSymbolKey, BuildSteps)>,
    /// Number of builds of the ARCH and ARCH_EVAL of the symbols by the current `process_rebuilds`
    rebuilds: HashMap<(BuildableSymbolKey, BuildSteps), u32>,
}

macro_rules! bs {
    ($session:expr) => {
        $session.sync_odoo.build_scheduler
    };
}

impl BuildScheduler {
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn pending_invalidations(&mut self) -> &mut PendingInvalidations {
        &mut self.pending_invalidations
    }

    /// Run `operation` while deferring the invalidations it requests, until the next call to
    /// `SymbolTable::apply_pending_invalidations` (see `SymbolTable::invalidate`). Used for the builds, and for
    /// operations that invalidate the same symbols many times.
    pub fn defer_invalidations<R>(session: &mut SessionInfo, operation: impl FnOnce(&mut SessionInfo) -> R) -> R {
        bs!(session).pending_invalidations.begin_deferral();
        let result = operation(session);
        bs!(session).pending_invalidations.end_deferral();
        result
    }

    /// Run `build`, that builds `step` of `symbol` for `build_now`: nested in the builds in progress, if any, as
    /// they wait for it. The invalidations it requests for them are not overtaken by their builds (see
    /// `is_innermost_build`).
    pub fn nested_build<R>(session: &mut SessionInfo, symbol: impl Into<BuildableSymbolKey>, step: BuildSteps, build: impl FnOnce(&mut SessionInfo) -> R) -> R {
        bs!(session).nested_builds.push((symbol.into(), step));
        let result = build(session);
        bs!(session).nested_builds.pop();
        result
    }

    /// Whether the build of `file`, if `file` is being built, is the innermost build in progress: it is not
    /// waiting for the build of another symbol nested in it (see `nested_build`). The builds of its functions are
    /// part of its build.
    pub(crate) fn is_innermost_build(session: &SessionInfo, file: SourceFileKey) -> bool {
        bs!(session).nested_builds.last()
            .is_none_or(|&(symbol, _)| session.st().get_file(symbol.into()) == Some(file))
    }

    /// The innermost function whose ARCH or ARCH_EVAL is being built by `build_now`, if any
    pub fn innermost_function_build(session: &SessionInfo) -> Option<FunctionKey> {
        bs!(session).nested_builds.iter().rev().find_map(|&(symbol, step)| match symbol {
            BuildableSymbolKey::Function(function) if step <= BuildSteps::ARCH_EVAL => Some(function),
            _ => None,
        })
    }

    /// While `hold` is set, the invalidations of sub functions wait until it is unset, even when
    /// `SymbolTable::apply_pending_invalidations` is called: the first build of the modules uses it.
    pub fn hold_sub_functions_invalidations(session: &mut SessionInfo, hold: bool) {
        bs!(session).pending_invalidations.set_hold_sub_functions(hold);
    }

    /// Build one item from the build queues, phase by phase (see `BuildPhase`). Without `validation`, only the
    /// ARCH and ARCH_EVAL ones: the function and validation queues are left as they are.
    /// The invalidations requested by the builds of a phase are applied once the phase is over (see
    /// `phase_of_next_symbol`).
    /// Returns false once the queues to build are empty.
    pub fn build_one(session: &mut SessionInfo, validation: bool) -> bool {
        let last = if validation { BuildPhase::Validation } else { BuildPhase::ArchEval };
        let Some(phase) = Self::phase_of_next_symbol(session, last) else {
            return false;
        };
        if let Some(symbol) = bs!(session).queues[phase].pop_front_valid(&session.sync_odoo.symbol_table) {
            Self::defer_invalidations(session, |session| Self::build_queued(session, symbol, phase));
        }
        true
    }

    /// The phase of the next item to build: the one of the first non empty queue, up to the one of `last`, or
    /// `None` if they are all empty.
    /// If it is not the phase of the last item built, the phase of the last item is over: the invalidations
    /// its builds requested are applied first. They can queue symbols again, in any phase.
    fn phase_of_next_symbol(session: &mut SessionInfo, last: BuildPhase) -> Option<BuildPhase> {
        loop {
            let next = BuildPhase::ALL.into_iter()
                .take_while(|&phase| phase <= last)
                .find(|&phase| !bs!(session).queues[phase].is_empty());
            if next.is_some() && next == bs!(session).phase {
                return next;
            }
            bs!(session).phase = next;
            if !SymbolTable::apply_pending_invalidations(session) {
                return next;
            }
        }
    }

    /// Apply the pending invalidations before leaving a build loop in the middle of a phase
    fn end_phase(session: &mut SessionInfo) {
        bs!(session).phase = None;
        SymbolTable::apply_pending_invalidations(session);
    }

    /// Build `symbol`, popped from the queue of `phase`
    fn build_queued(session: &mut SessionInfo, symbol: BuildableSymbolKey, phase: BuildPhase) {
        let step = phase.step();
        if phase.builds_functions() && !session.st().ready_for_step(symbol, step) {
            return; // already built (by a dependent evaluation or the build of its parent function)
        }
        if DEBUG_STEPS {
            trace!("PROCESSING FROM {phase:?} - {}", session.st().debug_path(symbol.into()));
        }
        if phase.builds_functions() {
            Self::build_now(session, symbol, step);
            if step == BuildSteps::ARCH {
                Self::queue_function(session, symbol);
            }
        } else {
            let entry = session.st().get_entry(symbol);
            Self::build(session, symbol, step, entry);
        }
    }

    /// Build `step` of `symbol`, with the builder of its kind
    fn build(session: &mut SessionInfo, symbol: BuildableSymbolKey, step: BuildSteps, entry: EntryPointKey) {
        match (step, symbol) {
            (BuildSteps::ARCH, _) => {
                if let Some(python_buildable) = symbol.as_python_buildable()
                && let Some(mut builder) = PythonArchBuilder::new(session.st(), entry, python_buildable) {
                    builder.load_arch(session);
                }
            },
            (BuildSteps::ARCH_EVAL, _) => {
                if let Some(python_buildable) = symbol.as_python_buildable()
                && let Some(mut builder) = PythonArchEval::new(session.st(), entry, python_buildable) {
                    builder.eval_arch(session);
                }
            },
            (BuildSteps::VALIDATION, BuildableSymbolKey::XmlFile(xml)) => {
                let mut validator = XmlValidator::new(entry, xml, session.st(), session.ep_mgr());
                validator.validate(session);
            },
            (BuildSteps::VALIDATION, BuildableSymbolKey::CsvFile(csv)) => {
                let mut validator = CsvValidator::new();
                validator.validate(session, csv);
            },
            (BuildSteps::VALIDATION, BuildableSymbolKey::JsFile(js)) => {
                let mut validator = JsValidator::new(js);
                validator.validate(session);
            },
            (BuildSteps::VALIDATION, _) => {
                if let Some(python_buildable) = symbol.as_python_buildable() {
                    let mut validator = PythonValidator::new(session.st(), entry, python_buildable);
                    validator.validate(session);
                }
            },
        }
    }

    /// Queue the functions of `file` that are not built yet, if `file` is waiting for its validation:
    /// they have to be built (ARCH and ARCH_EVAL) before the validation of any file.
    pub fn queue_functions(session: &mut SessionInfo, file: impl Into<BuildableSymbolKey>) {
        let file = file.into();
        if !bs!(session).queues[BuildPhase::Validation].contains(&file) || !matches!(file, BuildableSymbolKey::File(_) | BuildableSymbolKey::PythonPackage(_) | BuildableSymbolKey::Module(_)) {
            return;
        }
        for function in session.st().iter_inner_functions(file.into()) {
            Self::queue_function(session, function.into());
        }
    }

    fn queue_function(session: &mut SessionInfo, function: BuildableSymbolKey) {
        let current_step = session.st().get_current_build_step(function);
        if session.st().build_status(function, current_step) != BuildStatus::PENDING {
            return;
        }
        match current_step {
            BuildSteps::ARCH => bs!(session).queues[BuildPhase::FunctionArch].insert(function),
            BuildSteps::ARCH_EVAL => bs!(session).queues[BuildPhase::FunctionArchEval].insert(function),
            BuildSteps::VALIDATION => {}, // validated with its file
        }
    }

    /**
     * Queue the rebuild of a symbol. the symbol.build_step has to be set first, so this method knows what has to be rebuilt
     */
    pub fn queue(session: &mut SessionInfo, symbol: impl Into<BuildableSymbolKey>) {
        let symbol = symbol.into();
        let current_step = session.st().get_current_build_step(symbol);
        if session.st().build_status(symbol, current_step) != BuildStatus::PENDING {
            return;
        }
        if DEBUG_STEPS {
            trace!("QUEUED FOR {current_step:?} - {}", session.sync_odoo.symbol_table.debug_path(symbol.into()));
        }
        match current_step {
            BuildSteps::ARCH => bs!(session).queues[BuildPhase::Arch].insert(symbol),
            BuildSteps::ARCH_EVAL => bs!(session).queues[BuildPhase::ArchEval].insert(symbol),
            BuildSteps::VALIDATION => {
                bs!(session).queues[BuildPhase::Validation].insert(symbol);
                Self::queue_functions(session, symbol);
            }
        }
    }

    pub fn get_rebuild_queue_size(session: &SessionInfo) -> usize {
        bs!(session).queues.lens().iter().sum()
    }

    /// Remaining validation work, including the functions to build before the validation
    pub fn validation_queue_len(session: &SessionInfo) -> usize {
        [BuildPhase::FunctionArch, BuildPhase::FunctionArchEval, BuildPhase::Validation].iter()
            .map(|&phase| bs!(session).queues[phase].len())
            .sum()
    }

    /// Pop the next symbol to build from the queue of `phase`. From the ARCH and ARCH_EVAL queues, the one with
    /// the fewest dependencies on its step still queued, so that they are built first. The functions and the
    /// validations do not build anything needed by the other items of their queue: the first one.
    fn pop_item(session: &mut SessionInfo, phase: BuildPhase) -> Option<BuildableSymbolKey> {
        let st = &session.sync_odoo.symbol_table;
        if !matches!(phase, BuildPhase::Arch | BuildPhase::ArchEval) {
            return bs!(session).queues[phase].pop_front_valid(st);
        }
        let step = phase.step();
        let queue = &bs!(session).queues[phase];
        let mut selected: Option<(BuildableSymbolKey, usize)> = None;
        for symbol in queue.iter_valid(st) {
            let file = st.get_file(symbol.into()).unwrap();
            // Queues of previous steps are empty at this point, only dependencies on the current step can be pending
            let queued_dependencies = st.get_all_dependencies(file, step).get(step as usize)
                .map_or(0, |dependencies| dependencies.iter_valid(st)
                    .filter(|&dependency| queue.contains(&dependency.into()))
                    .count());
            if selected.is_none_or(|(_, fewest)| queued_dependencies < fewest) {
                selected = Some((symbol, queued_dependencies));
                if queued_dependencies == 0 {
                    break;
                }
            }
        }
        let queue = &mut bs!(session).queues[phase];
        let Some((symbol, _)) = selected else {
            queue.clear(); //remove any potential dead weak ref
            return None;
        };
        if !queue.remove(&symbol) {
            panic!("Unable to remove selected symbol from rebuild set")
        }
        Some(symbol)
    }

    fn add_from_self_reload(session: &mut SessionInfo) {
        for (weak_sym, path) in std::mem::take(&mut session.sync_odoo.must_reload_paths) {
            let Some(parent) = weak_sym.upgrade(session.st()) else {
                continue;
            };
            let in_addons = session.sync_odoo.get_main_entry_tree(parent) == (&["odoo", "addons"], &[]);
            let new_symbol = match SymbolTable::create_from_path(session, Path::new(&path), parent, in_addons) {
                Ok(symbol) => symbol,
                Err(CreateError::NothingOnDisk) => continue,
                Err(CreateError::Existing(existing)) => panic!(
                   "reload path {path} still occupied by {existing:?}: unload failed to unlink it"
                ),
            };
            session.st_mut().set_is_external(new_symbol, false);
            match new_symbol {
                SymbolKey::PythonPackage(p) => {
                    session.st_mut()[p].self_import = true;
                }
                SymbolKey::File(f) => {
                    session.st_mut()[f].self_import = true;
                },
                SymbolKey::JsFile(f) => {
                    session.st_mut()[f].self_import = true;
                    BuildScheduler::queue(session, new_symbol.unwrap_buildable_key());
                    continue;
                }
                SymbolKey::Module(_) => {}
                SymbolKey::Namespace(_) => continue, // A module became a namespace, due to __init__ deletion/renaming
                _ => {panic!("Unexpected symbol type: {:?}", new_symbol);}
            }
            if let SymbolKey::Module(m) = new_symbol {
                let name = session.st()[m].name.clone();
                session.sync_odoo.modules.insert(name, m.into());
            }
            BuildScheduler::queue(session, new_symbol.unwrap_buildable_key());
        }
    }

    /// Build the queued symbols, phase by phase (see `BuildPhase`). The invalidations requested by the builds of a
    /// phase are applied at its end, and queue again the symbols to rebuild (see `SymbolTable::invalidate`).
    /// With `no_validation`, the validations are left to the delayed rebuild.
    pub fn process_rebuilds(session: &mut SessionInfo, no_validation: bool) -> bool {
        let result = Self::defer_invalidations(session, |session| Self::process_rebuilds_impl(session, no_validation));
        bs!(session).rebuilds.clear();
        result
    }

    fn process_rebuilds_impl(session: &mut SessionInfo, no_validation: bool) -> bool {
        session.sync_odoo.interrupt_rebuild.store(false, Ordering::SeqCst);
        if session.sync_odoo.watched_file_updates > MAX_WATCHED_FILES_UPDATES_BEFORE_RESTART {
            return false;
        }
        BuildScheduler::add_from_self_reload(session);
        session.sync_odoo.import_cache = Some(ImportCache::default());
        // invalidations requested by builds done out of this loop, for a request for example
        Self::end_phase(session);

        //workdone progress
        let mut reporter = (Self::get_rebuild_queue_size(session) > 0)
            .then(|| ProgressReporterRemaining::start(session, "Odoo: Indexing"));
        trace!("Starting rebuild: {:?}", bs!(session).queues.lens());
        // functions are built even without validation: requests need them (instance attributes, return types...)
        let last = if no_validation { BuildPhase::FunctionArchEval } else { BuildPhase::Validation };
        loop {
            if session.sync_odoo.need_rebuild {
                break;
            }
            let Some(phase) = Self::phase_of_next_symbol(session, last) else {
                // the validations are left to the delayed rebuild, if any
                if no_validation && !bs!(session).queues[BuildPhase::Validation].is_empty() {
                    session.request_delayed_rebuild();
                }
                break;
            };
            if DEBUG_THREADS {
                trace!("remains: {:?}", bs!(session).queues.lens());
            }
            let queues = &bs!(session).queues;
            let queue_size = queues[BuildPhase::Arch].len() * 3 + queues[BuildPhase::ArchEval].len() * 2 + Self::validation_queue_len(session);
            if let Some(reporter) = &mut reporter {
                reporter.report_progress(queue_size);
            }
            if session.sync_odoo.terminate_rebuild.load(Ordering::SeqCst){
                info!("Terminating rebuilds due to server shutdown");
                if let Some(reporter) = &mut reporter {
                    reporter.end();
                }
                return false;
            }
            // a request is waiting: let it run once the files are built. Not when building for a request
            // (no_validation), as it needs the functions
            if phase >= BuildPhase::FunctionArch
            && !no_validation
            && session.sync_odoo.state_init == InitState::ODOO_READY
            && session.sync_odoo.interrupt_rebuild.load(Ordering::SeqCst) {
                session.sync_odoo.interrupt_rebuild.store(false, Ordering::SeqCst);
                session.log_message(MessageType::INFO, S!("Rebuild interrupted"));
                // the request runs while nothing is being built
                Self::end_phase(session);
                return true;
            }
            let Some(symbol) = Self::pop_item(session, phase) else {
                continue;
            };
            if matches!(phase, BuildPhase::Arch | BuildPhase::ArchEval) {
                Self::count_rebuild(session, symbol, phase.step());
            }
            Self::build_queued(session, symbol, phase);
        }
        if session.sync_odoo.need_rebuild {
            session.log_message(MessageType::INFO, S!("Rebuild required. Resetting database on breaktime..."));
            info!("Odoo version change detected. OdooLS is restarting");
            session.send_notification(OdooNotification::RestartNeeded, ());
        }
        session.sync_odoo.import_cache = None;
        session.sync_odoo.watched_file_updates = 0;
        if let Some(reporter) = &mut reporter {
            reporter.end();
        }
        trace!("Leaving rebuild with remaining tasks: {:?}", bs!(session).queues.lens());
        true
    }

    /// Count a build of `step` (ARCH or ARCH_EVAL) of `symbol` by `process_rebuilds`. Once it is built
    /// `MAX_REBUILDS_PER_SYMBOL` times, `symbol` is not reset to `step` anymore until the end of `process_rebuilds`
    /// (see `may_reset`).
    fn count_rebuild(session: &mut SessionInfo, symbol: BuildableSymbolKey, step: BuildSteps) {
        let count = {
            let count = bs!(session).rebuilds.entry((symbol, step)).or_insert(0);
            *count += 1;
            *count
        };
        if count == MAX_REBUILDS_PER_SYMBOL {
            warn!("{step:?} of {} built {MAX_REBUILDS_PER_SYMBOL} times by this rebuild: it is not invalidated anymore until its end. Is it invalidated in a loop?",
                session.st().debug_path(symbol.into()));
        }
    }

    /// Whether `symbol` may be reset to `step`: not if it would build again a step that the current
    /// `process_rebuilds` already built `MAX_REBUILDS_PER_SYMBOL` times. A symbol invalidated in a loop then keeps
    /// its last build, and the loop ends.
    pub(crate) fn may_reset(session: &SessionInfo, symbol: SourceFileKey, step: BuildSteps) -> bool {
        let symbol = BuildableSymbolKey::from(symbol);
        [BuildSteps::ARCH, BuildSteps::ARCH_EVAL].into_iter()
            .filter(|&built| built >= step)
            .all(|built| bs!(session).rebuilds.get(&(symbol, built)).is_none_or(|&count| count < MAX_REBUILDS_PER_SYMBOL))
    }

    /* Ask for an immediate rebuild of the given symbol if possible.
     */
    pub fn build_now(session: &mut SessionInfo, symbol: impl Into<BuildableSymbolKey>, step: BuildSteps) {
        // prevents dependency cycles
        let mut visited = HashSet::default();
        let symbol = symbol.into();
        Self::defer_invalidations(session, |session| Self::build_now_impl(session, symbol, step, &mut visited))
    }

    /// Helper for build_now. Mutually recursive with build_now_dependencies.
    fn build_now_impl(session: &mut SessionInfo, symbol: BuildableSymbolKey, step: BuildSteps, visited: &mut HashSet<(BuildableSymbolKey, BuildSteps)>) {
        if !visited.insert((symbol, step)) {
            return; // already in the recursion chain — dep cycle
        }
        if DEBUG_REBUILD_NOW {
            if session.st().build_status(symbol, step) == BuildStatus::INVALID {
                panic!("Trying to build an invalid symbol: {}", session.st().debug_path(symbol.into()));
            }
            if session.st().build_status(symbol, step) == BuildStatus::IN_PROGRESS {
                error!("Trying to build a symbol that is already in progress: {}", session.st().debug_path(symbol.into()));
            }
        }
        if session.st().ready_for_step(symbol, step) {
            Self::build_now_dependencies(session, symbol, step, visited);
            // only the python symbols are built on demand
            if symbol.as_python_buildable().is_some() {
                let entry_point = session.st().get_entry(symbol);
                Self::nested_build(session, symbol, step, |session| Self::build(session, symbol, step, entry_point));
            }
        } else if DEBUG_REBUILD_NOW {
            let current_step = session.st().get_current_build_step(symbol);
            error!("Trying to build a symbol that is not ready for step {:?}. Current step-status: {:?} - {:?}: {}",
            step,
            current_step,
            session.st().build_status(symbol, current_step),
            session.st().debug_path(symbol.into()));
        }
    }

    /// Helper for build_now. Mutually recursive with build_now_impl.
    fn build_now_dependencies(session: &mut SessionInfo, symbol: BuildableSymbolKey, step: BuildSteps, visited: &mut HashSet<(BuildableSymbolKey, BuildSteps)>) {
        let Some(source_file) = symbol.as_source_file_key() else {
            return;
        };
        for step_to_build in 0..2 {
            let step_to_build = BuildSteps::from(step_to_build);
            let all_dep = session.st().get_all_dependencies(source_file, step_to_build);
            let mut build_queue = vec![];
            for (index, dep_set) in all_dep.iter().enumerate() {
                let dep_step = match index {
                    0 => BuildSteps::ARCH,
                    1 => BuildSteps::ARCH_EVAL,
                    _ => panic!("Unexpected step index"),
                };
                for dep in dep_set.iter_valid(session.st()) {
                    build_queue.push((dep, dep_step));
                }
            }
            for (dep, dep_step) in build_queue {
                Self::build_now_impl(session, dep.into(), dep_step, visited);
            }
            if step_to_build == step {
                break;
            }
        }
    }
}
