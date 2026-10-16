use std::{collections::VecDeque, path::Path, sync::atomic::Ordering};

use lsp_types::MessageType;
use tracing::{error, info, trace, warn};

use crate::{S, constants::{BuildStatus, BuildSteps, DEBUG_REBUILD_NOW, DEBUG_STEPS, DEBUG_THREADS, MAX_WATCHED_FILES_UPDATES_BEFORE_RESTART}, core::{csv_validation::CsvValidator, entry_point::EntryPointKey, import_resolver::ImportCache, js_validator::JsValidator, model::Model, odoo::{InitState, OdooNotification}, python_arch_builder::PythonArchBuilder, python_arch_eval::PythonArchEval, python_validator::PythonValidator, symbols::{SymbolTable, storage::FileSystemSymbolParent, symbol_keys::{BuildableSymbolKey, KeyValidator, SourceFileKey, SymbolKey}, symbol_table_impl::{CreateError, MemberCache}}, xml_validation::XmlValidator}, fifo_ptr_weak_hash_set::FifoWeakHashSet, progress_reporter::ProgressReporterRemaining, threads::SessionInfo, utils::{HashMap, HashSet}};

mod pending_invalidations;
use pending_invalidations::PendingInvalidations;

/// Maximum number of builds of the same step (ARCH or ARCH_EVAL) of a symbol in one `process_rebuilds`: once
/// reached, the symbol is not reset to that step anymore until its end. An invalidation loop then ends, with every
/// symbol built (see `BuildScheduler::may_reset`).
const MAX_REBUILDS_PER_SYMBOL: u32 = 10;

/// The phases of the build loops (see `BuildScheduler::build_one`): one per queue, built in this order
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BuildPhase {
    Arch,
    ArchEval,
    FunctionArch,
    FunctionArchEval,
    Validation,
}

#[derive(Debug, Clone)]
pub struct BuildScheduler {
    rebuild_arch: FifoWeakHashSet<BuildableSymbolKey>,
    rebuild_arch_eval: FifoWeakHashSet<BuildableSymbolKey>,
    /// Functions of the python files waiting for validation, whose ARCH has to be built. They
    /// are built after the ARCH and ARCH_EVAL of all files, but before any validation (see `queue_functions`).
    rebuild_func_arch: FifoWeakHashSet<BuildableSymbolKey>,
    /// Same as `rebuild_func_arch`, for the ARCH_EVAL of the functions, once all their ARCH are built
    rebuild_func_arch_eval: FifoWeakHashSet<BuildableSymbolKey>,
    rebuild_validation: FifoWeakHashSet<BuildableSymbolKey>,
    /// Invalidations requested while something is being built
    pending_invalidations: PendingInvalidations,
    /// Phase of the last item built by the build loops, `None` once the pending invalidations are applied
    phase: Option<BuildPhase>,
    /// Symbols being built by `build_now`, the innermost last: the builds that need another symbol build it
    /// with `build_now`, nested in theirs (see `nested_build`)
    nested_builds: Vec<BuildableSymbolKey>,
    /// Number of builds of the ARCH and ARCH_EVAL of the symbols by the current `process_rebuilds`
    rebuilds: HashMap<(BuildableSymbolKey, BuildSteps), u32>,
    /// Steps of the symbols that `may_reset` refused to build again in the current `process_rebuilds`, already
    /// logged
    refused_rebuilds: HashSet<(BuildableSymbolKey, BuildSteps)>,
}

macro_rules! bs {
    ($session:expr) => {
        $session.sync_odoo.build_scheduler
    };
}

impl Default for BuildScheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl BuildScheduler {
    pub fn new() -> Self {
        BuildScheduler {
            rebuild_arch: FifoWeakHashSet::new(),
            rebuild_arch_eval: FifoWeakHashSet::new(),
            rebuild_func_arch: FifoWeakHashSet::new(),
            rebuild_func_arch_eval: FifoWeakHashSet::new(),
            rebuild_validation: FifoWeakHashSet::new(),
            pending_invalidations: PendingInvalidations::default(),
            phase: None,
            nested_builds: vec![],
            rebuilds: HashMap::default(),
            refused_rebuilds: HashSet::default(),
        }
    }

    /// Run `operation` while deferring the invalidations it requests, until the next call to
    /// `apply_pending_invalidations` (see `invalidate`). Used for the builds, and for
    /// operations that invalidate the same symbols many times.
    pub fn defer_invalidations<R>(session: &mut SessionInfo, operation: impl FnOnce(&mut SessionInfo) -> R) -> R {
        bs!(session).pending_invalidations.begin_deferral();
        let result = operation(session);
        bs!(session).pending_invalidations.end_deferral();
        result
    }

    /// Run `build`, that builds `symbol` for `build_now`: nested in the builds in progress, if any, as they wait
    /// for it. The invalidations it requests for them are not overtaken by their builds (see `is_innermost_build`).
    pub fn nested_build<R>(session: &mut SessionInfo, symbol: impl Into<BuildableSymbolKey>, build: impl FnOnce(&mut SessionInfo) -> R) -> R {
        bs!(session).nested_builds.push(symbol.into());
        let result = build(session);
        bs!(session).nested_builds.pop();
        result
    }

    /// Whether the build of `file`, if `file` is being built, is the innermost build in progress: it is not
    /// waiting for the build of another symbol nested in it (see `nested_build`). The builds of its functions are
    /// part of its build.
    fn is_innermost_build(session: &SessionInfo, file: SourceFileKey) -> bool {
        bs!(session).nested_builds.last()
            .is_none_or(|&symbol| session.st().get_file(symbol.into()) == Some(file))
    }

    /// While `hold` is set, the invalidations of sub functions wait until it is unset, even when
    /// `apply_pending_invalidations` is called: the first build of the modules uses it.
    pub fn hold_sub_functions_invalidations(session: &mut SessionInfo, hold: bool) {
        bs!(session).pending_invalidations.set_hold_sub_functions(hold);
    }

    /// Invalidate `symbol` from `step`: it is reset to `step` and queued to be built again, and so are the
    /// steps of its dependents that depend on it.
    ///
    /// As this function can delete symbols (ext_symbols), it should not be run inside any build. That's why the
    /// build loops defer the invalidations, and apply them at the end of each build phase (see `build_one`). Use
    /// `defer_invalidations` if you have to use this method in another build scope, to avoid cache misses.
    pub fn invalidate(session: &mut SessionInfo, symbol: SourceFileKey, step: BuildSteps) {
        Self::request_reset(session, symbol, step);
        let pending = &mut bs!(session).pending_invalidations;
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
        // the files of an ARCH dependent are left alone: only its own arch changed
        let mut vec_to_invalidate = VecDeque::from([(symbol, true)]);
        let mut arch_dependents_seen = HashSet::default();
        while let Some((ref_to_inv, with_children)) = vec_to_invalidate.pop_front() {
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
                    // its symbols get new keys, so what was evaluated from them is stale too
                    if dep_step == BuildSteps::ARCH && arch_dependents_seen.insert(sym) {
                        vec_to_invalidate.push_back((sym, false));
                    }
                }
                if level == BuildSteps::ARCH_EVAL as usize {
                    for (model, from_module) in session.st().iter_all_model_keys(session, ref_to_inv.into()) {
                        Model::add_dependents_to_validation(session, model, from_module);
                    }
                }
            }
            if with_children
                && let Ok(parent) = FileSystemSymbolParent::try_from(SymbolKey::from(ref_to_inv))
            {
                let all_module_symbols = parent.children(session.st());
                for sym in all_module_symbols.into_iter().filter_map(|s| s.as_source_file_key()) {
                    vec_to_invalidate.push_back((sym, true));
                }
            }
        }
    }

    /// Reset `symbol` to `step`, or request it while something is being built (see [`Self::invalidate`])
    fn request_reset(session: &mut SessionInfo, symbol: SourceFileKey, step: BuildSteps) {
        if !bs!(session).pending_invalidations.are_deferred() {
            Self::reset(session, symbol, step);
            return;
        }
        let current_step = session.st().get_current_build_step(symbol.into());
        let status = session.st().build_status(symbol.into(), current_step);
        // The reset is overtaken if `symbol` did not build `step` yet: it will build it with what changed. Same
        // if `symbol` is building it, as it is the build that changes it: resetting it would rebuild it again and
        // again. But not if the change is made by the build of another symbol nested in its build, that may have
        // used what changed already (see `is_innermost_build`). Only its sub functions, that are not built with
        // it, are invalidated (and its validation done again if it is done by then, see
        // `apply_pending_invalidations`).
        let overtaken = step > current_step || (step == current_step && match status {
            BuildStatus::PENDING => true,
            BuildStatus::IN_PROGRESS => Self::is_innermost_build(session, symbol),
            _ => false,
        });
        if overtaken {
            // still queued, as a reset would: a pending symbol can be out of the queues
            Self::queue(session, symbol);
            //even if VALIDATION is not done, maybe sub_function already are when this reset is required, so we have to invalidate them
            bs!(session).pending_invalidations.request_sub_functions_invalidation(symbol);
        } else {
            bs!(session).pending_invalidations.request_reset(symbol, step);
        }
    }

    /// Reset `symbol` to `step` and queue it to be built again. Its sub functions are reset too, to be built
    /// again before its validation, and the ext symbols it injected if its ARCH_EVAL is reset, as it injects
    /// them again, and its content if its ARCH is reset, as its arch is walked again.
    fn reset(session: &mut SessionInfo, symbol: SourceFileKey, step: BuildSteps) {
        let already_queued = session.st().build_status(symbol.into(), step) == BuildStatus::PENDING
            && Self::is_queued(session, symbol);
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
        if step == BuildSteps::ARCH {
            SymbolTable::unload_content(session, symbol.into());
        }
        session.st_mut().reset_build_status(symbol.into(), step, BuildStatus::PENDING);
        Self::queue(session, symbol);
    }

    /// Apply the invalidations requested while something was being built (see [`Self::invalidate`]).
    /// Must be called while nothing is being built: at the end of a build phase.
    /// Returns true if anything was invalidated, as symbols may have been queued again.
    pub fn apply_pending_invalidations(session: &mut SessionInfo) -> bool {
        let mut applied = false;
        loop {
            let resets = bs!(session).pending_invalidations.take_resets();
            for &(symbol, step) in &resets {
                // not if the step was built too many times by the current rebuild, invalidated in a loop
                if session.st().is_key_valid(symbol) && Self::may_reset(session, symbol, step) {
                    Self::reset(session, symbol, step);
                    applied = true;
                }
            }
            // after the resets: the dependents request their own resets. They are applied right away, or by the
            // next turn of the loop if the invalidations are still deferred (`process_rebuilds` defers them until
            // it ends): they must not wait for the end of the next phase, as its builds would use what the
            // dependents built before.
            let dependents = bs!(session).pending_invalidations.take_dependents_invalidations();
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
        while let Some(file) = bs!(session).pending_invalidations.pop_sub_functions_invalidation(&session.sync_odoo.symbol_table) {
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

    /// Reset the functions of `target` back to ARCH_EVAL, clearing their evaluations. They are built
    /// again by the function queues once `target` is queued for its validation.
    /// Applied right away (unless held, see `hold_sub_functions_invalidations`): it must not be called while
    /// something is being built, see [`Self::invalidate`].
    /// Returns true if a function has been reset now (and so may have to be queued again). Always false if
    /// the invalidation is held.
    pub fn invalidate_sub_functions(session: &mut SessionInfo, target: SourceFileKey) -> bool {
        let pending = &mut bs!(session).pending_invalidations;
        if pending.are_sub_functions_held() {
            pending.request_sub_functions_invalidation(target);
            return false;
        }
        let mut reset = false;
        for func_key in session.st().iter_inner_functions(target.into()) {
            if session.st()[func_key].evaluations.is_empty()
            && session.st().build_status(func_key.into(), BuildSteps::ARCH_EVAL) == BuildStatus::PENDING {
                continue; // already reset: its ext symbols are already removed
            }
            // the ext symbols injected by the function are created again by its ARCH_EVAL
            // (and cached members may be some of them, or depend on its evaluations)
            MemberCache::clear(session);
            session.st_mut().remove_ext_symbols(func_key.into());
            session.st_mut()[func_key].evaluations.clear();
            session.st_mut().reset_build_status(func_key.into(), BuildSteps::ARCH_EVAL, BuildStatus::PENDING);
            reset = true;
        }
        Self::queue_functions(session, target);
        reset
    }

    /// Build one item from the build queues: ARCH first, then ARCH_EVAL. Only if `validation` is `true`, the
    /// functions (ARCH, then ARCH_EVAL) and then VALIDATION: without it, the function queues are left as they are.
    /// The invalidations requested by the builds of a phase (see `BuildPhase`) are applied once the phase is
    /// over: when the next item to build is in another phase (see `phase_of_next_symbol`).
    /// Returns false once the queues to build are empty (the ARCH and ARCH_EVAL ones only, without `validation`).
    pub fn build_one(session: &mut SessionInfo, entry: EntryPointKey, validation: bool) -> bool {
        let Some(phase) = Self::phase_of_next_symbol(session, validation, validation) else {
            return false;
        };
        Self::defer_invalidations(session, |session| match phase {
            BuildPhase::Arch => {
                if let Some(symbol) = bs!(session).rebuild_arch.pop_front_valid(&session.sync_odoo.symbol_table)
                && let Some(python_buildable) = symbol.as_python_buildable()
                && let Some(mut builder) = PythonArchBuilder::new(session.st(), entry, python_buildable) {
                    builder.load_arch(session);
                }
            },
            BuildPhase::ArchEval => {
                if let Some(symbol) = bs!(session).rebuild_arch_eval.pop_front_valid(&session.sync_odoo.symbol_table)
                && let Some(python_buildable) = symbol.as_python_buildable()
                && let Some(mut builder) = PythonArchEval::new(session.st(), entry, python_buildable) {
                    builder.eval_arch(session);
                }
            },
            BuildPhase::FunctionArch => Self::build_one_function(session, BuildSteps::ARCH),
            BuildPhase::FunctionArchEval => Self::build_one_function(session, BuildSteps::ARCH_EVAL),
            BuildPhase::Validation => {
                if let Some(symbol) = bs!(session).rebuild_validation.pop_front_valid(&session.sync_odoo.symbol_table) {
                    Self::validate(session, symbol.into(), entry);
                }
            },
        });
        true
    }

    /// The phase of the first non empty queue: the functions are only included if `functions` is set, and the
    /// validation if `validation` is set.
    fn first_queued_phase(session: &SessionInfo, functions: bool, validation: bool) -> Option<BuildPhase> {
        let bs = &bs!(session);
        if !bs.rebuild_arch.is_empty() {
            Some(BuildPhase::Arch)
        } else if !bs.rebuild_arch_eval.is_empty() {
            Some(BuildPhase::ArchEval)
        } else if functions && !bs.rebuild_func_arch.is_empty() {
            Some(BuildPhase::FunctionArch)
        } else if functions && !bs.rebuild_func_arch_eval.is_empty() {
            Some(BuildPhase::FunctionArchEval)
        } else if validation && !bs.rebuild_validation.is_empty() {
            Some(BuildPhase::Validation)
        } else {
            None
        }
    }

    /// The phase of the next item to build (see `first_queued_phase`), or `None` if there is nothing left to build.
    /// If it is not the phase of the last item built, the phase of the last item is over: the invalidations
    /// its builds requested are applied first. They can queue symbols again, in any phase.
    fn phase_of_next_symbol(session: &mut SessionInfo, functions: bool, validation: bool) -> Option<BuildPhase> {
        loop {
            let next = Self::first_queued_phase(session, functions, validation);
            if next.is_some() && next == bs!(session).phase {
                return next;
            }
            bs!(session).phase = next;
            if !Self::apply_pending_invalidations(session) {
                return next;
            }
        }
    }

    /// Apply the pending invalidations before leaving a build loop in the middle of a phase
    fn end_phase(session: &mut SessionInfo) {
        bs!(session).phase = None;
        Self::apply_pending_invalidations(session);
    }

    /// Build the `step` (ARCH or ARCH_EVAL) of the next function in its queue, if any
    fn build_one_function(session: &mut SessionInfo, step: BuildSteps) {
        let queue = match step {
            BuildSteps::ARCH => &mut bs!(session).rebuild_func_arch,
            _ => &mut bs!(session).rebuild_func_arch_eval,
        };
        let Some(function) = queue.pop_front_valid(&session.sync_odoo.symbol_table) else {
            return;
        };
        if !session.st().ready_for_step(function, step) {
            return; // already built (by a dependent evaluation or the build of its parent function)
        }
        if DEBUG_STEPS {
            trace!("PROCESSING FUNCTION FROM {step:?} - {}", session.st().debug_path(function.into()));
        }
        BuildScheduler::build_now(session, function, step);
        if step == BuildSteps::ARCH {
            Self::queue_function(session, function);
        }
    }

    /// Queue the functions of `file` that are not built yet, if `file` is waiting for its validation:
    /// they have to be built (ARCH and ARCH_EVAL) before the validation of any file.
    fn queue_functions(session: &mut SessionInfo, file: impl Into<BuildableSymbolKey>) {
        let file = file.into();
        if !bs!(session).rebuild_validation.contains(&file) || !matches!(file, BuildableSymbolKey::File(_) | BuildableSymbolKey::PythonPackage(_) | BuildableSymbolKey::Module(_)) {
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
            BuildSteps::ARCH => bs!(session).rebuild_func_arch.insert(function),
            BuildSteps::ARCH_EVAL => bs!(session).rebuild_func_arch_eval.insert(function),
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
            BuildSteps::ARCH => bs!(session).rebuild_arch.insert(symbol),
            BuildSteps::ARCH_EVAL => bs!(session).rebuild_arch_eval.insert(symbol),
            BuildSteps::VALIDATION => {
                bs!(session).rebuild_validation.insert(symbol);
                Self::queue_functions(session, symbol);
            }
        }
    }

    /// Returns true if `symbol` is in the queue of its current build step
    /// Do not pass a function
    pub fn is_queued(session: &SessionInfo, symbol: impl Into<BuildableSymbolKey>) -> bool {
        let symbol = symbol.into();
        match session.st().get_current_build_step(symbol) {
            BuildSteps::ARCH => bs!(session).rebuild_arch.contains(&symbol),
            BuildSteps::ARCH_EVAL => bs!(session).rebuild_arch_eval.contains(&symbol),
            BuildSteps::VALIDATION => bs!(session).rebuild_validation.contains(&symbol),
        }
    }

    pub fn get_rebuild_queue_size(session: &mut SessionInfo) -> usize {
        bs!(session).rebuild_arch.len() +
        bs!(session).rebuild_arch_eval.len() +
        Self::functions_queue_len(session) +
        bs!(session).rebuild_validation.len()
    }

    fn functions_queue_len(session: &SessionInfo) -> usize {
        bs!(session).rebuild_func_arch.len() + bs!(session).rebuild_func_arch_eval.len()
    }

    fn has_work(session: &SessionInfo) -> bool {
        !bs!(session).rebuild_arch.is_empty() || !bs!(session).rebuild_arch_eval.is_empty()
        || Self::functions_queue_len(session) > 0 || !bs!(session).rebuild_validation.is_empty()
    }

    /// Remaining validation work, including the functions to build before the validation
    pub fn validation_queue_len(session: &mut SessionInfo) -> usize {
        Self::functions_queue_len(session) + bs!(session).rebuild_validation.len()
    }

    fn pop_item(session: &mut SessionInfo, step: BuildSteps) -> Option<BuildableSymbolKey> {
        // Validation does not produce anything that would be needed for another validation, so we can simply pop from the validation queue,
        // and skip all the dependency checks for validation.
        if step == BuildSteps::VALIDATION {
            return bs!(session).rebuild_validation.pop_front_valid(&session.sync_odoo.symbol_table);
        }
        //Part 1: Find the symbol with a unmutable set
        let set =  match step {
            BuildSteps::ARCH => &bs!(session).rebuild_arch,
            BuildSteps::ARCH_EVAL => &bs!(session).rebuild_arch_eval,
            BuildSteps::VALIDATION => &bs!(session).rebuild_validation,
        };
        let mut selected_sym: Option<BuildableSymbolKey> = None;
        let mut selected_count: u32 = 999999999;
        for sym in set.iter_valid(&session.sync_odoo.symbol_table) {
            let file = session.sync_odoo.symbol_table.get_file(sym.into()).unwrap();
            // Queues of previous steps are empty at this point, only dependencies on the current step can be pending
            let current_count = session.sync_odoo.symbol_table.get_all_dependencies(file, step).get(step as usize)
                .map(|dep_set| dep_set.iter_valid(&session.sync_odoo.symbol_table)
                    .filter(|&dep| set.contains(&dep.into()))
                    .count() as u32)
                .unwrap_or(0);
            if current_count < selected_count {
                selected_sym = Some(sym);
                selected_count = current_count;
                if current_count == 0 {
                    break;
                }
            }
        }
        let set =  match step {
            BuildSteps::ARCH_EVAL => &mut bs!(session).rebuild_arch_eval,
            BuildSteps::VALIDATION => &mut bs!(session).rebuild_validation,
            _ => &mut bs!(session).rebuild_arch,
        };
        if selected_sym.is_none() {
            set.clear(); //remove any potential dead weak ref
            return None;
        }
        let selected_sym_unwrapped = selected_sym.unwrap();
        if !set.remove(&selected_sym_unwrapped) {
            panic!("Unable to remove selected symbol from rebuild set")
        }
        Some(selected_sym_unwrapped)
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
    /// phase are applied at its end, and queue again the symbols to rebuild (see `invalidate`).
    pub fn process_rebuilds(session: &mut SessionInfo, no_validation: bool) -> bool {
        let result = Self::defer_invalidations(session, |session| Self::process_rebuilds_impl(session, no_validation));
        bs!(session).rebuilds.clear();
        bs!(session).refused_rebuilds.clear();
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
        let mut reporter = Self::has_work(session)
            .then(|| ProgressReporterRemaining::start(session, "Odoo: Indexing"));
        trace!("Starting rebuild: {:?} - {:?} - {:?} - {:?}", bs!(session).rebuild_arch.len(), bs!(session).rebuild_arch_eval.len(), Self::functions_queue_len(session), bs!(session).rebuild_validation.len());
        loop {
            if session.sync_odoo.need_rebuild {
                break;
            }
            // functions are built even without validation: requests need them (instance attributes, return types...)
            let Some(phase) = Self::phase_of_next_symbol(session, true, !no_validation) else {
                // the validations are left to the delayed rebuild, if any
                if no_validation && !bs!(session).rebuild_validation.is_empty() {
                    session.request_delayed_rebuild();
                }
                break;
            };
            if DEBUG_THREADS {
                trace!("remains: {:?} - {:?} - {:?} - {:?}", bs!(session).rebuild_arch.len(), bs!(session).rebuild_arch_eval.len(), Self::functions_queue_len(session), bs!(session).rebuild_validation.len());
            }
            let queue_size = bs!(session).rebuild_arch.len() * 3 + bs!(session).rebuild_arch_eval.len() * 2 + Self::validation_queue_len(session);
            if let Some(reporter) = &mut reporter {
                reporter.report_progress(queue_size);
            }
            if session.sync_odoo.terminate_rebuild.load(Ordering::SeqCst){
                info!("Terminating rebuilds due to server shutdown");
                return false;
            }
            match phase {
                BuildPhase::Arch => {
                    let Some(sym_key) = BuildScheduler::pop_item(session, BuildSteps::ARCH) else {
                        continue;
                    };
                    if DEBUG_STEPS {
                        trace!("PROCESSING FROM ARCH - {}", session.st().debug_path(sym_key.into()));
                    }
                    let (_, entry) = session.st().get_tree_and_entry(sym_key.into());
                    Self::count_rebuild(session, sym_key, BuildSteps::ARCH);
                    if let Some(python_buildable) = sym_key.as_python_buildable()
                    && let Some(mut builder) = PythonArchBuilder::new(session.st(), entry, python_buildable) {
                        builder.load_arch(session);
                    };
                },
                BuildPhase::ArchEval => {
                    let Some(sym_key) = BuildScheduler::pop_item(session, BuildSteps::ARCH_EVAL) else {
                        continue;
                    };
                    if DEBUG_STEPS {
                        trace!("PROCESSING FROM ARCH_EVAL - {}", session.st().debug_path(sym_key.into()));
                    }
                    let (_, entry) = session.st().get_tree_and_entry(sym_key.into());
                    Self::count_rebuild(session, sym_key, BuildSteps::ARCH_EVAL);
                    if let Some(python_buildable) = sym_key.as_python_buildable()
                    && let Some(mut builder) = PythonArchEval::new(session.st(), entry, python_buildable) {
                        builder.eval_arch(session);
                    };
                },
                BuildPhase::FunctionArch | BuildPhase::FunctionArchEval | BuildPhase::Validation => {
                    // a request is waiting: let it run. Not when building for a request (no_validation), as it needs the functions
                    if !no_validation
                    && session.sync_odoo.state_init == InitState::ODOO_READY
                    && session.sync_odoo.interrupt_rebuild.load(Ordering::SeqCst) {
                        session.sync_odoo.interrupt_rebuild.store(false, Ordering::SeqCst);
                        session.log_message(MessageType::INFO, S!("Rebuild interrupted"));
                        // the request runs while nothing is being built
                        Self::end_phase(session);
                        return true;
                    }
                    match phase {
                        BuildPhase::FunctionArch => Self::build_one_function(session, BuildSteps::ARCH),
                        BuildPhase::FunctionArchEval => Self::build_one_function(session, BuildSteps::ARCH_EVAL),
                        _ => {
                            let Some(sym_key) = BuildScheduler::pop_item(session, BuildSteps::VALIDATION) else {
                                continue;
                            };
                            if DEBUG_STEPS {
                                trace!("PROCESSING FROM VALIDATION - {}", session.st().debug_path(sym_key.into()));
                            }
                            let (_, entry) = session.st().get_tree_and_entry(sym_key.into());
                            Self::validate(session, sym_key.into(), entry);
                        },
                    }
                },
            }
        }
        if session.sync_odoo.need_rebuild {
            session.log_message(MessageType::INFO, S!("Rebuild required. Resetting database on breaktime..."));
            info!("Odoo version change detected. OdooLS is restarting");
            session.send_notification(OdooNotification::RestartNeeded, ());
        }
        session.sync_odoo.import_cache = None;
        session.sync_odoo.watched_file_updates = 0;
        trace!("Leaving rebuild with remaining tasks: {:?} - {:?} - {:?} - {:?}", bs!(session).rebuild_arch.len(), bs!(session).rebuild_arch_eval.len(), Self::functions_queue_len(session), bs!(session).rebuild_validation.len());
        true
    }

    /// Count a build of `step` (ARCH or ARCH_EVAL) of `symbol` by `process_rebuilds`. Once it is built
    /// `MAX_REBUILDS_PER_SYMBOL` times, `symbol` is not reset to `step` anymore until the end of `process_rebuilds`
    /// (see `may_reset`).
    fn count_rebuild(session: &mut SessionInfo, symbol: BuildableSymbolKey, step: BuildSteps) {
        *bs!(session).rebuilds.entry((symbol, step)).or_insert(0) += 1;
    }

    /// Whether `symbol` may be reset to `step`: not if it would build again a step that the current
    /// `process_rebuilds` already built `MAX_REBUILDS_PER_SYMBOL` times. A symbol invalidated in a loop then keeps
    /// its last build, and the loop ends. A refusal is logged once per symbol and step in a `process_rebuilds`, as
    /// a loop requests the same reset again and again.
    fn may_reset(session: &mut SessionInfo, symbol: SourceFileKey, step: BuildSteps) -> bool {
        let symbol = BuildableSymbolKey::from(symbol);
        let saturated = [BuildSteps::ARCH, BuildSteps::ARCH_EVAL].into_iter()
            .filter(|&built| built >= step)
            .find(|&built| bs!(session).rebuilds.get(&(symbol, built)).is_some_and(|&count| count >= MAX_REBUILDS_PER_SYMBOL));
        let Some(saturated) = saturated else {
            return true;
        };
        if bs!(session).refused_rebuilds.insert((symbol, saturated)) {
            warn!("{saturated:?} of {} already built {MAX_REBUILDS_PER_SYMBOL} times by this rebuild: it is not reset to {step:?} anymore until \
                the end of the rebuild, and keeps its last build. Is it invalidated in a loop?",
                session.st().debug_path(symbol.into()));
        }
        false
    }

    fn validate(session: &mut SessionInfo, sym_key: SymbolKey, entry: EntryPointKey) {
        match sym_key {
            SymbolKey::XmlFile(xml) => {
                let mut validator = XmlValidator::new(entry, xml, session.st(), session.ep_mgr());
                validator.validate(session);
            },
            SymbolKey::CsvFile(csv) => {
                let mut validator = CsvValidator::new();
                validator.validate(session, csv);
            },
            SymbolKey::JsFile(js) => {
                let mut validator = JsValidator::new(js);
                validator.validate(session);
            },
            _ => {
                if let Some(python_buildable) = sym_key.as_python_buildable() {
                    let mut validator = PythonValidator::new(session.st(), entry, python_buildable);
                    validator.validate(session);
                }
            }
        }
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
            let entry_point = session.st().get_entry(symbol);
            let function_build = matches!(symbol, BuildableSymbolKey::Function(_)) && step <= BuildSteps::ARCH_EVAL;
            if let BuildableSymbolKey::Function(function) = symbol && function_build {
                session.sync_odoo.functions_in_build.push(function);
            }
            if let Some(python_buildable) = symbol.as_python_buildable() {
                Self::nested_build(session, symbol, |session| {
                    if step == BuildSteps::ARCH {
                        if let Some(mut builder) = PythonArchBuilder::new(session.st(), entry_point, python_buildable) {
                            builder.load_arch(session);
                        }
                    } else if step == BuildSteps::ARCH_EVAL {
                        if let Some(mut builder) = PythonArchEval::new(session.st(), entry_point, python_buildable) {
                            builder.eval_arch(session);
                        };
                    } else if step == BuildSteps::VALIDATION {
                        let mut validator = PythonValidator::new(session.st(), entry_point, python_buildable);
                        validator.validate(session);
                    }
                });
            }
            if function_build {
                session.sync_odoo.functions_in_build.pop();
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
