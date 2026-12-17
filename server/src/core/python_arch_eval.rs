use crate::core::build_scheduler::BuildScheduler;
use crate::core::evaluation_utils::DeepFieldEvalWalker;
use std::vec;

use ruff_text_size::{Ranged, TextRange, TextSize};
use ruff_python_ast::{Alias, AnyRootNodeRef, BoolOp, ExceptHandler, Expr, ExprAttribute, ExprNamed, FStringPartRef, Identifier, Stmt, StmtAnnAssign, StmtAssign, StmtClassDef, StmtExpr, StmtFor, StmtFunctionDef, StmtIf, StmtReturn, StmtTry, StmtWhile, StmtWith};
use tracing::{debug, trace, warn};

use crate::core::diagnostics::{Diag, DiagnosticCode, create_diag};
use crate::core::entry_point::{EntryPointKey, EntryPointType};
use crate::core::symbols::symbol_table_impl::{MemberCache, MemberFlag};
use crate::core::symbols::{ModuleSymbol, SymbolMgr};
use crate::core::symbols::storage::SymbolTable;
use crate::core::symbols::storage::class_symbol::ClassSymbol;
use crate::core::symbols::symbol_keys::{BuildableSymbolKey, ClassKey, FunctionKey, ModuleKey, PythonBuildableSymbolKey, SourceFileKey, SymbolKey, VariableKey};
use crate::{constants::*, oyarn};
use crate::core::import_resolver::resolve_import_stmt;
use crate::core::odoo::SyncOdoo;
use crate::core::evaluation::{Evaluation};
use crate::core::evaluation_context::{Context, ContextKey, ContextValue};
use crate::core::python_utils;
use crate::utils::HashSet;
use crate::core::type_narrowing::{loop_exit_anchor, match_narrowing_checks, narrowing_anchor_after, IsinstanceCheck, TestOutcome};
use crate::features::ast_utils::AstUtils;
use crate::threads::SessionInfo;

use super::config::DiagMissingImportsMode;
use super::evaluation::{EvaluationSymbolPtr, EvaluationSymbolWeak};
use super::file_mgr::{FileInfo, FileMgr};
use super::import_resolver::ImportResult;
use super::python_arch_eval_hooks::PythonArchEvalHooks;
use super::python_odoo_builder::PythonOdooBuilder;
use super::python_utils::{Assign, AssignTargetType};
use super::symbols::function_symbol::FunctionSymbol;

#[derive(Debug, Clone)]
pub struct PythonArchEval {
    entry_point: EntryPointKey,
    file: SourceFileKey,
    file_mode: bool,
    current_step: BuildSteps,
    sym_stack: Vec<SymbolKey>,
    diagnostics: Vec<Diag>,
    safe_import: Vec<bool>,
}

impl PythonArchEval {
    pub fn new(symbol_table: &SymbolTable, entry_point: EntryPointKey, symbol: PythonBuildableSymbolKey) -> Option<Self> {
        let file = symbol_table.get_file(symbol.into()).unwrap();
        let file_mode = SymbolKey::from(symbol) == SymbolKey::from(file);
        Some(PythonArchEval {
            entry_point,
            file,
            file_mode,
            current_step: if file_mode {BuildSteps::ARCH_EVAL} else {BuildSteps::VALIDATION},
            sym_stack: vec![symbol.into()],
            diagnostics: Vec::new(),
            safe_import: vec![false],
        })
    }

    pub fn eval_arch(&mut self, session: &mut SessionInfo) {
        // symbols change during the build: member lookups can not be cached
        let member_cache = MemberCache::suspend(session);
        self.eval_arch_impl(session);
        MemberCache::resume(session, member_cache);
    }

    fn eval_arch_impl(&mut self, session: &mut SessionInfo) {
        let symbol = self.sym_stack[0];
        if !session.st().ready_for_step(self.sym_stack[0].unwrap_buildable_key(), BuildSteps::ARCH_EVAL) {
            return;
        }
        if DEBUG_STEPS && (!DEBUG_STEPS_ONLY_INTERNAL || !session.st().is_external(symbol)) {
            trace!("ARCH_EVAL  - PYTHON {} - {}", session.st().path(self.file), session.st().name(symbol));
        }
        session.st_mut().set_build_status(symbol.unwrap_buildable_key(), BuildSteps::ARCH_EVAL, BuildStatus::IN_PROGRESS);
        let (py_ast, text_hash) = {
            let (file_info_key, _) = FileMgr::get_or_recreate_file_info(session, self.file);
            if !session.file_mgr()[file_info_key].file_info_ast.ast.is_built() {
                FileInfo::prepare_ast(session, file_info_key);
            }
            (
                session.file_mgr()[file_info_key].file_info_ast.ast.as_py_ast().cloned(),
                session.file_mgr()[file_info_key].file_info_ast.text_hash,
            )
        };
        if let SymbolKey::Module(m) = symbol  {
            ModuleSymbol::load_data(m, session);
            ModuleSymbol::load_assets(m, session);
        }
        if let Some(py_ast) = py_ast {
            //  If the file has been re-parsed since, those indexes address another tree.
            if text_hash != session.st().get_processed_text_hash(self.file) {
                session.st_mut().set_build_status(symbol.unwrap_buildable_key(), BuildSteps::ARCH_EVAL, BuildStatus::INVALID);
                return;
            }
            let old_noqa = session.current_noqa.clone();
            session.current_noqa = session.st().get_noqas(symbol);
            let (ast, maybe_func_stmt) = match self.file_mode {
                true => (py_ast.get_stmts(), None),
                false => {
                    let f = self.sym_stack[0].unwrap_function_key();
                    let fun_index = session.st()[f].node_index.load();
                    if fun_index.as_u32().is_none() { // uninitialized node index
                        // Function has no body or is dynamically created from a hook
                        (Default::default(), None) // essentially skip evaluation
                    } else {
                        let func_stmt = py_ast.get_by_index(fun_index);
                        match func_stmt {
                            AnyRootNodeRef::Stmt(Stmt::FunctionDef(func_stmt)) => {
                                (func_stmt.body.as_slice(), Some(func_stmt))
                            },
                            _ => panic!("Expected function definition")
                        }
                    }
                }
            };
            self.visit_sub_stmts(session, ast);
            if !self.file_mode && let Some(func_stmt) = maybe_func_stmt {
                let f = self.sym_stack[0].unwrap_function_key();
                self.diagnostics.extend(
                    PythonArchEvalHooks::handle_func_decorators(session, func_stmt, f, self.file, self.current_step)
                );
                PythonArchEval::handle_function_returns(session, func_stmt, f, &ast.last().unwrap().range().end(), &mut self.diagnostics);
                PythonArchEval::handle_func_evaluations(&mut session.sync_odoo.symbol_table, ast, f);
            }
            session.current_noqa = old_noqa;
        }
        let file_path = self.file_path(session);
        if self.file_mode {
            if let Some(file_info_key) = session.file_mgr().get_file_info(&file_path) {
                session.file_mgr_mut()[file_info_key].replace_diagnostics(DiagnosticSource::PY_ARCH_EVAL, self.diagnostics.clone());
            }
            PythonArchEvalHooks::on_file_eval(session, self.entry_point, self.file);
        } else {
            //then Symbol must be a function
            let f = symbol.unwrap_function_key();
            session.st_mut()[f].replace_diagnostics(BuildSteps::ARCH_EVAL, self.diagnostics.clone());
            PythonArchEvalHooks::on_function_eval(session, self.entry_point, f);
        }
        session.st_mut().set_build_status(self.sym_stack[0].unwrap_buildable_key(), BuildSteps::ARCH_EVAL, BuildStatus::DONE);
        if !self.file_mode {
            return;
        }
        if session.st().is_external(self.sym_stack[0])
        && let Some(file_info_key) = session.file_mgr().get_file_info(&file_path)
        && FileMgr::delete_entry_by_key(session, file_info_key, SyncOdoo::is_in_workspace_or_entry(session, &file_path))
        {
            // File is external, and deleted, early exit
            return;
        }
        if session.file_mgr().contains_path(&file_path) {
            BuildScheduler::queue(session, self.sym_stack[0].unwrap_buildable_key());
        }
    }

    fn file_path(&self, session: &SessionInfo) -> String {
        session.st().file_path(self.file).to_string()
    }

    fn visit_stmt(&mut self, session: &mut SessionInfo, stmt: &Stmt) {
        match stmt {
            Stmt::Import(import_stmt) => {
                self.eval_symbols_from_import_stmt(session, None, &import_stmt.names, 0, &import_stmt.range)
            },
            Stmt::ImportFrom(import_from_stmt) => {
                self.eval_symbols_from_import_stmt(session, import_from_stmt.module.as_ref(), &import_from_stmt.names, import_from_stmt.level, &import_from_stmt.range)
            },
            Stmt::ClassDef(class_stmt) => {
                self.visit_class_def(session, class_stmt);
            },
            Stmt::FunctionDef(func_stmt) => {
                self.visit_func_def(session, func_stmt);
            },
            Stmt::AnnAssign(ann_assign_stmt) => {
                self._visit_ann_assign(session, ann_assign_stmt);
            },
            Stmt::Assign(assign_stmt) => {
                self._visit_assign(session, assign_stmt);
            },
            Stmt::If(if_stmt) => {
                self._visit_if(session, if_stmt);
            },
            Stmt::Try(try_stmt) => {
                self._visit_try(session, try_stmt);
            },
            Stmt::For(for_stmt) => {
                self._visit_for(session, for_stmt);
            },
            Stmt::With(with_stmt) => {
                self.visit_with(session, with_stmt);
            },
            Stmt::Return(return_stmt) => {
                self._visit_return(session, return_stmt);
            },
            Stmt::Match(match_stmt) => {
                self._visit_match(session, match_stmt);
            },
            Stmt::While(while_stmt) => {
                self.visit_while(session, while_stmt);
            },
            Stmt::Expr(stmt_expression) => {
                self.visit_expr(session, &stmt_expression.value);
            },
            Stmt::Assert(assert_stmt) => {
                self.visit_expr(session, &assert_stmt.test);
                self.resolve_narrowing_at(session, &assert_stmt.test, narrowing_anchor_after(assert_stmt.range().end()), TestOutcome::Truthy);
            }
            Stmt::AugAssign(aug_assign_stmt) => {
                self.visit_expr(session, &aug_assign_stmt.target);
                self.visit_expr(session, &aug_assign_stmt.value);
            }
            Stmt::Delete(stmt_delete) => {
                stmt_delete.targets.iter().for_each(|del_target_expr| self.visit_expr(session, del_target_expr));
            },
            Stmt::TypeAlias(stmt_type_alias) => {
                self.visit_expr(session, &stmt_type_alias.value);
            },
            Stmt::Raise(stmt_raise) => {
                if let Some(stmt_exc) = stmt_raise.exc.as_ref() { self.visit_expr(session, stmt_exc) }
                if let Some(stmt_cause) = stmt_raise.cause.as_ref() { self.visit_expr(session, stmt_cause) }
            },
            Stmt::Global(_stmt_global) => {},
            Stmt::Nonlocal(_stmt_nonlocal) => {},
            Stmt::Break(_) => {},
            Stmt::Continue(_) => {},
            Stmt::Pass(_) => {},
            Stmt::IpyEscapeCommand(_) => {},
        }
    }

    fn visit_expr(&mut self, session: &mut SessionInfo, expr: &Expr){
        match expr {
            Expr::Named(named_expr) => {
                self.visit_named_expr(session, named_expr);
            },
            Expr::BoolOp(bool_op_expr) => {
                let prev_outcome = match bool_op_expr.op {
                    BoolOp::And => TestOutcome::Truthy,
                    BoolOp::Or => TestOutcome::Falsy,
                };
                let mut prev_operand: Option<&Expr> = None;
                for expr in bool_op_expr.values.iter() {
                    if let Some(prev) = prev_operand {
                        self.resolve_narrowing_at(session, prev, expr.range().start(), prev_outcome);
                    }
                    self.visit_expr(session, expr);
                    prev_operand = Some(expr);
                }
            },
            Expr::BinOp(bin_op_expr) => {
                self.visit_expr(session, &bin_op_expr.left);
                self.visit_expr(session, &bin_op_expr.right);
            },
            Expr::UnaryOp(unary_op_expr) => {
                self.visit_expr(session, &unary_op_expr.operand);
            },
            Expr::If(if_expr) => {
                // Must match `visit_ternary`'s order in ARCH, or the anchors stop lining up.
                self.resolve_narrowing_at(session, &if_expr.test, if_expr.body.range().start(), TestOutcome::Truthy);
                self.visit_expr(session, &if_expr.body);
                self.visit_expr(session, &if_expr.test);
                self.resolve_narrowing_at(session, &if_expr.test, if_expr.orelse.range().start(), TestOutcome::Falsy);
                self.visit_expr(session, &if_expr.orelse);
            },
            Expr::Dict(dict_expr) => {
                dict_expr.iter().for_each(
                    |dict_item| {
                        if let Some(dict_key_expr) = dict_item.key.as_ref() { self.visit_expr(session, dict_key_expr) }
                        self.visit_expr(session, &dict_item.value);
                    }
                );
            },
            Expr::Set(expr_set) => {
                expr_set.iter().for_each(
                    |set_el_expr| {
                        self.visit_expr(session, set_el_expr);
                    }
                );
            },
            Expr::ListComp(expr_list_comp) => {
                self.visit_expr(session, &expr_list_comp.elt);
            },
            Expr::SetComp(expr_set_comp) => {
                self.visit_expr(session, &expr_set_comp.elt);
            },
            Expr::DictComp(expr_dict_comp) => {
                if let Some(key) = &expr_dict_comp.key {
                    self.visit_expr(session, key);
                }
                self.visit_expr(session, &expr_dict_comp.value);
            },
            Expr::Await(expr_await) => {
                self.visit_expr(session, &expr_await.value);
            },
            Expr::Yield(expr_yield) => {
                if let Some(yield_value) = expr_yield.value.as_ref() { self.visit_expr(session, yield_value) }
            },
            Expr::YieldFrom(expr_yield_from) => {
                self.visit_expr(session, &expr_yield_from.value);
            },
            Expr::Compare(expr_compare) => {
                expr_compare.comparators().iter().for_each(|comp_expr| self.visit_expr(session, comp_expr));
            },
            Expr::Call(expr_call) => {
                self.visit_expr(session, &expr_call.func);
                expr_call.arguments.args.iter().for_each(|arg_expr| self.visit_expr(session, arg_expr));
                expr_call.arguments.keywords.iter().for_each(|keyword| self.visit_expr(session, &keyword.value));
            },
            Expr::FString(expr_fstring) => {
                expr_fstring.value.iter().for_each(|fstring_part|{
                    match fstring_part{
                        FStringPartRef::FString(fstr) => fstr.elements.interpolations().map(|interpolation| &interpolation.expression).for_each(
                            |expression| self.visit_expr(session, expression)
                        ),
                        FStringPartRef::Literal(_) => {},
                    }
                });
            },
            Expr::TString(expr_tstring) => {
                expr_tstring.value.iter().for_each(|tstring_part|{
                    tstring_part.elements.interpolations().map(|interpolation| &interpolation.expression).for_each(
                        |expression| self.visit_expr(session, expression)
                    );
                });
            },
            Expr::Subscript(expr_subscript) => {
                self.visit_expr(session, &expr_subscript.value);
                self.visit_expr(session, &expr_subscript.slice);
            },
            Expr::List(expr_list) => {
                expr_list.elts.iter().for_each(|elt_expr| self.visit_expr(session, elt_expr));
            },
            Expr::Tuple(expr_tuple) => {
                expr_tuple.elts.iter().for_each(|elt_expr| self.visit_expr(session, elt_expr));
            },
            Expr::Slice(expr_slice) => {
                if let Some(upper_expr) = expr_slice.upper.as_ref() { self.visit_expr(session, upper_expr) }
                if let Some(lower_expr) = expr_slice.lower.as_ref() { self.visit_expr(session, lower_expr) }
            },
            // Expressions that cannot contained a named expressions are not traversed
            Expr::Lambda(lambda_expr) => {
                let Some(lambda_sym) = session.st().get_positioned_symbol(*self.sym_stack.last().unwrap(), LAMBDA_NAME, &lambda_expr.range) else {
                    return; // can be not found if AST is incomplete
                };
                let function_key = lambda_sym.unwrap_function_key();
                if session.st().ready_for_step(function_key.into(), BuildSteps::ARCH_EVAL){
                    session.st_mut().set_build_status(BuildableSymbolKey::Function(function_key), BuildSteps::ARCH_EVAL, BuildStatus::IN_PROGRESS);
                    self.sym_stack.push(lambda_sym);
                    self.visit_expr(session, &lambda_expr.body);
                    let mut deps = vec![vec![], vec![]];
                    let (eval, diags) = Evaluation::eval_from_ast(session, &lambda_expr.body, lambda_sym, &lambda_expr.body.range().start(), false, &mut deps);
                    self.diagnostics.extend(diags);
                    session.st_mut().insert_dependencies(self.file, &deps, self.current_step);
                    FunctionSymbol::add_return_evaluations(function_key, session, eval);
                    self.sym_stack.pop();
                    session.st_mut().set_build_status(BuildableSymbolKey::Function(function_key), BuildSteps::ARCH_EVAL, BuildStatus::DONE);
                }
            },
            Expr::Generator(_todo_expr_generator) => {
                // generators are lazily evaluated,
                // thus named expression are only invoked when the generator is iterated
                // which modifies the variable in it in a custom scope
                // No method to handle that now, and it is a very niche use that is safe to not handle
            },
            Expr::StringLiteral(_expr_string_literal) => {},
            Expr::BytesLiteral(_expr_bytes_literal) => {},
            Expr::NumberLiteral(_expr_number_literal) => {},
            Expr::BooleanLiteral(_expr_boolean_literal) => {},
            Expr::NoneLiteral(_expr_none_literal) => {},
            Expr::EllipsisLiteral(_expr_ellipsis_literal) => {},
            Expr::Attribute(_expr_attribute) => {},
            Expr::Starred(_expr_starred) => {},
            Expr::IpyEscapeCommand(_expr_ipy_escape_command) => {},
            Expr::Name(_expr_name) => {},
        }
    }

    fn _match_diag_config(&self, odoo: &mut SyncOdoo, symbol: SymbolKey) -> bool {
        let import_diag_level = &odoo.config.diag_missing_imports();
        if *import_diag_level == DiagMissingImportsMode::None {
            return false
        }
        if *import_diag_level == DiagMissingImportsMode::All {
            return true
        }
        if *import_diag_level == DiagMissingImportsMode::OnlyOdoo {
            let tree = odoo.symbol_table.get_tree(symbol);
            if !tree.0.is_empty() && tree.0[0] == "odoo" {
                return true;
            }
        }
        false
    }

    /// Follow the evaluations of sym_ref and return true if the end evaluation contains from_sym
    fn check_for_cyclic_evaluation(&mut self, session: &mut SessionInfo, sym_ref: SymbolKey, from_sym: VariableKey) -> bool {
        let syms_followed = SymbolTable::follow_ref(&EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak::new(
            sym_ref, None, false
        )), session, None, false, false, None, None);
        for sym in syms_followed {
            let Some(sym) = sym.upgrade_weak(session.st()) else { continue };
            if sym == from_sym {
                return true;
            }
        }
        false
    }

    fn eval_symbols_from_import_stmt(&mut self, session: &mut SessionInfo, from_stmt: Option<&Identifier>, name_aliases: &[Alias], level: u32, _range: &TextRange) {
        if name_aliases.len() == 1 && name_aliases[0].name.as_str() == "*" {
            return;
        }
        let import_results: Vec<ImportResult> = resolve_import_stmt(
            session,
            self.file.into(),
            from_stmt,
            name_aliases,
            level,
            Some(&mut self.diagnostics));

        for import_result in import_results.iter() {
            let variable = session.st().get_positioned_symbol(*self.sym_stack.last().unwrap(), &import_result.var_name, &import_result.range);
            let Some(SymbolKey::Variable(variable_key)) = variable else {
                continue;
            };
            if import_result.found {
                session.st_mut()[variable_key].evaluations = vec![];
                for &import_sym in import_result.symbols.iter() {
                    let has_loop = self.check_for_cyclic_evaluation(session, import_sym, variable_key);
                    if !has_loop { //anti-loop. We want to be sure we are not evaluating to the same sym
                        let instance = match import_sym {
                            SymbolKey::Class(_) => Some(false),
                            _ => None
                        };
                        let evaluation = Evaluation::eval_from_symbol(session.st(), import_sym, instance);
                        session.st_mut()[variable_key].evaluations.push(evaluation);
                        let file_of_import_symbol = session.st().get_file(import_sym);
                        if let Some(import_file) = file_of_import_symbol
                            && self.file != import_file {
                                session.st_mut().add_dependency(self.file, import_file, self.current_step, BuildSteps::ARCH);
                            }
                    } else {
                        let mut file_tree = import_result.file_tree.clone();
                        file_tree.extend(import_result.name.split(".").map(|s| oyarn!("{}", s)));
                        session.st_mut().not_found_paths_mut(self.file).push((self.current_step, file_tree.clone()));
                        session.ep_mgr_mut()[self.entry_point].not_found_symbols.insert(self.file);
                        if self._match_diag_config(session.sync_odoo, import_sym) {
                            self.diagnostics.extend(create_diag(session, DiagnosticCode::OLS02002, &[&file_tree.clone().join(".")], import_result.range));
                        }
                    }
                }

            } else {
                let mut file_tree = import_result.file_tree.clone();
                file_tree.extend(import_result.name.split(".").map(|s| oyarn!("{}", s)));
                if session.sync_odoo.config.diag_missing_imports() != DiagMissingImportsMode::All && BUILT_IN_LIBS.contains(&file_tree[0].as_str()) {
                    continue;
                }
                if !self.safe_import.last().unwrap() {
                    session.st_mut().not_found_paths_mut(self.file).push((self.current_step, file_tree.clone()));
                    session.ep_mgr_mut()[self.entry_point].not_found_symbols.insert(self.file);
                    for &import_sym in import_result.symbols.iter() {
                        if self._match_diag_config(session.sync_odoo, import_sym) {
                            self.diagnostics.extend(create_diag(session, DiagnosticCode::OLS02001, &[&file_tree.clone().join(".")], import_result.range));
                        }
                    }
                }
            }
        }
    }

    fn handle_assigns(&mut self, session: &mut SessionInfo, assigns: Vec<Assign>, range: &TextRange){
        let mut visited_values = HashSet::default();
        for assign in assigns.iter() {
            if let Some(ref expr) = assign.value
                && visited_values.insert(expr.range()) {
                    self.visit_expr(session, expr);
                }
            match assign.target {
                AssignTargetType::Name(ref name_expr) => {
                    let variable = session.st().get_positioned_symbol(*self.sym_stack.last().unwrap(), &name_expr.id, &name_expr.range);
                    if let Some(SymbolKey::Variable(variable_key)) = variable {
                        let parent = session.st()[variable_key].parent();
                        if assign.annotation.is_none() && assign.value.is_none() {
                            panic!("either value or annotation should exists");
                        }
                        let mut deps = vec![vec![], vec![]];
                        if !self.file_mode {
                            deps.push(vec![]);
                        }
                        let mut ann_evaluations = assign.annotation.as_ref().map(|annotation| Evaluation::eval_from_ast(session, annotation, parent, &range.start(), true, &mut deps));
                        session.st_mut().insert_dependencies(self.file, &deps, self.current_step);
                        deps = vec![vec![], vec![]];
                        if !self.file_mode {
                            deps.push(vec![]);
                        }
                        let value_evaluations = assign.value.as_ref().map(|value| Evaluation::eval_from_ast(session, value, parent, &range.start(), false, &mut deps));
                        session.st_mut().insert_dependencies(self.file, &deps, self.current_step);
                        let mut take_value = false;
                        if let Some((val_eval, _diags)) = &value_evaluations {
                            if val_eval.len() == 1 {
                                let evaluation = &val_eval[0];
                                let sym_weak = evaluation.symbol.get_symbol_as_weak(session, None, &mut vec![], Some(parent.into()));
                                if let Some(sym_key) = sym_weak.weak.upgrade(session.st())
                                    && SymbolTable::is_field_class(session, sym_key) {
                                        take_value = true;
                                    }
                            }
                            if !take_value{
                                take_value = ann_evaluations.is_none();
                            }
                        }
                        let (eval, diags) = if take_value {
                            value_evaluations.unwrap()
                        } else {
                            if let Some((val_eval, _diags)) = &value_evaluations {
                                ann_evaluations.as_mut().unwrap().0.extend(val_eval.clone());
                            }
                            ann_evaluations.unwrap()
                        };
                        let v_mut = &mut session.st_mut()[variable_key];
                        //if index is some, we should take indexed value in the iterable object, so this evaluation is wrong
                        v_mut.evaluations = if assign.index.is_none() { eval } else { vec![] };
                        self.diagnostics.extend(diags);
                        let var_name = v_mut.name.clone();
                        let evaluations = v_mut.evaluations.clone();
                        let mut dep_to_add = vec![];
                        let mut to_remove = vec![];
                        for (ix, evaluation) in evaluations.iter().enumerate() {
                            if let Some(sym) = evaluation.symbol.get_symbol_as_weak(session, None, &mut self.diagnostics, None).weak.upgrade(session.st()) {
                                if sym == variable_key {
                                    // TODO: investigate deps, and fix cyclic evals
                                    let file_path = session.st().get_file(parent.into()).map(|file| session.st().path(file));
                                    warn!("Found cyclic evaluation symbol: {}, parent: {}, file: {}", var_name, session.st().name(parent), file_path.unwrap_or("N/A"));
                                    to_remove.push(ix);
                                    continue;
                                }
                                if let Some(file) = session.st().get_file(sym)
                                    && self.file != file {
                                        dep_to_add.push(file);
                                    }
                            }
                        }
                        let v_mut = &mut session.st_mut()[variable_key];
                        for ix in to_remove.into_iter().rev() {
                            v_mut.evaluations.remove(ix);
                        }
                        for dep in dep_to_add {
                            session.st_mut().add_dependency(self.file, dep, self.current_step, BuildSteps::ARCH);
                        }
                    } else {
                        debug!("Symbol not found");
                    }
                },
                AssignTargetType::Attribute(ref attr_expr) => {
                    self.eval_attribute_ext_symbol(session, assign, attr_expr, range);
                    // Validation for compute methods, only in function mode
                    if self.file_mode {
                        continue;
                    }
                    // Checks if we are in a class method, and if the attribute is a field of the model
                    let Some(parent_class) = session.st().get_in_parents(self.sym_stack[0], &[SymType::CLASS], true) else {
                        continue;
                    };

                    // let parent_class = parent_class.borrow();
                    let c = parent_class.unwrap_class_key();
                    let Some(model_data) = session.st()[c]._model.as_ref() else {
                        continue;
                    };
                    let Some(model) = session.model_mgr().get_model_key(&model_data.name) else {
                        continue;
                    };
                    let fn_name = session.st().name(self.sym_stack[0]).clone();
                    let module = session.st().find_module(parent_class);
                    let allowed_fields = session.model_mgr()[model].get_method_computed_field_names(session, module, &fn_name);
                    if allowed_fields.is_empty() {
                        continue;
                    }

                    let mut expr = Expr::Attribute(attr_expr.clone());
                    let mut invalid_field = false;
                    let mut valid_field = false;
                    // Check the  whole attribute chain, to see if we are in a field of the model that is valid
                    // so for z.a.b.c, checks, z.a, z.a.b, z.a.b.c, if one of them is valid it is okay
                    'while_block: while matches!(expr, Expr::Attribute(_)){
                        let assignee = Evaluation::eval_from_ast(session, &expr, *self.sym_stack.last().unwrap(), &attr_expr.range.start(), false, &mut vec![]);
                        for evaluation in assignee.0 {
                            let evaluation_symbol_ptr = evaluation.symbol.get_symbol_weak_transformed(session, None, &mut vec![], None);
                            let Some(sym_key) = evaluation_symbol_ptr.upgrade_weak(session.st()) else {
                                continue;
                            };
                            if !SymbolTable::is_field(session, sym_key) {
                                continue;
                            }
                            let field_name = session.st().name(sym_key).clone();
                            if allowed_fields.contains(&field_name){
                                valid_field = true;
                                break 'while_block;
                            }
                            invalid_field = true;
                        }
                        expr = *expr.as_attribute_expr().unwrap().value.clone();
                    }

                    // If there is some modified fields in the method, that are not the correct ones, show diagnostic
                    if !valid_field && invalid_field {
                        self.diagnostics.extend(create_diag(session, DiagnosticCode::OLS03019, &[], attr_expr.range));
                    }
                }
            }
        }
    }

    /// `base.x = ...`: inject `x` into each symbol `base` evaluates to (`self` in a method, an instance
    /// or a class anywhere, but also a namespace, a package, a file or a function, like `odoo._ = _`),
    /// as an ext symbol owned by the evaluated symbol (file or function).
    fn eval_attribute_ext_symbol(&mut self, session: &mut SessionInfo, assign: &Assign, attr_expr: &ExprAttribute, range: &TextRange) {
        let owner = self.sym_stack[0];
        let scope = *self.sym_stack.last().unwrap();
        let mut deps = vec![vec![], vec![]];
        if !self.file_mode {
            deps.push(vec![]);
        }
        let (base_evaluations, _) = Evaluation::eval_from_ast(session, &attr_expr.value, scope, &attr_expr.range.start(), false, &mut deps);
        let targets = SymbolTable::evaluated_ext_targets(session, &base_evaluations);
        if targets.is_empty() {
            return;
        }
        // evaluate the value before creating the symbols, so that `self.x = self.x + 1` can't evaluate to itself
        let evaluations = if assign.index.is_some() { //the value is the indexed element of an iterable, so its evaluation would be wrong
            vec![]
        } else if let Some(annotation) = assign.annotation.as_ref() {
            let (evaluations, diags) = Evaluation::eval_from_ast(session, annotation, scope, &range.start(), true, &mut deps);
            self.diagnostics.extend(diags);
            evaluations
        } else if let Some(value) = assign.value.as_ref() {
            let (evaluations, diags) = Evaluation::eval_from_ast(session, value, scope, &range.start(), false, &mut deps);
            self.diagnostics.extend(diags);
            evaluations
        } else {
            vec![]
        };
        session.st_mut().insert_dependencies(self.file, &deps, self.current_step);
        for target in targets {
            let variable = session.st_mut().add_new_ext_symbol(target, &attr_expr.attr.id, attr_expr.attr.range, owner);
            session.st_mut()[variable].evaluations = evaluations.clone();
        }
    }

    fn  _visit_ann_assign(&mut self, session: &mut SessionInfo, ann_assign_stmt: &StmtAnnAssign) {
        let assigns = match ann_assign_stmt.value.as_ref() {
            Some(value) => python_utils::unpack_assign(&[*ann_assign_stmt.target.clone()], Some(&ann_assign_stmt.annotation), Some(value)),
            None => python_utils::unpack_assign(&[*ann_assign_stmt.target.clone()], Some(&ann_assign_stmt.annotation), None)
        };
        self.handle_assigns(session, assigns, &ann_assign_stmt.range);
    }

    fn _visit_assign(&mut self, session: &mut SessionInfo, assign_stmt: &StmtAssign) {
        let assigns = python_utils::unpack_assign(&assign_stmt.targets, None, Some(&assign_stmt.value));
        self.handle_assigns(session, assigns, &assign_stmt.range);
    }

    fn visit_named_expr(&mut self, session: &mut SessionInfo, named_expr: &ExprNamed) {
        let assigns = python_utils::unpack_assign(&[*named_expr.target.clone()], None, Some(&named_expr.value));
        self.handle_assigns(session, assigns, &named_expr.range);
    }

    fn load_base_classes(&mut self, session: &mut SessionInfo, loc_sym: ClassKey, class_stmt: &StmtClassDef) {
        session.st_mut()[loc_sym].bases.clear();
        for base in class_stmt.bases() {
            let mut deps = vec![vec![], vec![]];
            let eval_base = Evaluation::eval_from_ast(session, base, *self.sym_stack.last().unwrap(), &class_stmt.range().start(), false, &mut deps);
            session.st_mut().insert_dependencies(self.file, &deps, BuildSteps::ARCH_EVAL);
            self.diagnostics.extend(eval_base.1);
            let eval_base = eval_base.0;
            if eval_base.is_empty() {
                //TODO build tree for not_found_path
                self.diagnostics.extend(create_diag(session, DiagnosticCode::OLS01001, &[&AstUtils::flatten_expr(base)], base.range()));
                continue;
            }
            if eval_base.len() > 1 {
                self.diagnostics.extend(create_diag(session, DiagnosticCode::OLS01003, &[&AstUtils::flatten_expr(base)], base.range()));
                continue;
            }
            let eval_base = &eval_base[0];
            let eval_symbol = eval_base.symbol.get_symbol(session, None, &mut vec![], None);
            let ref_sym = SymbolTable::follow_ref(&eval_symbol, session, None, false, true, None, None);
            if ref_sym.len() > 1 {
                self.diagnostics.extend(create_diag(session, DiagnosticCode::OLS01003, &[&AstUtils::flatten_expr(base)], base.range()));
                continue;
            }
            let symbol = ref_sym[0].upgrade_weak(session.st());
            let Some(symbol) = symbol else {
                continue;
            };
            if matches!(symbol, SymbolKey::Compiled(_)) {
                continue; //Compiled classes do not have their bases loaded
            }
            if let SymbolKey::Class(c) = symbol {
                //Even if this is a valid class, we have to be sure that its own bases should have been loaded already
                let sym_file = session.st().get_file(symbol);
                if let Some(file) = sym_file {
                    if session.st().build_status(file.into(), BuildSteps::ARCH_EVAL) != BuildStatus::DONE {
                        BuildScheduler::build_now(session, file, BuildSteps::ARCH_EVAL);
                    }
                    if self.file != file {
                        session.st_mut().add_dependency(self.file, file, self.current_step, BuildSteps::ARCH_EVAL);
                    }
                }
                session.st_mut()[loc_sym].bases.push(c.into());
            } else if !matches!(symbol, SymbolKey::Variable(_)) || session.st()[symbol.unwrap_variable_key()].is_value() { // if it's a variable and not a value, it means we can't evaluate it, let's skip diagnostic
                self.diagnostics.extend(create_diag(session, DiagnosticCode::OLS01002, &[&AstUtils::flatten_expr(base)], base.range()));
            }
        }
    }

    fn visit_sub_stmts(&mut self, session: &mut SessionInfo, stmts: &[Stmt]){
        stmts.iter().for_each(|stmt| self.visit_stmt(session, stmt));
    }

    fn visit_class_def(&mut self, session: &mut SessionInfo, class_stmt: &StmtClassDef) {
        let Some(class_key) = session.st().get_positioned_symbol(*self.sym_stack.last().unwrap(), &class_stmt.name, &class_stmt.range) else {
            return;
        };
        let c = class_key.unwrap_class_key();
        self.load_base_classes(session, c, class_stmt);
        let old_noqa = session.current_noqa.clone();
        session.current_noqa = session.st().get_noqas(class_key);
        self.sym_stack.push(class_key);
        self.visit_sub_stmts(session, &class_stmt.body);
        self.sym_stack.pop();
        if !session.st().is_external(self.sym_stack[0]) && session.ep_mgr()[session.st().get_entry(self.sym_stack[0])].typ() == EntryPointType::MAIN {
            if session.st().get_in_parents(class_key, &[SymType::FUNCTION], true).is_some() {
                self.diagnostics.extend(create_diag(session, DiagnosticCode::OLS03024, &[], class_stmt.name.range));
            } else {
                let odoo_builder_diags = PythonOdooBuilder::new(c).load(session);
                self.diagnostics.extend(odoo_builder_diags);
            }
        }
        session.current_noqa = old_noqa;
    }

    fn visit_func_def(&mut self, session: &mut SessionInfo, func_stmt: &StmtFunctionDef) {
        let scope = *self.sym_stack.last().unwrap();
        let function_sym = session.st().get_positioned_symbol(scope, &func_stmt.name, &func_stmt.range);
        let Some(function_sym_key) = function_sym else {
            return; // can be not found if AST is incomplete
        };
        let f = function_sym_key.unwrap_function_key();
        let func = &session.st()[f];
        let is_static = func.is_static;
        if func.can_be_in_class() || !matches!(scope, SymbolKey::Class(_)) {
            let mut is_first = true;
            for arg in func_stmt.parameters.posonlyargs.iter().chain(&func_stmt.parameters.args) {
                if is_first && !is_static && matches!(scope, SymbolKey::Class(_)) {
                    let is_class_method = session.st()[f].is_class_method;
                    let arg_name = arg.parameter.name.id.as_str();
                    let arg_sym = session.st()[f].symbols().get(arg_name).unwrap().get(&0).unwrap()[0]; //get first declaration
                    let v = arg_sym.unwrap_variable_key();
                    let evaluation = Evaluation::new_self(scope, Some(!is_class_method));
                    session.st_mut()[v].evaluations = vec![evaluation];
                    is_first = false;
                    continue;
                }
                is_first = false;
                if let Some(annotation) = &arg.parameter.annotation {
                    let mut deps = vec![vec![], vec![]];
                    if !self.file_mode {
                        deps.push(vec![]);
                    }
                    let (eval, diags) = Evaluation::eval_from_ast(session,
                                                annotation,
                                                scope,
                                                &func_stmt.range.start(),
                                                true,
                                                &mut deps);
                    session.st_mut().insert_dependencies(self.file, &deps, self.current_step);
                    let arg_name = arg.parameter.name.id.as_str();
                    let arg_sym = session.st()[f].symbols().get(arg_name).unwrap().get(&0).unwrap()[0];
                    let v = arg_sym.unwrap_variable_key();
                    session.st_mut()[v].evaluations = eval;
                    self.diagnostics.extend(diags);
                } else if let Some(default) = &arg.default {
                    let mut deps = vec![vec![], vec![]];
                    if !self.file_mode {
                        deps.push(vec![]);
                    }
                    let (eval, diags) = Evaluation::eval_from_ast(session,
                                                default,
                                                scope,
                                                &func_stmt.range.start(),
                                                false,
                                                &mut deps);
                    session.st_mut().insert_dependencies(self.file, &deps, self.current_step);
                    let arg_name = arg.parameter.name.id.as_str();
                    let arg_sym = session.st()[f].symbols().get(arg_name).unwrap().get(&0).unwrap()[0];
                    let v = arg_sym.unwrap_variable_key();
                    session.st_mut()[v].evaluations = eval;
                    self.diagnostics.extend(diags);
                }
            }
        } else if !is_static {
            self.diagnostics.extend(create_diag(session, DiagnosticCode::OLS01004, &[], func_stmt.name.range()));
        }
        if (!self.file_mode || session.st().get_in_parents(function_sym_key, &[SymType::CLASS], true).is_none())
        && session.st().build_status(BuildableSymbolKey::Function(f), BuildSteps::ARCH_EVAL) ==  BuildStatus::PENDING 
        {
            session.st_mut().set_build_status(BuildableSymbolKey::Function(f), BuildSteps::ARCH_EVAL, BuildStatus::IN_PROGRESS);
            let old_noqa = session.current_noqa.clone();
            session.current_noqa = session.st().get_noqas(function_sym_key);
            self.sym_stack.push(function_sym_key);
            self.visit_sub_stmts(session, &func_stmt.body);
            self.sym_stack.pop();
            session.current_noqa = old_noqa;
            PythonArchEval::handle_function_returns(session, func_stmt, f, &func_stmt.range.end(), &mut self.diagnostics);
            PythonArchEval::handle_func_evaluations(&mut session.sync_odoo.symbol_table, &func_stmt.body, f);
            session.st_mut().set_build_status(BuildableSymbolKey::Function(f), BuildSteps::ARCH_EVAL, BuildStatus::DONE);
        }
    }

    fn _visit_if(&mut self, session: &mut SessionInfo, if_stmt: &StmtIf) {
        self.visit_expr(session, &if_stmt.test);
        if let Some(first_stmt) = if_stmt.body.first() {
            self.resolve_narrowing_at(session, &if_stmt.test, first_stmt.range().start(), TestOutcome::Truthy);
        }
        self.visit_sub_stmts(session, &if_stmt.body);
        let mut last_test: &Expr = if_stmt.test.as_ref();
        let mut else_clause_exists = false;
        for elif_clause in if_stmt.elif_else_clauses.iter() {
            if let Some(test_clause) = elif_clause.test.as_ref() {
                self.resolve_narrowing_at(session, last_test, test_clause.range().start(), TestOutcome::Falsy);
                self.visit_expr(session, test_clause);
                if let Some(first_stmt) = elif_clause.body.first() {
                    self.resolve_narrowing_at(session, test_clause, first_stmt.range().start(), TestOutcome::Truthy);
                }
                last_test = test_clause;
            } else {
                else_clause_exists = true;
                if let Some(first_stmt) = elif_clause.body.first() {
                    self.resolve_narrowing_at(session, last_test, first_stmt.range().start(), TestOutcome::Falsy);
                }
            }
            self.visit_sub_stmts(session, &elif_clause.body);
        }
        if !else_clause_exists {
            self.resolve_narrowing_at(session, last_test, narrowing_anchor_after(if_stmt.range().end()), TestOutcome::Falsy);
        }
    }

    /// Fills in the narrowed types of the entry `declare_narrowing_at` recorded for `check`.
    fn resolve_narrowing_for_check(&mut self, session: &mut SessionInfo, check: &IsinstanceCheck, body_start: TextSize) {
        let scope = *self.sym_stack.last().unwrap();
        let Some(section) = Self::find_narrowing_section(session, scope, check, body_start) else { return };
        let per_call: Vec<Vec<ClassKey>> = check.accepted.iter()
            .filter_map(|accepted| self.resolve_checked_classes(session, scope, accepted, body_start))
            .collect();
        let checked_classes = Self::classes_admitted_by_every_call(session, &per_call);
        let checked_classes = Self::refine_current_type(session, scope, check, &checked_classes);
        if checked_classes.is_empty() {
            return;
        }
        let evaluations: Vec<Evaluation> = checked_classes.iter()
            .map(|&class_key| Evaluation::eval_from_symbol(session.st(), SymbolKey::Class(class_key), Some(true)))
            .collect();
        if let Some(narrowing) = session.st_mut().as_mut_symbol_mgr(scope).narrowings_mut()
            .get_mut(check.target_name)
            .and_then(|per_section| per_section.get_mut(&section))
            .and_then(|narrowings| narrowings.iter_mut().find(|narrowing| narrowing.check_range == check.target_range)) {
            narrowing.evaluations = evaluations;
        }
    }

    /// The classes one `isinstance` call accepts, or `None` when any of them is unknown.
    fn resolve_checked_classes(&mut self, session: &mut SessionInfo, scope: SymbolKey, accepted: &[&Expr], body_start: TextSize) -> Option<Vec<ClassKey>> {
        let mut classes = vec![];
        for type_expr in accepted {
            let mut deps = vec![vec![], vec![]];
            if !self.file_mode {
                deps.push(vec![]);
            }
            let (type_evals, diags) = Evaluation::eval_from_ast(session, type_expr, scope, &body_start, false, &mut deps);
            session.st_mut().insert_dependencies(self.file, &deps, self.current_step);
            self.diagnostics.extend(diags);
            let resolved_so_far = classes.len();
            for type_eval in &type_evals {
                let eval_symbol = type_eval.symbol.get_symbol(session, None, &mut self.diagnostics, None);
                for ref_sym in SymbolTable::follow_ref(&eval_symbol, session, None, false, true, None, None) {
                    // A value of a class, such as `type(x)` or a tuple held by a name, is not a class to check against.
                    if ref_sym.has_weak() && ref_sym.get_weak().instance == Some(true) {
                        continue;
                    }
                    if let Some(SymbolKey::Class(class_key)) = ref_sym.upgrade_weak(session.st()) {
                        classes.push(class_key);
                    }
                }
            }
            if classes.len() == resolved_so_far {
                return None;
            }
        }
        Some(classes)
    }

    /// The classes a value can still have once every call of an `and` chain has accepted it.
    fn classes_admitted_by_every_call(session: &mut SessionInfo, per_call: &[Vec<ClassKey>]) -> Vec<ClassKey> {
        let mut surviving: Vec<ClassKey> = vec![];
        for candidate in per_call.iter().flatten().copied() {
            if surviving.contains(&candidate) {
                continue;
            }
            if per_call.iter().all(|call| call.iter().any(|&accepted|
                accepted == candidate || ClassSymbol::inherits(session, candidate, accepted, &mut None)
            )) {
                surviving.push(candidate);
            }
        }
        surviving
    }

    /// What the check leaves of the type the name already has, or nothing when it adds nothing.
    fn refine_current_type(session: &mut SessionInfo, scope: SymbolKey, check: &IsinstanceCheck, checked_classes: &[ClassKey]) -> Vec<ClassKey> {
        if checked_classes.is_empty() {
            return vec![];
        }
        let current = Self::classes_in_force_at(session, scope, check);
        if current.is_empty() {
            return checked_classes.to_vec();
        }
        let mut refined: Vec<ClassKey> = vec![];
        for &known in current.iter() {
            if checked_classes.iter().any(|&checked| Self::admits(session, known, checked)) {
                refined.push(known);
            }
        }
        for &checked in checked_classes.iter() {
            if refined.contains(&checked) {
                continue;
            }
            let narrower_than_known = current.iter().any(|&known| Self::admits(session, checked, known));
            // Kept unless something already known is at least as narrow, which `refined` holds instead.
            let nothing_known_is_narrower = current.iter().all(|&known| !Self::admits(session, known, checked));
            if narrower_than_known || nothing_known_is_narrower {
                refined.push(checked);
            }
        }
        match refined.len() == current.len() && current.iter().all(|known| refined.contains(known)) {
            true => vec![],
            false => refined,
        }
    }

    fn admits(session: &mut SessionInfo, narrow: ClassKey, wide: ClassKey) -> bool {
        narrow == wide || ClassSymbol::inherits(session, narrow, wide, &mut None)
    }

    /// The classes the name can have where the check sits: the narrowing in force, and its declarations
    /// whenever that narrowing does not cover every path to it.
    fn classes_in_force_at(session: &mut SessionInfo, scope: SymbolKey, check: &IsinstanceCheck) -> Vec<ClassKey> {
        let position = check.target_range.start().to_u32();
        let narrowed = session.st().get_narrowing_for(scope, check.target_name, position);
        let covers_every_path = narrowed.as_ref().is_some_and(|narrowed| narrowed.covers_every_path);
        let mut classes: Vec<ClassKey> = vec![];
        for eval in narrowed.map(|narrowed| narrowed.evaluations).unwrap_or_default() {
            Self::push_followed_classes(session, eval, &mut classes);
        }
        if !covers_every_path {
            for &declared_sym in SymbolTable::infer_name(session.sync_odoo, scope, check.target_name, Some(position)).symbols.iter() {
                let eval = Evaluation::eval_from_symbol(session.st(), declared_sym, None);
                Self::push_followed_classes(session, eval, &mut classes);
            }
        }
        classes
    }

    fn push_followed_classes(session: &mut SessionInfo, eval: Evaluation, into: &mut Vec<ClassKey>) {
        let eval_symbol = eval.symbol.get_symbol(session, None, &mut vec![], None);
        for ref_sym in SymbolTable::follow_ref(&eval_symbol, session, None, false, false, None, None) {
            if let Some(SymbolKey::Class(class_key)) = ref_sym.upgrade_weak(session.st())
                && !into.contains(&class_key) {
                into.push(class_key);
            }
        }
    }

    /// The section `declare_narrowing_at` attached this check to.
    fn find_narrowing_section(session: &SessionInfo, scope: SymbolKey, check: &IsinstanceCheck, anchor: TextSize) -> Option<u32> {
        let symbol_mgr = session.st().as_symbol_mgr(scope);
        symbol_mgr.narrowings().get(check.target_name)?.iter()
            .find(|(section, narrowings)| {
                symbol_mgr.get_sections().get(**section as usize).is_some_and(|range| range.start == anchor.to_u32())
                    && narrowings.iter().any(|narrowing| narrowing.check_range == check.target_range)
            })
            .map(|(section, _)| *section)
    }

    /// Counterpart of `declare_narrowing_at`: resolves what it declared at `anchor`.
    fn resolve_narrowing_at(&mut self, session: &mut SessionInfo, test: &Expr, anchor: TextSize, outcome: TestOutcome) {
        for check in match_narrowing_checks(test, outcome) {
            self.resolve_narrowing_for_check(session, &check, anchor);
        }
    }

    fn _visit_for(&mut self, session: &mut SessionInfo, for_stmt: &StmtFor) {
        self.visit_expr(session, &for_stmt.iter);
        let mut deps = vec![vec![], vec![]];
        if !self.file_mode {
            deps.push(vec![]);
        }

        let declared = python_utils::unpack_assign(&[*for_stmt.target.clone()], None, None);
        let unpacked = python_utils::unpack_iter_assign(&[*for_stmt.target.clone()], None, Some(&for_stmt.iter));
        let mut variables = Vec::new();
        for assign in declared.iter() {
            let AssignTargetType::Name(assign_target) = &assign.target else {
                variables.push(None);
                continue;
            };
            let variable = session.st().get_positioned_symbol(*self.sym_stack.last().unwrap(), &assign_target.id, &assign_target.range());
            variables.push(variable.map(|variable| (variable, assign_target.range())));
        }
        //iterate through all different assignation to associate the different evaluations
        for variable in variables.iter() {
            let Some((variable, target_range)) = variable else {continue};
            let variable = variable.unwrap_variable_key();
            session.st_mut()[variable].evaluations = vec![];
            for assign in unpacked.iter() {
                let Some(indexed_assign) = assign.iter().find(|assign|
                    matches!(&assign.target, AssignTargetType::Name(name) if name.range == *target_range)
                ) else {continue};
                match &indexed_assign.value {
                    Some(_) if indexed_assign.index.is_some() => {}, // Unpackable value, skip for now
                    Some(value) => {
                        let (eval_iter_node, diags) = Evaluation::eval_from_ast(session,
                            value,
                            *self.sym_stack.last().unwrap(),
                            &for_stmt.target.range().start(), false, &mut deps);
                        session.st_mut().insert_dependencies(self.file, &deps, self.current_step);
                        self.diagnostics.extend(diags);
                        for eval_iter in eval_iter_node.iter() {
                            let eval_symbol = eval_iter.symbol.get_symbol(session, None, &mut vec![], None);
                            let symbol_eval = SymbolTable::follow_ref(&eval_symbol, session, None, false, false, None, None);
                            if symbol_eval.is_empty() { //usually we expect follow_ref to return something, but that's not the case right now. This guard prevents crashes.
                                continue;
                            }
                            let Some(symbol_type) = symbol_eval[0].upgrade_weak(session.st()) else {continue};
                            let context = Context::from_iter([(ContextKey::ParentFor, ContextValue::SYMBOL(symbol_type.into()))]);
                            let symbol = eval_iter.symbol.get_symbol_as_weak(session, Some(&context), &mut vec![], None);
                            session.st_mut()[variable].evaluations.push(Evaluation::eval_from_ptr(&EvaluationSymbolPtr::WEAK(symbol)));
                        }
                    },
                    None => {
                        //Value is not coming from the unpack, because value on the right is not a tuple or list, or there is too many values to unpack
                        //We can then evaluate the right side by searching for an __iter__ method and assign the return value to the variable.
                        //We restrict that to the case where target is a simple variable, because we don't want to try to unpack the return value of the method (for now)
                        if variables.len() != 1 {continue;}
                        //if None but the value is a tuple or list, it means that the unpacking failed because too many values to unpack
                        if matches!(for_stmt.iter.as_ref(), Expr::Tuple(_)) ||
                        matches!(for_stmt.iter.as_ref(), Expr::List(_)) ||
                        matches!(for_stmt.iter.as_ref(), Expr::Set(_)) {continue;}
                        let (eval_iter_node, diags) = Evaluation::eval_from_ast(session,
                            &for_stmt.iter,
                            *self.sym_stack.last().unwrap(),
                            &for_stmt.target.range().start(), false, &mut deps);
                        session.st_mut().insert_dependencies(self.file, &deps, self.current_step);
                        self.diagnostics.extend(diags);
                        if eval_iter_node.len() == 1 { //Only handle values that we are sure about
                            let eval = &eval_iter_node[0];
                            let eval_symbol = eval.symbol.get_symbol(session, None, &mut vec![], None);
                            if !eval_symbol.is_expired_if_weak(session.st()) {
                                let symbol_eval = SymbolTable::follow_ref(&eval_symbol, session, None, false, false, None, None);
                                if symbol_eval.len() == 1 && let Some(symbol_type) = symbol_eval[0].upgrade_weak(session.st())
                                    && matches!(symbol_type, SymbolKey::Class(_)) {
                                        let (iters, _) = SymbolTable::get_member_symbol(session, symbol_type, "__iter__", None, MemberFlag::PreventComodel);
                                        if let Some(&SymbolKey::Function(iter)) = iters.first() && iters.len() == 1 {
                                            SyncOdoo::ensure_func_evaluations(session, iter);
                                            let evals = &session.st()[iter].evaluations;
                                            if evals.len() == 1 {
                                                let eval_iter = evals[0].clone();
                                                if for_stmt.target.is_name_expr() { //only handle simple variable for now
                                                    let variable = session.st().get_positioned_symbol(*self.sym_stack.last().unwrap(), &for_stmt.target.as_name_expr().unwrap().id, &for_stmt.target.range());

                                                    let symbol = eval_iter.symbol.get_symbol_as_weak(session, Some(&Context::from_iter([(ContextKey::ParentFor, ContextValue::SYMBOL(symbol_type.into()))])), &mut vec![], None);
                                                    let v = variable.unwrap().unwrap_variable_key();
                                                    session.st_mut()[v].evaluations = vec![Evaluation::eval_from_symbol(session.st(), symbol.weak, symbol.instance)];
                                                }
                                            }
                                        }
                                    }
                            }
                        }
                    }
                }
            }
        }
        self.visit_sub_stmts(session, &for_stmt.body);
        //TODO split evaluation
        self.visit_sub_stmts(session, &for_stmt.orelse);
    }

    fn _visit_try(&mut self, session: &mut SessionInfo, try_stmt: &StmtTry) {
        let mut safe_import = false;
        for handler in try_stmt.handlers.iter() {
            let handler = handler.as_except_handler().unwrap();
            if let Some(type_) = &handler.type_
                && type_.is_name_expr() && type_.as_name_expr().unwrap().id == "ImportError" {
                    safe_import = true;
                }
        }
        self.safe_import.push(safe_import);
        self.visit_sub_stmts(session, &try_stmt.body);
        self.safe_import.pop();
        self.visit_sub_stmts(session, &try_stmt.orelse);
        self.visit_sub_stmts(session, &try_stmt.finalbody);
        for except_handler in try_stmt
            .handlers
            .iter()
            .flat_map(ExceptHandler::as_except_handler)
        {
            //Prevent import error in catch clause of ImportError too
            let mut added_safe_import = false;
            if let Some(type_) = &except_handler.type_
                && type_.is_name_expr()
                && type_.as_name_expr().unwrap().id == "ImportError"
            {
                added_safe_import = true;
                self.safe_import.push(true);
            }
            if let Some(test_clause) = except_handler.type_.as_ref() {
                self.visit_expr(session, test_clause)
            }
            self.visit_sub_stmts(session, &except_handler.body);
            if added_safe_import {
                self.safe_import.pop();
            }
        }
    }

    fn _visit_return(&mut self, session: &mut SessionInfo, return_stmt: &StmtReturn) {
        if let Some(value) = return_stmt.value.as_ref() {
            self.visit_expr(session, value);
        }
        let func = *self.sym_stack.last().unwrap();
        if let SymbolKey::Function(f) = func {
            if let Some(value) = return_stmt.value.as_ref() {
                let mut deps = vec![vec![], vec![]];
                if !self.file_mode {
                    deps.push(vec![]);
                }
                let (eval, diags) = Evaluation::eval_from_ast(session, value, func, &return_stmt.range.start(), false, &mut deps);
                session.sync_odoo.symbol_table.insert_dependencies(self.file, &deps, self.current_step);
                self.diagnostics.extend(diags);
                FunctionSymbol::add_return_evaluations(f, session, eval);
            } else {
                FunctionSymbol::add_return_evaluations(f, session, vec![Evaluation::new_none()]);
            }
        }
    }

    fn visit_with(&mut self, session: &mut SessionInfo, with_stmt: &StmtWith) {
        for item in with_stmt.items.iter() {
            self.visit_expr(session, &item.context_expr);
            if let Some(var) = item.optional_vars.as_ref() {
                match var.as_ref() {
                    Expr::Name(expr_name) => {
                        let variable = session.st().get_positioned_symbol(*self.sym_stack.last().unwrap(), &expr_name.id, &expr_name.range());
                        if let Some(SymbolKey::Variable(variable_key)) = variable {
                            let parent = session.st()[variable_key].parent();
                            let mut deps = vec![vec![], vec![]];
                            if !self.file_mode {
                                deps.push(vec![]);
                            }
                            let (context_mgr_evals, diags) = Evaluation::eval_from_ast(session, &item.context_expr, parent, &with_stmt.range.start(), false, &mut deps);
                            session.st_mut().insert_dependencies(self.file, &deps, self.current_step);
                            // The expression name in with <> [as <name>], is the result of __enter__.
                            let mut enter_evals = vec![];
                            for context_mgr_eval in context_mgr_evals.iter() {
                                let symbol = context_mgr_eval.symbol.get_symbol_as_weak(session, None, &mut self.diagnostics, Some(session.st().parent_file_or_function(variable_key.into()).unwrap()));
                                if let Some(symbol) = symbol.weak.upgrade(session.st()) {
                                    let _enter_ = session.st().get_symbol(symbol, (&[], &["__enter__"]), u32::MAX);
                                    if let Some(&SymbolKey::Function(_enter_)) = _enter_.last() {
                                        SyncOdoo::ensure_func_evaluations(session, _enter_);
                                        enter_evals.extend(session.st()[_enter_].evaluations.clone());
                                    }
                                }
                            }
                            session.st_mut()[variable_key].evaluations = enter_evals;
                            self.diagnostics.extend(diags);
                        }
                    },
                    Expr::Tuple(_) => {continue;},
                    Expr::List(_) => {continue;},
                    _ => {continue;}
                }
            }

        }
        self.visit_sub_stmts(session, &with_stmt.body);
    }

    fn _visit_match(&mut self, session: &mut SessionInfo<'_>, match_stmt: &ruff_python_ast::StmtMatch) {
        match_stmt.cases.iter().for_each(|case| {
            if let Some(test_clause) = case.guard.as_ref() { self.visit_expr(session, test_clause) }
            self.visit_sub_stmts(session, &case.body)
        });
    }

    fn visit_while(&mut self, session: &mut SessionInfo, while_stmt: &StmtWhile) {
        self.visit_expr(session, &while_stmt.test);
        if let Some(first_stmt) = while_stmt.body.first() {
            self.resolve_narrowing_at(session, &while_stmt.test, first_stmt.range().start(), TestOutcome::Truthy);
        }
        self.visit_sub_stmts(session, &while_stmt.body);
        self.resolve_narrowing_at(session, &while_stmt.test, loop_exit_anchor(&while_stmt.orelse, while_stmt.range().end()), TestOutcome::Falsy);
        self.visit_sub_stmts(session, &while_stmt.orelse);
    }

    // Handle function return annotation
    // Evaluate return annotation and add it to function evaluations
    fn handle_function_returns(
        session: &mut SessionInfo,
        func_stmt: &StmtFunctionDef,
        func_sym: FunctionKey,
        max_infer: &TextSize,
        diagnostics: &mut Vec<Diag>,
    ) {

        if let Some(returns_ann) = func_stmt.returns.as_ref() {
            let mut deps = vec![vec![], vec![]];
            let parent = session.st()[func_sym].parent();
            let (mut evaluations, diags) = Evaluation::eval_from_ast(
                session,
                returns_ann,
                parent,
                max_infer,
                true,
                &mut deps,
            );
            // Check for type annotation `typing.Self`, if so, return a `self` evaluation
            // And give it priority over other evaluations
            if evaluations.iter().any(|evaluation|
                !SymbolTable::follow_ref(
                    &evaluation.symbol.get_symbol(session, None, diagnostics, None),
                    session,
                    None,
                    false,
                    false,
                    Some((&["typing"], &["Self"])),
                    None
                ).is_empty()
            ){
                if let Some(base) = session.st().get_in_parents(func_sym.into(), &[SymType::CLASS], true) {
                    let is_class_method = session.st()[func_sym].is_class_method;
                    session.st_mut()[func_sym].evaluations = vec![Evaluation::new_self(base, Some(!is_class_method))];
                }
                return;
            }
            for eval in evaluations.iter_mut() { //as this is an evaluation, we need to set the instance to true
                if let EvaluationSymbolPtr::WEAK(sym_weak) = eval.symbol.get_mut_symbol_ptr() {
                    sym_weak.instance = Some(true);
                }
            }
            if let Some(file_sym) = session.st().get_file(func_sym.into()) {
                session.st_mut().insert_dependencies(file_sym, &deps, BuildSteps::ARCH_EVAL);
            }
            diagnostics.extend(diags);
            session.st_mut()[func_sym].evaluations = evaluations;
        }
    }

    // Handle function evaluation if traversing the body did not get any evaluations
    // First we check if it is a function signature with no body ( like in stubs ) like def func():...
    // If so we give it an Any evaluation because it is undetermined, otherwise we give it None, because that means
    // we have a body but no return statement, which defaults to return None at the end
    fn handle_func_evaluations(
        symbol_table: &mut SymbolTable,
        func_body: &[Stmt],
        func_sym: FunctionKey,
    ){
        let func_mut = &mut symbol_table[func_sym];
        if func_mut.evaluations.is_empty() {
            let has_implementation = !matches!(
                func_body.first(),
                Some(Stmt::Expr(StmtExpr { range: _, value:  x, node_index: _})) if matches!(**x, Expr::EllipsisLiteral(_))
            );
            func_mut.evaluations  = vec![
                if has_implementation {
                    Evaluation::new_none()
                } else {
                    Evaluation::new_any()
                }
            ];
        }
    }

    pub fn get_nested_sub_field(
        session: &mut SessionInfo,
        field_name: &str,
        class_sym: ClassKey,
        from_module: Option<ModuleKey>,
    ) -> Vec<SymbolKey>{
        let mut syms = vec![];
        let mut deep_field_walker = DeepFieldEvalWalker::new(class_sym.into(), from_module);
        for sub_field_name in field_name.split(".") {
            let Some(base_symbol) = deep_field_walker.get_model_symbol(session) else {
                break;
            };
            syms = deep_field_walker.get_model_fields(session, base_symbol, sub_field_name);
        }
        syms
    }
}
