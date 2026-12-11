use super::features_utils::TypeInfo;
use crate::constants::{OYarn, SymType};
use crate::core::evaluation::{
    Evaluation, EvaluationSymbol, EvaluationSymbolPtr, EvaluationSymbolWeak, HookName
};
use crate::core::evaluation_context::{Context, ContextKey, ContextValue};
use crate::core::evaluation_utils::DeepFieldEvalWalker;
use crate::core::file_mgr::FileInfoKey;
use crate::core::import_resolver;
use crate::core::{odoo::SyncOdoo, python_utils};
use crate::core::selection::{self, MergedSelection, SelectionValue};
use crate::core::python_odoo_builder::ACCESS_OPERATOR_OPTIONS;
use crate::core::symbols::storage::xml::xml_field_symbol::XmlFieldName;
use crate::core::symbols::ModuleSymbol;
use crate::core::symbols::symbol_keys::{
    ClassKey, ModelSymbolKey, ModuleKey, SourceFileKey, SymbolKey,
};
use crate::core::symbols::storage::SymbolTable;
use crate::features::ast_utils::AstUtils;
use crate::features::features_utils;
use crate::features::features_utils::{ApiDecorator, FieldParam, OrderItem, SpecialArg};
use crate::threads::SessionInfo;
use crate::{oyarn, Sy, S};
use itertools::Itertools;
use lsp_types::{
    CompletionContext, CompletionItem, CompletionItemKind, CompletionItemLabelDetails, CompletionList, CompletionResponse, MarkupContent,
};
use ruff_python_ast::{
    Decorator, ExceptHandler, Expr, ExprAttribute, ExprIf, ExprName, ExprSlice, ExprSubscript,
    ExprYield, Identifier, Stmt, StmtGlobal, StmtImport, StmtImportFrom, StmtNonlocal,
};
use ruff_text_size::{Ranged, TextSize};


#[allow(non_camel_case_types)]
#[derive(Debug, Clone, PartialEq)]
pub enum ExpectedType {
    MODEL_NAME,
    DOMAIN(SymbolKey),
    DOMAIN_LIST(SymbolKey),
    DOMAIN_OPERATOR,
    DOMAIN_FIELD(SymbolKey),
    DOMAIN_COMPARATOR,
    DOMAIN_ACCESS_VALUE,
    CLASS(ClassKey),
    SIMPLE_FIELD(Option<OYarn>),
    NESTED_FIELD(Option<OYarn>),
    EXTERNAL_FIELD(OYarn), // Like in inverse_name='field_name', we attach the comodel_name
    METHOD_NAME,
    INHERITS,
    XML_ID(Option<OYarn>), // the model the record must have, e.g. res.groups for a groups list
    ORDER(ModelSymbolKey), // An order on the fields of this model, like `_order = "name desc"`
    RECORD_VALUES(ModelSymbolKey), // The field values of the model, like in `write({'name': 'x'})`
    RECORD_VALUES_LIST(ModelSymbolKey), // A list (or values directly for Backwards compatibility) of field values of the model for `create`
    MODEL_FIELD(ModelSymbolKey), // A field of the model, like the keys of the values given to `write({'name': 'x'})`
    SELECTION_VALUE(ModelSymbolKey, OYarn), // A value of the Selection field at a path of the model, like in `write({'state': 'draft'})` or `[('partner_id.state', '=', 'draft')]`
    SELECTION_DEFAULT(Vec<SelectionValue>), // The default of a Selection field, one of the values of its call, like in `fields.Selection([...], default='draft')`
}

pub struct CompletionFeature;

impl CompletionFeature {

    pub fn autocomplete(session: &mut SessionInfo,
        file_symbol: SourceFileKey,
        file_info: FileInfoKey,
        completion_context: Option<CompletionContext>,
        line: u32,
        character: u32
    ) -> Option<CompletionResponse> {
        let offset = session.file_mgr()[file_info].position_to_offset(line, character, session.sync_odoo.encoding);
        let py_ast = session.file_mgr()[file_info].file_info_ast.ast.as_py_ast().cloned()?;
        let ast = py_ast.get_stmts();
        let is_completion_invoked = completion_context.as_ref().is_none_or(|context| {
            context.trigger_kind == lsp_types::CompletionTriggerKind::INVOKED
        });
        complete_vec_stmt(ast, session, file_symbol, offset).or_else(|| {
            if is_completion_invoked {
                // Only complete names on empty result if invoked manually not with trigger character
                // This avoid autocompleting on every dot or parenthesis or comma, which is not always wanted
                complete_name(session, file_symbol, offset, false, "")
            } else {
                None
            }
        })
    }
}

/* **********************************************************************
***************************** Statements ********************************
*********************************************************************** */

fn complete_stmt(session: &mut SessionInfo, file: SourceFileKey, stmt: &Stmt, offset: usize) -> Option<CompletionResponse> {
    match stmt {
        Stmt::FunctionDef(stmt_function_def) => complete_function_def_stmt(session, file, stmt_function_def, offset),
        Stmt::ClassDef(stmt_class_def) => complete_class_def_stmt(session, file, stmt_class_def, offset),
        Stmt::Return(stmt_return) => complete_return_stmt(session, file, stmt_return, offset),
        Stmt::Delete(stmt_delete) => complete_delete_stmt(session, file, stmt_delete, offset),
        Stmt::Assign(stmt_assign) => complete_assign_stmt(session, file, stmt_assign, offset),
        Stmt::AugAssign(stmt_aug_assign) => complete_aug_assign_stmt(session, file, stmt_aug_assign, offset),
        Stmt::AnnAssign(stmt_ann_assign) => complete_ann_assign_stmt(session, file, stmt_ann_assign, offset),
        Stmt::TypeAlias(stmt_type_alias) => complete_type_alias_stmt(session, file, stmt_type_alias, offset),
        Stmt::For(stmt_for) => complete_for_stmt(session, file, stmt_for, offset),
        Stmt::While(stmt_while) => complete_while_stmt(session, file, stmt_while, offset),
        Stmt::If(stmt_if) => complete_if_stmt(session, file, stmt_if, offset),
        Stmt::With(stmt_with) => complete_with_stmt(session, file, stmt_with, offset),
        Stmt::Match(stmt_match) => complete_match_stmt(session, file, stmt_match, offset),
        Stmt::Raise(stmt_raise) => complete_raise_stmt(session, file, stmt_raise, offset),
        Stmt::Try(stmt_try) => complete_try_stmt(session, file, stmt_try, offset),
        Stmt::Assert(stmt_assert) => complete_assert_stmt(session, file, stmt_assert, offset),
        Stmt::Import(stmt_import) => complete_import_stmt(session, file, stmt_import, offset),
        Stmt::ImportFrom(stmt_import_from) => complete_import_from_stmt(session, file, stmt_import_from, offset),
        Stmt::Global(stmt_global) => complete_global_stmt(session, file, stmt_global, offset),
        Stmt::Nonlocal(stmt_nonlocal) => complete_nonlocal_stmt(session, file, stmt_nonlocal, offset),
        Stmt::Expr(stmt_expr) => complete_expr(&stmt_expr.value, session, file, offset, false, &[]),
        Stmt::Pass(_) => None,
        Stmt::Break(_) => None,
        Stmt::Continue(_) => None,
        Stmt::IpyEscapeCommand(_) => None,
    }
}

fn complete_vec_stmt(stmts: &[Stmt], session: &mut SessionInfo, file_symbol: SourceFileKey, offset: usize) -> Option<CompletionResponse> {
    let mut previous = None;
    for stmt in stmts.iter() {
        if previous.is_none() {
            previous = Some(stmt);
            continue;
        }
        if stmt.range().start().to_usize() > offset { //Next stmt is too far, previous was the right one !
            return complete_stmt(session, file_symbol, previous.unwrap(), offset);
        } else if stmt.range().end().to_usize() > offset { //This stmt finish after the offset, so the actual is the right one !
            return complete_stmt(session, file_symbol, stmt, offset);
        }
        previous = Some(stmt);
    }
    //if the right stmt is the last one
    if let Some(last_statement) = previous
        && last_statement.end().to_usize() >= offset
    {
        return complete_stmt(session, file_symbol, last_statement, offset);
    }
    //The user is writing after the last stmt
    None
}

fn complete_function_def_stmt(session: &mut SessionInfo<'_>, file: SourceFileKey, stmt_function_def: &ruff_python_ast::StmtFunctionDef, offset: usize) -> Option<CompletionResponse> {
    for decorator in stmt_function_def.decorator_list.iter(){
        if let Some(result) = complete_decorator_call(session, file, offset, decorator, &stmt_function_def.range.start()){
            return Some(result);
        }
    }
    if !stmt_function_def.body.is_empty()
        && offset > stmt_function_def.body.first().unwrap().range().start().to_usize() && stmt_function_def.body.last().unwrap().range().end().to_usize() >= offset
    {
        return complete_vec_stmt(&stmt_function_def.body, session, file, offset);
    }
    None
}

fn complete_class_def_stmt(session: &mut SessionInfo<'_>, file: SourceFileKey, stmt_class_def: &ruff_python_ast::StmtClassDef, offset: usize) -> Option<CompletionResponse> {
    if let Some(base) = stmt_class_def.bases().iter().find(|base| offset > base.range().start().to_usize() && offset <= base.range().end().to_usize()) {
        return complete_expr( base, session, file, offset, false, &[]); //TODO only classes?
    }
    if !stmt_class_def.body.is_empty()
        && offset > stmt_class_def.body.first().unwrap().range().start().to_usize() && stmt_class_def.body.last().unwrap().range().end().to_usize() >= offset {
            return complete_vec_stmt(&stmt_class_def.body, session, file, offset);
        }
    None
}

fn complete_return_stmt(session: &mut SessionInfo<'_>, file: SourceFileKey, stmt_return: &ruff_python_ast::StmtReturn, offset: usize) -> Option<CompletionResponse> {
    if let Some(expr) = stmt_return.value.as_ref() {
        return complete_expr( expr, session, file, offset, false, &[]);
    }
    None
}

fn complete_delete_stmt(session: &mut SessionInfo<'_>, file: SourceFileKey, stmt_delete: &ruff_python_ast::StmtDelete, offset: usize) -> Option<CompletionResponse> {
    let target = stmt_delete.targets.iter().find(|target| offset > target.range().start().to_usize() && offset <= target.range().end().to_usize())?;
    complete_expr( target, session, file, offset, false, &[])
}

/// Returns the expected types of `assigned_value` in an assignment to `target`, e.g. model names
/// for `_inherit[s]`, `_order` values, and assigning to Selection fields.
fn expected_types_of_target(
    session: &mut SessionInfo,
    file: SourceFileKey,
    target: &Expr,
    assigned_value: &Expr,
) -> Vec<ExpectedType> {
    // A value of the field the target is, e.g. `rec.state = '`
    if let Expr::Attribute(attribute) = target
        && assigned_value.is_string_literal_expr()
    {
        return selection_value_expected_types(session, file, target, attribute.attr.as_str(), false);
    }
    let Some(target_name) = target.as_name_expr() else {
        return vec![];
    };
    match target_name.id.as_str() {
        "_inherit" => vec![ExpectedType::MODEL_NAME],
        "_inherits" => vec![ExpectedType::INHERITS],
        "_order" => {
            let scope = get_and_build_scope(session, file, assigned_value.range().start().to_u32(), true);
            features_utils::order_model_class(session, scope)
                .map(|class| ExpectedType::ORDER(class.into()))
                .into_iter()
                .collect()
        }
        _ => vec![],
    }
}

fn complete_assign_stmt(
    session: &mut SessionInfo<'_>,
    file: SourceFileKey,
    stmt_assign: &ruff_python_ast::StmtAssign,
    offset: usize,
) -> Option<CompletionResponse> {
    if offset > stmt_assign.value.range().start().to_usize() && offset <= stmt_assign.value.range().end().to_usize() {
        let expected_type = match stmt_assign.targets.as_slice() {
            [target] => expected_types_of_target(session, file, target, &stmt_assign.value),
            _ => vec![],
        };
        return complete_expr( &stmt_assign.value, session, file, offset, false, &expected_type);
    }
    None
}

fn complete_aug_assign_stmt(session: &mut SessionInfo<'_>, file: SourceFileKey, stmt_aug_assign: &ruff_python_ast::StmtAugAssign, offset: usize) -> Option<CompletionResponse> {
    if offset > stmt_aug_assign.value.range().start().to_usize() && offset <= stmt_aug_assign.value.range().end().to_usize() {
        return complete_expr( &stmt_aug_assign.value, session, file, offset, false, &[]);
    }
    None
}

fn complete_ann_assign_stmt(session: &mut SessionInfo<'_>, file: SourceFileKey, stmt_ann_assign: &ruff_python_ast::StmtAnnAssign, offset: usize) -> Option<CompletionResponse> {
    if let Some(expr) = stmt_ann_assign.value.as_ref()
        && offset > expr.range().start().to_usize() && offset <= expr.range().end().to_usize() {
            let expected_type = expected_types_of_target(session, file, &stmt_ann_assign.target, expr);
            return complete_expr( expr, session, file, offset, false, &expected_type);
        }
    None
}

fn complete_type_alias_stmt(_session: &mut SessionInfo<'_>, _file: SourceFileKey, _stmt_type_alias: &ruff_python_ast::StmtTypeAlias, _offset: usize) -> Option<CompletionResponse> {
    None
}

fn complete_for_stmt(session: &mut SessionInfo<'_>, file: SourceFileKey, stmt_for: &ruff_python_ast::StmtFor, offset: usize) -> Option<CompletionResponse> {
    if offset > stmt_for.iter.range().start().to_usize() && offset <= stmt_for.iter.range().end().to_usize() {
        return complete_expr( &stmt_for.iter, session, file, offset, false, &[]);
    }
    if !stmt_for.body.is_empty()
        && offset > stmt_for.body.first().unwrap().range().start().to_usize() && stmt_for.body.last().unwrap().range().end().to_usize() >= offset {
            return complete_vec_stmt(&stmt_for.body, session, file, offset);
        }
    None
}

fn complete_while_stmt(session: &mut SessionInfo<'_>, file: SourceFileKey, stmt_while: &ruff_python_ast::StmtWhile, offset: usize) -> Option<CompletionResponse> {
    if offset > stmt_while.test.range().start().to_usize() && offset <= stmt_while.test.range().end().to_usize() {
        return complete_expr( &stmt_while.test, session, file, offset, false, &[]);
    }
    if !stmt_while.body.is_empty()
        && offset > stmt_while.body.first().unwrap().range().start().to_usize() && stmt_while.body.last().unwrap().range().end().to_usize() >= offset {
            return complete_vec_stmt(&stmt_while.body, session, file, offset);
        }
    None
}

fn complete_if_stmt(session: &mut SessionInfo<'_>, file: SourceFileKey, stmt_if: &ruff_python_ast::StmtIf, offset: usize) -> Option<CompletionResponse> {
    if offset > stmt_if.test.range().start().to_usize() && offset <= stmt_if.test.range().end().to_usize() {
        return complete_expr( &stmt_if.test, session, file, offset, false, &[]);
    }
    if !stmt_if.body.is_empty()
        && offset > stmt_if.body.first().unwrap().range().start().to_usize() && stmt_if.body.last().unwrap().range().end().to_usize() >= offset {
            return complete_vec_stmt(&stmt_if.body, session, file, offset);
        }
    None
}

fn complete_with_stmt(session: &mut SessionInfo<'_>, file: SourceFileKey, stmt_with: &ruff_python_ast::StmtWith, offset: usize) -> Option<CompletionResponse> {
    //TODO complete with items
    // if stmt_with.items.len() > 0 {
    //     for item in stmt_with.items.iter() {
    //         if offset > item.range().start().to_usize() && offset < item.range().end().to_usize() {
    //             return complete_expr( item, session, file, offset);
    //         }
    //     }
    // }
    if !stmt_with.body.is_empty()
        && offset > stmt_with.body.first().unwrap().range().start().to_usize() && stmt_with.body.last().unwrap().range().end().to_usize() >= offset {
            return complete_vec_stmt(&stmt_with.body, session, file, offset);
        }
    None
}

fn complete_match_stmt(session: &mut SessionInfo<'_>, file: SourceFileKey, stmt_match: &ruff_python_ast::StmtMatch, offset: usize) -> Option<CompletionResponse> {
    let case = stmt_match.cases.iter().find(|case| {
        !case.body.is_empty()
            && offset > case.body.first().as_ref().unwrap().range().start().to_usize() && offset <= case.body.last().as_ref().unwrap().range().end().to_usize()
    })?;
    complete_vec_stmt(&case.body, session, file, offset)
}

fn complete_raise_stmt(session: &mut SessionInfo<'_>, file: SourceFileKey, stmt_raise: &ruff_python_ast::StmtRaise, offset: usize) -> Option<CompletionResponse> {
    if let Some(exc) = &stmt_raise.exc
        && offset > exc.range().start().to_usize() && offset <= exc.range().end().to_usize()
    {
        return complete_expr( exc, session, file, offset, false, &[]);
    }
    None
}

fn complete_try_stmt(session: &mut SessionInfo<'_>, file: SourceFileKey, stmt_try: &ruff_python_ast::StmtTry, offset: usize) -> Option<CompletionResponse> {
    if !stmt_try.body.is_empty()
        && offset > stmt_try.body.first().unwrap().range().start().to_usize() && stmt_try.body.last().unwrap().range().end().to_usize() >= offset
    {
        return complete_vec_stmt(&stmt_try.body, session, file, offset);
    }
    let handler_hit = stmt_try.handlers.iter().find_map(|handler| {
        match handler {
            ExceptHandler::ExceptHandler(except_handler_except_handler) => {
                (offset > except_handler_except_handler.range().start().to_usize() && except_handler_except_handler.range().end().to_usize() >= offset)
                    .then(|| complete_vec_stmt(&except_handler_except_handler.body, session, file, offset))
            },
        }
    });
    if let Some(result) = handler_hit {
        return result;
    }
    if !stmt_try.orelse.is_empty()
        && offset > stmt_try.orelse.first().unwrap().range().start().to_usize() && stmt_try.orelse.last().unwrap().range().end().to_usize() >= offset {
            return complete_vec_stmt(&stmt_try.orelse, session, file, offset);
        }
    if !stmt_try.finalbody.is_empty()
        && offset > stmt_try.finalbody.first().unwrap().range().start().to_usize() && stmt_try.finalbody.last().unwrap().range().end().to_usize() >= offset {
            return complete_vec_stmt(&stmt_try.finalbody, session, file, offset);
        }
    None
}

fn complete_assert_stmt(session: &mut SessionInfo<'_>, file: SourceFileKey, stmt_assert: &ruff_python_ast::StmtAssert, offset: usize) -> Option<CompletionResponse> {
    if offset > stmt_assert.test.as_ref().range().start().to_usize() && offset <= stmt_assert.test.as_ref().range().end().to_usize() {
        return complete_expr( stmt_assert.test.as_ref(), session, file, offset, false, &[]);
    }
    if let Some(msg) = &stmt_assert.msg
        && offset > msg.range().start().to_usize() && offset <= msg.range().end().to_usize() {
            return complete_expr( msg, session, file, offset, false, &[]);
        }
    None
}

fn complete_import_stmt(session: &mut SessionInfo, file: SourceFileKey, stmt_import: &StmtImport, offset: usize) -> Option<CompletionResponse> {
    let mut items = vec![];
    if let Some(alias) = stmt_import.names.iter().find(|alias| alias.name.range().start().to_usize() < offset && alias.name.range.end().to_usize() >= offset) {
        let to_complete = typed_name(&alias.name, offset);
        let names = import_resolver::get_all_valid_names(session, file, None, to_complete, 0, false);
        for (name, sym_typ) in names {
            items.push(CompletionItem {
                label: name.to_string(),
                kind: Some(get_completion_item_kind(&sym_typ)),
                ..Default::default()
            });
        }
    }
    Some(CompletionResponse::List(CompletionList {
        is_incomplete: false,
        items
    }))
}

fn complete_import_from_stmt(session: &mut SessionInfo, file: SourceFileKey, stmt_import: &StmtImportFrom, offset: usize) -> Option<CompletionResponse> {
    let mut items = vec![];
    if let Some(module) = stmt_import.module.as_ref()
        && module.range.start().to_usize() < offset && module.range.end().to_usize() >= offset {
            let to_complete = typed_name(module, offset);
            let names = import_resolver::get_all_valid_names(session, file, Some(to_complete), S!(""), stmt_import.level, true);
            for (name, sym_type) in names {
                items.push(CompletionItem {
                    label: name.to_string(),
                    kind: Some(get_completion_item_kind(&sym_type)),
                    ..Default::default()
                });
            }
        }
    if let Some(alias) = stmt_import.names.iter().find(|alias| alias.name.range().start().to_usize() < offset && alias.name.range.end().to_usize() >= offset) {
        let to_complete = typed_name(&alias.name, offset);
        let names = import_resolver::get_all_valid_names(session, file, stmt_import.module.as_ref().map(|m| m.id.to_string()), to_complete, stmt_import.level, false);
        for (name, sym_type) in names {
            items.push(CompletionItem {
                label: name.to_string(),
                kind: Some(get_completion_item_kind(&sym_type)),
                ..Default::default()
            });
        }
    }
    Some(CompletionResponse::List(CompletionList {
        is_incomplete: false,
        items
    }))
}

/// Name typed up to the cursor, or the whole name if the cursor is not found in it.
fn typed_name(name: &Identifier, offset: usize) -> String {
    match AstUtils::index_in_name(name, TextSize::new(offset as u32)) {
        Some(index) => name.id[..index].to_string(),
        None => name.id.to_string(),
    }
}

fn complete_global_stmt(_session: &mut SessionInfo, _file: SourceFileKey, _stmt_global: &StmtGlobal, _offset: usize) -> Option<CompletionResponse> {
    None
}

fn complete_nonlocal_stmt(_session: &mut SessionInfo, _file: SourceFileKey, _stmt_nonlocal: &StmtNonlocal, _offset: usize) -> Option<CompletionResponse> {
    None
}

/* *********************************************************************
**************************** Expressions *******************************
********************************************************************* */

fn complete_expr(expr: &Expr, session: &mut SessionInfo, file: SourceFileKey, offset: usize, is_param: bool, expected_type: &[ExpectedType]) -> Option<CompletionResponse> {
    match expr {
        Expr::BoolOp(expr_bool_op) => compare_bool_op(session, file, expr_bool_op, offset, is_param, expected_type),
        Expr::Named(expr_named) => compare_named(session, file, expr_named, offset, is_param, expected_type),
        Expr::BinOp(expr_bin_op) => compare_bin_op(session, file, expr_bin_op, offset, is_param, expected_type),
        Expr::UnaryOp(expr_unary_op) => compare_unary_op(session, file, expr_unary_op, offset, is_param, expected_type),
        Expr::Lambda(expr_lambda) => compare_lambda(session, file, expr_lambda, offset, is_param, expected_type),
        Expr::If(expr_if) => complete_if_expr(session, file, expr_if, offset, is_param, expected_type),
        Expr::Dict(expr_dict) => complete_dict(session, file, expr_dict, offset, is_param, expected_type),
        Expr::Set(expr_set) => complete_set(session, file, expr_set, offset, is_param, expected_type),
        Expr::ListComp(expr_list_comp) => complete_list_comp(session, file, expr_list_comp, offset, is_param, expected_type),
        Expr::SetComp(_) => None,
        Expr::DictComp(_) => None,
        Expr::Generator(_) => None,
        Expr::Await(_) => None,
        Expr::Yield(expr_yield) => complete_yield(session, file, expr_yield, offset, is_param, expected_type),
        Expr::YieldFrom(_) => None,
        Expr::Compare(expr_compare) => complete_compare(session, file, expr_compare, offset, is_param, expected_type),
        Expr::Call(expr_call) => complete_call(session, file, expr_call, offset, is_param, expected_type),
        Expr::FString(_) => None,
        Expr::TString(_) => None,
        Expr::StringLiteral(expr_string_literal) => complete_string_literal(session, file, expr_string_literal, offset, is_param, expected_type),
        Expr::BytesLiteral(_) => None,
        Expr::NumberLiteral(_) => None,
        Expr::BooleanLiteral(_) => None,
        Expr::NoneLiteral(_) => None,
        Expr::EllipsisLiteral(_) => None,
        Expr::Attribute(expr_attribute) => complete_attribut(session, file, expr_attribute, offset, is_param, expected_type),
        Expr::Subscript(expr_subscript) => complete_subscript(session, file, expr_subscript, offset, is_param, expected_type),
        Expr::Starred(_) => None,
        Expr::Name(expr_name) => complete_name_expression(session, file, expr_name, offset, is_param, expected_type),
        Expr::List(expr_list) => complete_list(session, file, expr_list, offset, is_param, expected_type),
        Expr::Tuple(expr_tuple) => complete_tuple(session, file, expr_tuple, offset, is_param, expected_type),
        Expr::Slice(expr_slice) => complete_slice(session, file, expr_slice, offset, is_param, expected_type),
        Expr::IpyEscapeCommand(_) => None,
    }
}

fn compare_bool_op(session: &mut SessionInfo, file: SourceFileKey, expr_bool_op: &ruff_python_ast::ExprBoolOp, offset: usize, is_param: bool, expected_type: &[ExpectedType]) -> Option<CompletionResponse> {
    let value = expr_bool_op.values.iter().find(|value| offset > value.range().start().to_usize() && offset <= value.range().end().to_usize())?;
    complete_expr( value, session, file, offset, is_param, expected_type)
}

fn compare_named(session: &mut SessionInfo, file: SourceFileKey, expr_named: &ruff_python_ast::ExprNamed, offset: usize, is_param: bool, expected_type: &[ExpectedType]) -> Option<CompletionResponse> {
    if offset > expr_named.value.range().start().to_usize() && offset <= expr_named.value.range().end().to_usize() {
        return complete_expr( &expr_named.value, session, file, offset, is_param, expected_type);
    }
    None
}

fn compare_bin_op(session: &mut SessionInfo, file: SourceFileKey, expr_bin_op: &ruff_python_ast::ExprBinOp, offset: usize, is_param: bool, expected_type: &[ExpectedType]) -> Option<CompletionResponse> {
    if offset > expr_bin_op.left.range().start().to_usize() && offset <= expr_bin_op.left.range().end().to_usize() {
        return complete_expr( &expr_bin_op.left, session, file, offset, is_param, expected_type);
    }
    if offset > expr_bin_op.right.range().start().to_usize() && offset <= expr_bin_op.right.range().end().to_usize() {
        return complete_expr( &expr_bin_op.right, session, file, offset, is_param, expected_type);
    }
    None
}

fn compare_unary_op(session: &mut SessionInfo, file: SourceFileKey, expr_unary_op: &ruff_python_ast::ExprUnaryOp, offset: usize, is_param: bool, expected_type: &[ExpectedType]) -> Option<CompletionResponse> {
    if offset > expr_unary_op.operand.range().start().to_usize() && offset <= expr_unary_op.operand.range().end().to_usize() {
        return complete_expr( &expr_unary_op.operand, session, file, offset, is_param, expected_type);
    }
    None
}

fn compare_lambda(session: &mut SessionInfo, file: SourceFileKey, expr_lambda: &ruff_python_ast::ExprLambda, offset: usize, is_param: bool, expected_type: &[ExpectedType]) -> Option<CompletionResponse> {
    if offset > expr_lambda.body.range().start().to_usize() && offset <= expr_lambda.body.range().end().to_usize() {
        return complete_expr( &expr_lambda.body, session, file, offset, is_param, expected_type);
    }
    None
}

//Expr if, used in "a if b else c"
fn complete_if_expr(session: &mut SessionInfo, file: SourceFileKey, expr_if: &ExprIf, offset: usize, is_param: bool, expected_type: &[ExpectedType]) -> Option<CompletionResponse> {
    if offset > expr_if.test.range().start().to_usize() && offset <= expr_if.test.range().end().to_usize() {
        return complete_expr( &expr_if.test, session, file, offset, is_param, expected_type);
    }
    if offset > expr_if.body.range().start().to_usize() && offset <= expr_if.body.range().end().to_usize() {
        return complete_expr( &expr_if.body, session, file, offset, is_param, expected_type);
    }
    if offset > expr_if.orelse.range().start().to_usize() && offset <= expr_if.orelse.range().end().to_usize() {
        return complete_expr( &expr_if.orelse, session, file, offset, is_param, expected_type);
    }
    None
}

fn complete_dict(session: &mut SessionInfo, file: SourceFileKey, expr_dict: &ruff_python_ast::ExprDict, offset: usize, is_param: bool, expected_type: &[ExpectedType]) -> Option<CompletionResponse> {
    expr_dict.items.iter().find_map(|dict_item| {
        let dict_item_key = dict_item.key.as_ref()?;
        // For expected type INHERITS, we want to complete the model name for the key
        // and a simple field of type Many2one for the value
        if offset > dict_item_key.range().start().to_usize() && offset <= dict_item_key.range().end().to_usize() {
            let expected_type= expected_type.iter().map(|e| match e {
                ExpectedType::INHERITS => ExpectedType::MODEL_NAME,
                &ExpectedType::RECORD_VALUES(model) | &ExpectedType::RECORD_VALUES_LIST(model) => ExpectedType::MODEL_FIELD(model),
                _ => e.clone(),
            }).collect::<Vec<_>>();
            return Some(complete_expr( dict_item_key, session, file, offset, is_param, &expected_type));
        }
        if offset > dict_item.value.range().start().to_usize() && offset <= dict_item.value.range().end().to_usize() {
            // if expected type has model name, replace it with simple field
            // for _inherits completion
            let expected_type = expected_type.iter().filter_map(|e| match e {
                ExpectedType::INHERITS => Some(ExpectedType::SIMPLE_FIELD(Some(Sy!("Many2one")))),
                // The value of a field given by its name
                &ExpectedType::RECORD_VALUES(model) | &ExpectedType::RECORD_VALUES_LIST(model) => match dict_item_key {
                    Expr::StringLiteral(field_name) => Some(ExpectedType::SELECTION_VALUE(model, oyarn!("{}", field_name.value))),
                    _ => None,
                },
                _ => Some(e.clone()),
            }).collect::<Vec<_>>();
            return Some(complete_expr( &dict_item.value, session, file, offset, is_param, &expected_type));
        }
        None
    }).flatten()
}

fn complete_set(session: &mut SessionInfo, file: SourceFileKey, expr_set: &ruff_python_ast::ExprSet, offset: usize, is_param: bool, expected_type: &[ExpectedType]) -> Option<CompletionResponse> {
    let set_item = expr_set.elts.iter().find(|set_item| offset > set_item.range().start().to_usize() && offset <= set_item.range().end().to_usize())?;
    // A set expression here is just starting to write the inherits dict, or a dict of record values
    let expected_type= expected_type.iter().map(|e| match e {
        ExpectedType::INHERITS => ExpectedType::MODEL_NAME,
        &ExpectedType::RECORD_VALUES(model) | &ExpectedType::RECORD_VALUES_LIST(model) => ExpectedType::MODEL_FIELD(model),
        _ => e.clone(),
    }).collect::<Vec<_>>();
    complete_expr(set_item, session, file, offset, is_param, &expected_type)
}

fn complete_list_comp(session: &mut SessionInfo, file: SourceFileKey, expr_list_comp: &ruff_python_ast::ExprListComp, offset: usize, is_param: bool, expected_type: &[ExpectedType]) -> Option<CompletionResponse> {
    // Currently only the item of a list of ExpectedType::RECORD_VALUES_LIST is completed
    // TODO: Handle all list comp completions
    let expected_type = expected_type.iter().filter_map(|e| match e {
        &ExpectedType::RECORD_VALUES_LIST(model) => Some(ExpectedType::RECORD_VALUES(model)),
        _ => None,
    }).collect::<Vec<_>>();
    if expected_type.is_empty() || !(offset > expr_list_comp.elt.range().start().to_usize() && offset <= expr_list_comp.elt.range().end().to_usize()) {
        return None;
    }
    complete_expr(&expr_list_comp.elt, session, file, offset, is_param, &expected_type)
}

fn complete_yield(session: &mut SessionInfo, file: SourceFileKey, expr_yield: &ExprYield, offset: usize, is_param: bool, expected_type: &[ExpectedType]) -> Option<CompletionResponse> {
    if let Some(expr) = &expr_yield.value
        && offset > expr.range().start().to_usize() && offset <= expr.range().end().to_usize()
    {
        return complete_expr(expr, session, file, offset, is_param, expected_type);
    }
    None
}

fn complete_compare(session: &mut SessionInfo, file: SourceFileKey, expr_compare: &ruff_python_ast::ExprCompare, offset: usize, is_param: bool, expected_type: &[ExpectedType]) -> Option<CompletionResponse> {
    let (index, operand) = expr_compare.operands.iter().enumerate().find(|(_, operand)| {
        offset > operand.range().start().to_usize() && offset <= operand.range().end().to_usize()
    })?;
    // A value of the field it is compared to, e.g. `rec.state == '`, or values with `in`
    if matches!(operand, Expr::StringLiteral(_) | Expr::List(_) | Expr::Tuple(_) | Expr::Set(_))
        && let Some((field, attribute, _)) = python_utils::compared_attribute(expr_compare, index)
    {
        let value_types = selection_value_expected_types(session, file, &expr_compare.operands[field], attribute.attr.as_str(), is_param);
        if !value_types.is_empty() {
            return complete_expr(operand, session, file, offset, is_param, &value_types);
        }
    }
    complete_expr(operand, session, file, offset, is_param, expected_type)
}

/// Returns the expected types of a value of the field `field_name` the attribute `attribute`
/// reads, one per model it is read on, e.g. two for a record of either of two models.
fn selection_value_expected_types(
    session: &mut SessionInfo,
    file: SourceFileKey,
    attribute: &Expr,
    field_name: &str,
    is_param: bool,
) -> Vec<ExpectedType> {
    attribute_models(session, file, attribute, is_param)
        .into_iter()
        .map(|model| ExpectedType::SELECTION_VALUE(model, oyarn!("{}", field_name)))
        .collect()
}

/// Returns the models the attribute `attribute` is read on, evaluated where it is written,
/// e.g. the model of `rec` in `rec.state`, or both models for a record of either of two models.
fn attribute_models(
    session: &mut SessionInfo,
    file: SourceFileKey,
    attribute: &Expr,
    is_param: bool,
) -> Vec<ModelSymbolKey> {
    let scope = get_and_build_scope(session, file, attribute.range().start().to_u32(), is_param);
    let evaluations = Evaluation::eval_from_ast(
        session,
        attribute,
        scope,
        &attribute.range().start(),
        false,
        &mut vec![],
    )
    .0;
    features_utils::models_of_members(session, &evaluations)
}

fn complete_decorator_call(
    session: &mut SessionInfo,
    file: SourceFileKey,
    offset: usize,
    decorator: &Decorator,
    max_infer: &TextSize,
) -> Option<CompletionResponse> {
    let (decorator_base, decorator_args) = match &decorator.expression {
        Expr::Call(call_expr) => {
            (&call_expr.func, &call_expr.arguments)
        },
        _ => {return None;}
    };
    if decorator_args.args.is_empty(){
        return None; // All the decorators we handle have at least one arg for now
    }
    let scope = get_and_build_scope(session, file, offset as u32, false);
    let dec_evals = Evaluation::eval_from_ast(session, decorator_base, scope, max_infer, false, &mut vec![]).0;
    let mut followed_evals = vec![];
    for symbol in Evaluation::get_symbols(session, &dec_evals) {
        followed_evals.extend(
            SymbolTable::follow_ref(&symbol, session, None, true, false, None, None)
        );
    }
    for decorator_eval in followed_evals{
        let EvaluationSymbolPtr::WEAK(decorator_eval_sym_weak) = decorator_eval else {
            continue;
        };
        let Some(dec_sym) = decorator_eval_sym_weak.weak.upgrade(session.st()) else {
            continue;
        };
        let expected_types = match features_utils::classify_api_decorator(session, dec_sym) {
            Some(ApiDecorator::Onchange | ApiDecorator::Constrains) => {
                &[ExpectedType::SIMPLE_FIELD(None)]
            }
            Some(ApiDecorator::Depends) => &[ExpectedType::NESTED_FIELD(None)],
            None => continue,
        };
        // if dec_sym_tree == (vec![S!("odoo"), S!("api")], vec![S!("returns")]){
        //     // Todo
        // } else
        for arg in decorator_args.args.iter() {
            if offset > arg.range().start().to_usize() && offset <= arg.range().end().to_usize() {
                return complete_expr(arg, session, file, offset, false, expected_types);
            }
        }
    }
    None
}

fn complete_call(session: &mut SessionInfo, file: SourceFileKey, expr_call: &ruff_python_ast::ExprCall, offset: usize, is_param: bool, expected_type: &[ExpectedType]) -> Option<CompletionResponse> {
    if offset > expr_call.func.range().start().to_usize() && offset <= expr_call.func.range().end().to_usize() {
        return complete_expr( &expr_call.func, session, file, offset, is_param, expected_type);
    }
    let scope = get_and_build_scope(session, file, offset as u32, is_param);
    let from_module = session.st().find_module(file);
    let callable_evals = Evaluation::eval_from_ast(session, &expr_call.func, scope, &expr_call.func.range().start(), false, &mut vec![]).0;
    let callable_eval_sym_ptrs = Evaluation::get_symbols(session, &callable_evals).iter().flat_map(|symbol|
        SymbolTable::follow_ref(symbol, session, None, false, false, None, None)
    ).collect::<Vec<_>>();
    let (arg_index, value, keyword_name) = if let Some((index, arg)) = expr_call.arguments.args.iter().find_position(|arg|
        offset > arg.range().start().to_usize() && offset <= arg.range().end().to_usize())
    {
        (index, arg, None)
    } else {
        let (index, keyword) = expr_call.arguments.keywords.iter().find_position(|keyword|
            offset > keyword.range().start().to_usize() && offset <= keyword.range().end().to_usize())?;
        // `**kwargs` has no name, so it matches no parameter. Complete it without an expected type
        let Some(name) = keyword.arg.as_ref() else {
            return complete_expr(&keyword.value, session, file, offset, is_param, &[]);
        };
        (
            expr_call.arguments.args.len() + index,
            &keyword.value,
            Some(name.id.as_str()),
        )
    };
    // Collect the expected types from all the callables, e.g. an override and its base method
    let mut expected_type = vec![];
    // The expected types of the special arguments, once each: one per model the call is on, e.g.
    // two for a record of either of two models
    let mut special_expected_types = vec![];
    for callable_eval in callable_eval_sym_ptrs.iter() {
        let EvaluationSymbolPtr::WEAK(callable) = callable_eval else {
            continue;
        };
        let Some(callable_sym) = callable.weak.upgrade(session.st())  else {continue};
        if ![SymType::FUNCTION, SymType::CLASS].contains(&callable_sym.typ()){
            continue;
        }
        let param = features_utils::find_call_param(
            session,
            from_module,
            callable,
            callable_sym,
            expr_call,
            arg_index,
        );
        let model = features_utils::model_called_on(session, callable);
        if let Some(special_expected_type) =
            SpecialArg::classify_call_argument(session, callable_sym, param, keyword_name).and_then(
                |special_arg| {
                    expected_type_of(session, special_arg, model, callable_sym, expr_call, value, scope)
                },
            )
        {
            if !special_expected_types.contains(&special_expected_type) {
                special_expected_types.push(special_expected_type);
            }
            continue;
        }
        let Some(param) = param else {
            continue;
        };
        for evaluation in session.st()[param].evaluations.clone() {
            let symbol = evaluation
                .symbol
                .get_symbol_as_weak(session, None, &mut vec![], None);
            if let Some(SymbolKey::Class(class)) = symbol.weak.upgrade(session.st()) {
                expected_type.push(ExpectedType::CLASS(class));
            }
        }
    }
    let expected_type = if special_expected_types.is_empty() {
        expected_type
    } else {
        special_expected_types
    };
    complete_expr(value, session, file, offset, is_param, &expected_type)
}

/// Returns the expected type of a string in the special argument `special_arg` of `callable_sym`,
/// called on `model`. `arg_value` is the argument, and `scope` is where `expr_call` is.
fn expected_type_of(
    session: &mut SessionInfo,
    special_arg: SpecialArg,
    model: Option<ModelSymbolKey>,
    callable_sym: SymbolKey,
    expr_call: &ruff_python_ast::ExprCall,
    arg_value: &Expr,
    scope: SymbolKey,
) -> Option<ExpectedType> {
    match special_arg {
        SpecialArg::Domain => model.map(|model| ExpectedType::DOMAIN(model.into())),
        SpecialArg::Order => model.map(ExpectedType::ORDER),
        SpecialArg::Field(FieldParam::Comodel) => Some(ExpectedType::MODEL_NAME),
        // The related path must end on a field of the same type as the field class
        SpecialArg::Field(FieldParam::Related) => Some(ExpectedType::NESTED_FIELD(Some(
            session.st().name(callable_sym).clone(),
        ))),
        SpecialArg::Field(FieldParam::Depends) => Some(ExpectedType::NESTED_FIELD(None)),
        SpecialArg::Field(FieldParam::InverseField) => {
            features_utils::field_comodel_name(expr_call)
                .map(|comodel_name| ExpectedType::EXTERNAL_FIELD(Sy!(comodel_name.to_string())))
        }
        SpecialArg::Field(FieldParam::ModelMethod) => Some(ExpectedType::METHOD_NAME),
        SpecialArg::Field(FieldParam::SelectionDefault) => Some(ExpectedType::SELECTION_DEFAULT(
            selection::call_values(session, &expr_call.arguments, scope),
        )),
        // The name of a method, not the keys of a list: they are declared, not auto-completed
        SpecialArg::Field(FieldParam::SelectionValues | FieldParam::ReferenceSelection) => {
            arg_value
                .is_string_literal_expr()
                .then_some(ExpectedType::METHOD_NAME)
        }
        SpecialArg::RecordValuesList => model.map(ExpectedType::RECORD_VALUES_LIST),
        SpecialArg::RecordValues => model.map(ExpectedType::RECORD_VALUES),
        SpecialArg::XmlId(model) => Some(ExpectedType::XML_ID(model.map(OYarn::from))),
    }
}

fn complete_string_literal(session: &mut SessionInfo, file: SourceFileKey, expr_string_literal: &ruff_python_ast::ExprStringLiteral, offset: usize, _is_param: bool, expected_type: &[ExpectedType]) -> Option<CompletionResponse> {
    let mut items = vec![];
    let current_module = session.st().find_module(file);
    for expected_type in expected_type.iter() {
        match expected_type {
            ExpectedType::MODEL_NAME => {
                let prefix = expr_string_literal.value.to_str();
                let prefix_head = match prefix.rfind('.') {
                    Some(index) => &prefix[..=index],
                    None => "",
                };
                for (model_name, &model) in session.model_mgr().iter_models() {
                    if !session.model_mgr()[model].has_symbols(session.st()) {
                        continue;
                    }
                    if model_name.starts_with(prefix) && model_name != "_unknown" {
                        let label = model_name.clone();
                        let insert_text = model_name.strip_prefix(prefix_head).map(|s| s.to_string());
                        let mut label_details = None;
                        let mut sort_text = Some(format!("_{}", label.clone()));


                        if let Some(current_module) = current_module {
                            let model_class_definitions = session.model_mgr()[model].get_main_symbols(session, None);
                            let modules = model_class_definitions.flat_map(|model_key|
                                session.st().find_module(model_key));
                            let required_modules = modules.filter(|&module|
                                !ModuleSymbol::is_in_deps(session.st(), current_module, &session.st()[module].dir_name));
                            let dep_names: Vec<OYarn> = required_modules.map(|module| session.st()[module].dir_name.clone()).collect();
                            if !dep_names.is_empty() {
                                if !session.sync_odoo.config.ac_filter_model_names(){
                                    continue
                                }
                                label_details = Some(CompletionItemLabelDetails {
                                    detail: None,
                                    description: Some(S!(format!(
                                        "require {}",
                                        dep_names.join(", ")
                                    ))),
                                });
                                sort_text = Some(label.to_string());
                            };
                        }

                        items.push(CompletionItem {
                            label: label.to_string(),
                            insert_text,
                            kind: Some(lsp_types::CompletionItemKind::CLASS),
                            label_details,
                            sort_text,
                            ..Default::default()
                    });
                    }
                }
            },
            ExpectedType::DOMAIN(_) => {},
            ExpectedType::DOMAIN_OPERATOR => {
                for operator in ["!", "&", "|"].iter() {
                    items.push(CompletionItem {
                        label: operator.to_string(),
                        insert_text: None,
                        kind: Some(lsp_types::CompletionItemKind::CLASS),
                        label_details: None,
                        sort_text: None,
                        ..Default::default()
                    });
                }
            },
            ExpectedType::DOMAIN_LIST(_) => {},
            ExpectedType::DOMAIN_COMPARATOR => {
                const BASE_OPERATORS: &[(&str, &str)] = &[("=", "a"), ("!=", "b"), (">", "c"), (">=", "d"),
                    ("<", "e"), ("<=", "f"), ("=?", "g"),  ("like", "h"), ("=like", "i"), ("not like", "j"),
                    ("ilike", "k"), ("=ilike", "l"),  ("not ilike", "m"),  ("in", "n"),  ("not in", "o"),
                    ("child_of", "p"), ("parent_of", "q"), ("any", "r"), ("not any", "s")];
                const VERSIONED_OPERATORS: &[((u32, u32), &str, &str)] = &[
                    ((18, 2), "not =like", "i1"),
                    ((18, 2), "not =ilike", "l1"),
                    ((19, 3), "access", "t"),
                ];
                let extra =
                    VERSIONED_OPERATORS
                        .iter()
                        .filter_map(|&(version, operator, sort_text)| {
                            (session.sync_odoo.version >= version).then_some((operator, sort_text))
                        });
                for (operator, sort_text) in BASE_OPERATORS.iter().copied().chain(extra) {
                    items.push(CompletionItem {
                        label: operator.to_string(),
                        insert_text: None,
                        kind: Some(lsp_types::CompletionItemKind::CLASS),
                        label_details: None,
                        sort_text: Some(sort_text.to_string()),
                        ..Default::default()
                    });
                }
            },
            ExpectedType::DOMAIN_ACCESS_VALUE => {
                for access_value in ACCESS_OPERATOR_OPTIONS {
                    items.push(CompletionItem {
                        label: access_value.to_string(),
                        insert_text: None,
                        kind: Some(lsp_types::CompletionItemKind::TEXT),
                        label_details: None,
                        sort_text: None,
                        ..Default::default()
                    });
                }
            },
            ExpectedType::DOMAIN_FIELD(parent) => {
                add_nested_field_names(session, &mut items, current_module, expr_string_literal.value.to_str(), *parent, true, &None);
            },
            ExpectedType::SIMPLE_FIELD(_) | ExpectedType::NESTED_FIELD(_) | ExpectedType::METHOD_NAME => {
                let scope = get_and_build_scope(session, file, expr_string_literal.range().start().to_u32(), true);
                let Some(SymbolKey::Class(parent_class)) = session.st().get_in_parents(scope, &[SymType::CLASS], true) else {
                    continue;
                };
                if session.st()[parent_class]._model.is_none() {
                    continue;
                }
                match expected_type {
                    ExpectedType::SIMPLE_FIELD(maybe_field_type) => add_model_attributes(
                        session, &mut items, current_module, parent_class.into(), false, true, false, expr_string_literal.value.to_str(), maybe_field_type),
                    ExpectedType::METHOD_NAME =>  add_model_attributes(
                        session, &mut items, current_module, parent_class.into(), false, false, true, expr_string_literal.value.to_str(), &None),
                    ExpectedType::NESTED_FIELD(maybe_field_type) => add_nested_field_names(
                        session, &mut items, current_module, expr_string_literal.value.to_str(), parent_class.into(), false, maybe_field_type),
                    _ => unreachable!()
                }
            },
            ExpectedType::EXTERNAL_FIELD(model_name) => {
                let Some(model) = session.model_mgr().get_model_key(model_name) else {
                    break;
                };
                // Only python main symbols, because it is relation defining check
                // Needs deploying Odoo and checking
                let main_syms = session.model_mgr()[model].get_main_symbols(session, current_module).collect::<Vec<_>>();
                main_syms.iter().filter_map(|s| s.as_class_key()).for_each(|class_key| {
                    add_model_attributes(session, &mut items, current_module, class_key.into(), false, true, false, expr_string_literal.value.to_str(), &Some(Sy!("Many2one")))
                });
            },
            ExpectedType::XML_ID(model_filter) => {
                let value = expr_string_literal.value.to_str();
                let typed = AstUtils::index_in_string(expr_string_literal, TextSize::new(offset as u32)).map_or(value, |index| &value[..index]);
                // a `groups` value is a list, so only the segment before the cursor is completed
                let prefix = typed.rsplit(',').next().unwrap_or_default().trim_start().trim_start_matches('!');
                // unfiltered ids number in the hundreds of thousands, so the module is named first
                if model_filter.is_none() && !prefix.contains('.') {
                    for (module_key, in_deps) in SyncOdoo::get_visible_modules(session, file, |module| !module.xml_ids.is_empty() && module.dir_name.starts_with(prefix)) {
                        if !in_deps && !session.sync_odoo.config.ac_filter_model_names() {
                            continue;
                        }
                        let dir_name = session.st()[module_key].dir_name.clone();
                        let sort_prefix = if !in_deps { "~" } else if current_module == Some(module_key) { "_" } else { "" };
                        items.push(CompletionItem {
                            insert_text: Some(format!("{dir_name}.")),
                            sort_text: Some(format!("{sort_prefix}{dir_name}")),
                            kind: Some(lsp_types::CompletionItemKind::MODULE),
                            label_details: (!in_deps).then(|| CompletionItemLabelDetails {
                                detail: None,
                                description: Some(format!("require {dir_name}")),
                            }),
                            label: dir_name.to_string(),
                            ..Default::default()
                        });
                    }
                    continue;
                }
                let prefix_head = prefix.rfind('.').map_or("", |index| &prefix[..=index]);
                for (module_key, local_id, in_deps) in SyncOdoo::get_xml_ids_by_prefix(session, file, prefix, model_filter.as_ref()) {
                    if !in_deps && !session.sync_odoo.config.ac_filter_model_names() {
                        continue;
                    }
                    let dir_name = session.st()[module_key].dir_name.clone();
                    let label = format!("{}.{}", dir_name, local_id);
                    // current module first, then its dependencies, then the modules out of them
                    let sort_prefix = if !in_deps { "~" } else if current_module == Some(module_key) { "_" } else { "" };
                    items.push(CompletionItem {
                        insert_text: label.strip_prefix(prefix_head).map(str::to_string),
                        sort_text: Some(format!("{sort_prefix}{label}")),
                        kind: Some(lsp_types::CompletionItemKind::REFERENCE),
                        label_details: (!in_deps).then(|| CompletionItemLabelDetails {
                            detail: None,
                            description: Some(format!("require {dir_name}")),
                        }),
                        label,
                        ..Default::default()
                    });
                }
            },
            &ExpectedType::ORDER(model) => complete_order(
                session,
                model,
                expr_string_literal,
                offset,
                current_module,
                &mut items,
            ),
            &ExpectedType::MODEL_FIELD(model) => add_model_attributes(
                session, &mut items, current_module, model.into(), false, true, false, expr_string_literal.value.to_str(), &None),
            ExpectedType::CLASS(_) => {},
            ExpectedType::INHERITS => {},
            ExpectedType::RECORD_VALUES(_) | ExpectedType::RECORD_VALUES_LIST(_) => {},
            ExpectedType::SELECTION_VALUE(model, path) => {
                // The values known, even when they aren't all known
                if let Some(selection) = MergedSelection::from_field_path(session, *model, path, current_module) {
                    items.extend(selection.values.iter().map(selection_value_item));
                }
            }
            ExpectedType::SELECTION_DEFAULT(values) => {
                items.extend(values.iter().map(selection_value_item));
            }
        }
    }
    if expected_type.len() > 1 {
        items = items.into_iter().unique_by(|item| item.label.clone()).collect();
    }
    Some(CompletionResponse::List(CompletionList {
        is_incomplete: false,
        items
    }))
}

fn complete_attribut(session: &mut SessionInfo, file: SourceFileKey, attr: &ExprAttribute, offset: usize, is_param: bool, expected_type: &[ExpectedType]) -> Option<CompletionResponse> {
    let mut items = vec![];
    let start_expr = attr.range.start().to_u32();
    //TODO actually using start_expr instead of offset, because when we complete an attr, like "self.", the ast is invalid, preventing any rebuild
    //As symbols are not rebuilt, boundaries are not rights, and a "return self." at the end of a function/class body would be out of scope.
    //Temporary, by using the start of expr, we can hope that it is still in the right scope.
    let scope = get_and_build_scope(session, file, start_expr, is_param);
    if offset > attr.value.range().start().to_usize() && offset <= attr.value.range().end().to_usize() {
        return complete_expr( &attr.value, session, file, offset, is_param, expected_type);
    } else {
        let parent = Evaluation::eval_from_ast(session, &attr.value, scope, &attr.range().start(), false, &mut vec![]).0;

        let from_module = session.st().find_module(file);
        for parent_eval in parent.iter() {
            //TODO shouldn't we set and clean context here?
            let parent_sym_eval = parent_eval.symbol.get_symbol(session, None, &mut vec![], Some(scope));
            if !parent_sym_eval.is_expired_if_weak(session.st()) {
                let parent_sym_types = SymbolTable::follow_ref(&parent_sym_eval, session, None, false, false, None, None);
                for parent_sym_type in parent_sym_types.iter() {
                    let Some(parent_sym) = parent_sym_type.upgrade_weak(session.st()) else {continue};
                    add_model_attributes(session, &mut items, from_module, parent_sym, parent_sym_eval.get_weak().is_super, false, false, attr.attr.id.as_str(), &None)
                }
            }
        }
    }
    Some(CompletionResponse::List(CompletionList {
        is_incomplete: false,
        items
    }))
}

fn complete_subscript(session: &mut SessionInfo, file: SourceFileKey, expr_subscript: &ExprSubscript, offset: usize, is_param: bool, _expected_type: &[ExpectedType]) -> Option<CompletionResponse> {
    let scope = get_and_build_scope(session, file, offset as u32, is_param);
    let subscripted = Evaluation::eval_from_ast(session, &expr_subscript.value, scope, &expr_subscript.value.range().start(), false, &mut vec![]).0;
    for eval in subscripted.iter() {
        let eval_symbol = eval.symbol.get_symbol(session, None, &mut vec![], Some(scope));
        if !eval_symbol.is_expired_if_weak(session.st()) {
            let symbol_types = SymbolTable::follow_ref(&eval_symbol, session, None, false, false, None, None);
            for symbol_type in symbol_types.iter() {
                if let Some(symbol_type) = symbol_type.upgrade_weak(session.st()) {
                    let get_item = session.st().get_symbol(symbol_type, (&[], &["__getitem__"]), u32::MAX);
                    if let Some(&get_item) = get_item.last() {
                        let evaluations = session.st().evaluations(get_item).unwrap();
                        if evaluations.len() == 1 {
                            let get_item_eval = evaluations.first().unwrap();
                            if get_item_eval.symbol.get_symbol_hook.as_ref().map(|hook| hook.name == HookName::EvalEnvGetItem).unwrap_or_default() {
                                return complete_expr(&expr_subscript.slice, session, file, offset, is_param, &[ExpectedType::MODEL_NAME]);
                            }
                        }
                    }
                }
            }
        }
    }
    complete_expr(&expr_subscript.slice, session, file, offset, false, &[])
}

fn complete_name_expression(session: &mut SessionInfo, file: SourceFileKey, expr_name: &ExprName, offset: usize, is_param: bool, _expected_type: &[ExpectedType]) -> Option<CompletionResponse> {
    if expr_name.range.end().to_usize() == offset {
        complete_name(session, file, offset, is_param, &expr_name.id)
    } else {
        None
    }
}

fn complete_name(session: &mut SessionInfo, file: SourceFileKey, offset: usize, is_param: bool, name: &str) -> Option<CompletionResponse> {
    let scope = get_and_build_scope(session, file, offset as u32, is_param);
    let symbols = session.st().get_all_inferred_names(scope, name, offset as u32);
    Some(CompletionResponse::List(CompletionList {
        is_incomplete: false,
        items: symbols.into_iter().map(|(symbol_name, symbols)| {
            build_completion_item_from_symbols(session, symbols, &symbol_name, Context::default())
        }).collect::<Vec<_>>(),
    }))
}

fn complete_list(session: &mut SessionInfo, file: SourceFileKey, expr_list: &ruff_python_ast::ExprList, offset: usize, is_param: bool, expected_type: &[ExpectedType]) -> Option<CompletionResponse> {
    complete_list_or_tuple(session, file, &expr_list.elts, offset, is_param, expected_type)
}

pub fn complete_tuple(session: &mut SessionInfo, file: SourceFileKey, expr_tuple: &ruff_python_ast::ExprTuple, offset: usize, is_param: bool, expected_type: &[ExpectedType]) -> Option<CompletionResponse> {
    complete_list_or_tuple(session, file, &expr_tuple.elts, offset, is_param, expected_type)
}

fn complete_list_or_tuple(session: &mut SessionInfo, file: SourceFileKey, list_or_tuple_elts: &[Expr], offset: usize, is_param: bool, expected_types: &[ExpectedType]) -> Option<CompletionResponse> {
    // An empty leaf of a domain: the snippet of a whole leaf
    if list_or_tuple_elts.is_empty()
        && expected_types.iter().any(|expected_type| matches!(expected_type, ExpectedType::DOMAIN_LIST(_)))
        && let Some(completion) = session.sync_odoo.capabilities.text_document.as_ref()
            .and_then(|capability_text_doc| capability_text_doc.completion.as_ref())
            .and_then(|completion| completion.completion_item.as_ref())
        && completion.snippet_support.unwrap_or(false)
    {
        return Some(CompletionResponse::List(CompletionList {
            is_incomplete: false,
            items: vec![CompletionItem {
                label: "(field, comparator, value)".to_string(),
                kind: Some(lsp_types::CompletionItemKind::CLASS),
                insert_text: Some("$1, ${2|\"=\",\"!=\",\">\",\">=\",\"<\",\"<=\",\"=?\",\"like\",\"=like\",\"not like\",\"ilike\",\"=ilike\",\"not ilike\",\"in\",\"not in\",\"child_of\",\"parent_of\",\"any\",\"not any\"|}, $3".to_string()),
                insert_text_format: Some(lsp_types::InsertTextFormat::SNIPPET),
                ..Default::default()
            }]
        }))
    }
    let (index, item) = list_or_tuple_elts.iter().enumerate().find(|(_, expr)| offset > expr.range().start().to_usize() && offset <= expr.range().end().to_usize())?;
    // The expected types of the item, from those of the list or tuple
    let item_types = expected_types.iter().flat_map(|expected_type| match expected_type {
        // An operator or a leaf of the domain
        &ExpectedType::DOMAIN(parent) => match item {
            Expr::StringLiteral(_) => vec![ExpectedType::DOMAIN_OPERATOR],
            Expr::Tuple(_) | Expr::List(_) => vec![ExpectedType::DOMAIN_LIST(parent)],
            _ => vec![],
        },
        // The field, the comparator or the value of the leaf
        &ExpectedType::DOMAIN_LIST(parent) => match index {
            0 => vec![ExpectedType::DOMAIN_FIELD(parent)],
            1 => vec![ExpectedType::DOMAIN_COMPARATOR],
            2 => domain_value_type(session, parent, list_or_tuple_elts).into_iter().collect(),
            _ => vec![],
        },
        //In case of Model_name, transfer this expected type to items. It is used in _inherit = [""] for example, but can maybe be wrong elsewhere?
        ExpectedType::MODEL_NAME => vec![ExpectedType::MODEL_NAME],
        ExpectedType::NESTED_FIELD(_) if item.is_string_literal_expr() => vec![expected_type.clone()],
        // Each item is a value, e.g. with `in`
        ExpectedType::SELECTION_VALUE(..) => vec![expected_type.clone()],
        // Each item is a dict of values
        &ExpectedType::RECORD_VALUES_LIST(model) => vec![ExpectedType::RECORD_VALUES(model)],
        _ => vec![],
    }).collect::<Vec<_>>();
    complete_expr(item, session, file, offset, is_param, &item_types)
}

/// Returns the expected type of the value of the domain leaf `(path, operator, value)` on `model`.
fn domain_value_type(
    session: &SessionInfo,
    model: SymbolKey,
    leaf: &[Expr],
) -> Option<ExpectedType> {
    match leaf.get(1)?.as_string_literal_expr()?.value.to_str() {
        "access" if session.sync_odoo.version >= (19, 3) => Some(ExpectedType::DOMAIN_ACCESS_VALUE),
        operator if selection::EQUALITY_OPERATORS.contains(&operator) => {
            let path = leaf.first()?.as_string_literal_expr()?;
            Some(ExpectedType::SELECTION_VALUE(
                model.as_model_symbol_key()?,
                oyarn!("{}", path.value),
            ))
        }
        _ => None,
    }
}

/// Returns the completion item of a Selection value: its key, with its label.
fn selection_value_item(SelectionValue(key, label, _): &SelectionValue) -> CompletionItem {
    CompletionItem {
        label: key.to_string(),
        kind: Some(lsp_types::CompletionItemKind::ENUM_MEMBER),
        label_details: Some(CompletionItemLabelDetails {
            detail: None,
            description: Some(label.to_string()),
        }),
        ..Default::default()
    }
}

fn complete_slice(session: &mut SessionInfo, file: SourceFileKey, expr_slice: &ExprSlice, offset: usize, is_param: bool, expected_type: &[ExpectedType]) -> Option<CompletionResponse> {
    // And incomplete subscript is always a slice, so self.env["ffff is a slice with ffff as lower
    if let Some(expr) = expr_slice.lower.as_ref()
        && offset > expr.range().start().to_usize()
        && offset <= expr.range().end().to_usize()
    {
        return complete_expr(expr, session, file, offset, is_param, expected_type);
    }
    if let Some(expr) = expr_slice.upper.as_ref().or(expr_slice.step.as_ref())
        && offset > expr.range().start().to_usize()
        && offset <= expr.range().end().to_usize()
    {
        return complete_expr(expr, session, file, offset, is_param, &[]);
    }
    None
}
/* *********************************************************************
**************************** Common utils ******************************
********************************************************************** */

fn add_nested_field_names(
    session: &mut SessionInfo,
    items: &mut Vec<CompletionItem>,
    from_module: Option<ModuleKey>,
    field_prefix: &str,
    parent: SymbolKey,
    add_date_completions: bool,
    specific_field_type: &Option<OYarn>,
){
    let split_expr: Vec<_> = field_prefix.split(".").collect();
    let mut deep_field_walker = DeepFieldEvalWalker::new(parent, from_module);
    let mut date_mode = false;
    for (index, &name) in split_expr.iter().enumerate() {
        if add_date_completions && date_mode {
            if index != split_expr.len() - 1 {
                break;
            }
            for value in ["year_number", "quarter_number", "month_number", "iso_week_number", "day_of_week", "day_of_month", "day_of_year", "hour_number", "minute_number", "second_number"] {
                if value.starts_with(name) {
                    items.push(CompletionItem {
                        label: value.to_string(),
                        insert_text: None,
                        kind: Some(lsp_types::CompletionItemKind::VARIABLE),
                        label_details: None,
                        sort_text: None,
                        ..Default::default()
                    });
                }
            }
            date_mode = false;
            continue;
        }
        let Some(base_symbol) = deep_field_walker.get_model_symbol(session) else {
            break;
        };
        if index == split_expr.len() - 1 {
            let all_symbols = SymbolTable::all_members(
                base_symbol,
                session,
                true,
                true,
                false,
                from_module,
                false,
            );
            for (symbol_name, symbols) in all_symbols {
                if symbol_name.starts_with(name) {
                    let mut found_one = false;
                    // Remove duplicates, except those of different type, where it show a user that a field and a function have a name collision.
                    for final_sym in symbols.into_iter().unique_by(|&sym| sym.typ()) {
                        if specific_field_type.is_none() || SymbolTable::is_specific_field(session, final_sym, &["Many2one", "One2many", "Many2many", specific_field_type.as_ref().unwrap().as_str()]){
                            items.push(build_completion_item_from_symbols(session, vec![final_sym], &symbol_name, Context::default()));
                            found_one = true;
                        }
                    }
                    if found_one {
                        continue;
                    }
                }
            }
        } else {
            let field_symbols = deep_field_walker.get_model_fields(session, base_symbol, name);
            if !add_date_completions {
                continue;
            }
            for symbol in field_symbols {
                match symbol {
                    SymbolKey::Variable(_) => {
                        if SymbolTable::is_specific_field(session, symbol, &["Date", "Datetime"]) {
                            date_mode = true;
                        }
                    }
                    SymbolKey::XmlRecord(key) => {
                        let Some(ttype) =
                            session.st()[key].get_field_text(XmlFieldName::Type, session.st())
                        else {
                            continue;
                        };
                        if ["date", "datetime"].contains(&ttype.as_str()) {
                            date_mode = true;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

fn add_model_attributes(
    session: &mut SessionInfo,
    items: &mut Vec<CompletionItem>,
    from_module: Option<ModuleKey>,
    parent_sym: SymbolKey, // always ClassKey?
    is_super: bool,
    only_fields: bool,
    only_methods: bool,
    attribute_name: &str,
    specific_field_type: &Option<OYarn>,
){
    let all_symbols = SymbolTable::all_members(
        parent_sym,
        session,
        true,
        only_fields,
        only_methods,
        from_module,
        is_super,
    );
    for (symbol_name, symbols) in all_symbols {
        //we could use symbol_name to remove duplicated names, but it would hide functions vs variables
        let Some(final_sym) = symbols.first() else {
            continue;
        };
        if let Some(field_type) = specific_field_type
            && !SymbolTable::is_specific_field(session, *final_sym, &[field_type.as_str()])
        {
            continue;
        }
        if symbol_name.starts_with(attribute_name) {
            let context_of_symbol = Context::from_iter([(ContextKey::BaseAttr, ContextValue::SYMBOL(parent_sym.into()))]);
            items.push(build_completion_item_from_symbols(session, vec![*final_sym], &symbol_name, context_of_symbol));
        }
    }
}

/// Builds a completion item from a list of symbols that represent the same name
/// We get multiple symbols for the same name due to definitions from different execution graphs (if/else, try/else, ...)
fn build_completion_item_from_symbols(session: &mut SessionInfo, symbols: Vec<SymbolKey>, symbol_name: &str, context_of_symbol: Context) -> CompletionItem {
    if symbols.is_empty() {
        return CompletionItem::default();
    }
    //TODO use dependency to show it? or to filter depending of configuration
    let sym_evals = symbols
        .iter()
        .flat_map(|&symbol| {
            let r#type = symbol.typ();
            let evaluations = SymbolTable::follow_ref(
                &EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak::new(symbol, None, false)),
                session,
                None,
                false,
                false,
                None,
                None,
            );
            evaluations.into_iter().map(move |eval| (eval, r#type))
        })
        .collect::<Vec<_>>();
    let type_details = sym_evals
        .into_iter()
        .map(|(eval, symbol_type)| {
            features_utils::get_inferred_types(session, &eval, Some(&context_of_symbol), symbol_type)
        })
        .unique()
        .collect::<Vec<_>>();
    let label_details_description = match &type_details[..] {
        [] => None,
        [one] => Some(match one {
            TypeInfo::CALLABLE(c) => c.return_types.clone(),
            TypeInfo::VALUE(v) => v.clone(),
        }),
        _ => Some(format!("{} types", type_details.len())),
    };

    CompletionItem {
        label: symbol_name.to_string(),
        label_details: Some(CompletionItemLabelDetails {
            detail: None,
            description: label_details_description,
        }),
        detail: Some(type_details.iter().map(|detail| detail.to_string()).join(" | ").to_string()),
        kind: Some(get_completion_item_kind(&symbols[0].typ())),
        sort_text: Some(get_sort_text_for_symbol(session.st(), symbols[0])),
        documentation: Some(
            lsp_types::Documentation::MarkupContent(MarkupContent {
                kind: lsp_types::MarkupKind::Markdown,
                value: features_utils::build_markdown_description(session, None, None, &symbols.iter().map(|&symbol|
                    Evaluation {
                        symbol: EvaluationSymbol::new_with_symbol(symbol.into(), None,
                            context_of_symbol.clone(),
                            None),
                        value: None,
                        range: None
                    }).collect::<Vec<_>>(),
                    &None, None)
            })),
        ..Default::default()
    }
}

fn get_sort_text_for_symbol(symbol_table: &SymbolTable, sym: SymbolKey/*, cl: Option<Rc<RefCell<Symbol>>>, cl_to_complete: Option<Rc<RefCell<Symbol>>>*/) -> String {
    // return the text used for sorting the result for "symbol". cl is the class owner of symbol, and cl_to_complete the class
    // of the symbol to complete
    // ~ is used as last char of ascii table and } before last one
    let base_dist = 0;
    /*if cl_to_complete.is_some() {
        base_dist = cl_to_complete.as_ref().unwrap().borrow().get_base_distance(&sym.borrow().name().clone(),0);
        if base_dist == -1 {
            base_dist = 0;
        }
    }
    let cl_name = match cl {
        Some(x) => x.borrow().name().clone(),
        None => S!("")
    };*/
    //TODO use cl and cl_to_complete
    let name = symbol_table.repr(sym);
    let mut text = "}".repeat(base_dist as usize)/* + cl_name.as_str()*/ + &name;
    if name.starts_with("_") {
        text = "~".to_string() + text.as_str();
    }
    if name.starts_with("__") {
        text = "~".to_string() + text.as_str();
    }
    text
}

fn get_completion_item_kind(typ: &SymType) -> CompletionItemKind {
    match typ {
        SymType::ROOT => CompletionItemKind::TEXT,
        SymType::DISK_DIR => CompletionItemKind::FOLDER,
        SymType::NAMESPACE => CompletionItemKind::FOLDER,
        SymType::PACKAGE(_) => CompletionItemKind::MODULE,
        SymType::FILE => CompletionItemKind::FILE,
        SymType::COMPILED => CompletionItemKind::FILE,
        SymType::VARIABLE => CompletionItemKind::VARIABLE,
        SymType::CLASS => CompletionItemKind::CLASS,
        SymType::FUNCTION => CompletionItemKind::FUNCTION,
        SymType::XML_FILE => CompletionItemKind::FILE,
        SymType::CSV_FILE => CompletionItemKind::FILE,
        SymType::XML_RECORD => CompletionItemKind::CONSTANT,
        SymType::XML_FIELD => CompletionItemKind::CONSTANT,
        SymType::XML_MENUITEM => CompletionItemKind::CONSTANT,
        SymType::XML_TEMPLATE => CompletionItemKind::CONSTANT,
        SymType::XML_ASSET => CompletionItemKind::CONSTANT,
        SymType::XML_DELETE => CompletionItemKind::CONSTANT,
        SymType::JS_FILE => CompletionItemKind::FILE,
    }
}

/// Adds to `items` the completions of the order item under the cursor, on `model`, e.g. in
/// `_order = "name desc nulls last, partner_id.id"`. Offers the fields for the first word, `id`
/// after a many2one and a `.`, and `asc`, `desc`, `nulls first` and `nulls last` after the field.
fn complete_order(
    session: &mut SessionInfo,
    model: ModelSymbolKey,
    order_string: &ruff_python_ast::ExprStringLiteral,
    offset: usize,
    current_module: Option<ModuleKey>,
    items: &mut Vec<CompletionItem>,
) {
    let order = order_string.value.to_str();
    let Some(cursor) = AstUtils::index_in_string(order_string, TextSize::new(offset as u32)) else {
        return;
    };
    let Some(item) = OrderItem::split_order(order).find(|item| item.contains_cursor(cursor)) else {
        return;
    };
    let before_cursor = &order[item.start..cursor];
    let (previous, current_word) = before_cursor
        .rsplit_once(char::is_whitespace)
        .unwrap_or(("", before_cursor));
    let previous_words: Vec<&str> = previous.split_whitespace().collect();
    match previous_words.split_first() {
        None => match current_word.split_once('.') {
            Some((field, property_prefix)) => add_order_property(
                session,
                items,
                current_module,
                model,
                field,
                property_prefix,
            ),
            None => add_model_attributes(
                session,
                items,
                current_module,
                model.into(),
                false,
                true,
                false,
                current_word,
                &None,
            ),
        },
        Some((_field, keywords)) => {
            let next: Vec<&str> = OrderItem::next_keywords(keywords)
                .iter()
                .flat_map(|&keyword| {
                    if keyword == "nulls" {
                        vec!["nulls first", "nulls last"]
                    } else {
                        vec![keyword]
                    }
                })
                .collect();
            add_order_keywords(items, &next, current_word);
        }
    }
}

/// Offers `id`, the only property the validator accepts on a many2one.
fn add_order_property(
    session: &mut SessionInfo,
    items: &mut Vec<CompletionItem>,
    current_module: Option<ModuleKey>,
    model: ModelSymbolKey,
    field: &str,
    property_prefix: &str,
) {
    if !"id".starts_with(property_prefix) {
        return;
    }
    let mut walker = DeepFieldEvalWalker::new(model.into(), current_module);
    let _ = walker.get_model_fields(session, model.into(), field);
    if !walker.last_field_is_many2one(session) {
        return;
    }
    let Some(comodel) = walker.get_model_symbol(session) else {
        return;
    };
    if let Some(&id) = walker.get_model_fields(session, comodel, "id").first() {
        let context =
            Context::from_iter([(ContextKey::BaseAttr, ContextValue::SYMBOL(comodel.into()))]);
        items.push(build_completion_item_from_symbols(
            session,
            vec![id],
            "id",
            context,
        ));
    }
}

fn add_order_keywords(items: &mut Vec<CompletionItem>, keywords: &[&str], current_word: &str) {
    let current_word = current_word.to_ascii_lowercase();
    items.extend(
        keywords
            .iter()
            .filter(|keyword| keyword.starts_with(&current_word))
            .map(|keyword| CompletionItem {
                label: keyword.to_string(),
                kind: Some(lsp_types::CompletionItemKind::KEYWORD),
                ..Default::default()
            }),
    );
}

fn get_and_build_scope(
    session: &mut SessionInfo,
    file: impl Into<SymbolKey>,
    offset: u32,
    is_param: bool,
) -> SymbolKey {
    let scope = session.st().get_scope_symbol(file, offset, is_param);
    AstUtils::build_scope(session, scope);
    scope
}
