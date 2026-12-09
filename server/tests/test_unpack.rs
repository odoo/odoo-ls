use std::env;

use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer as _;

mod setup;
mod test_utils;


#[test]
fn test_unpack() {
    let (mut odoo, config) = setup::setup::setup_server(false);
    let mut session = setup::setup::create_init_session(&mut odoo, config);
    let path = env::current_dir().unwrap().join("tests/data/python/expressions/for_loop_unpack.py").sanitize();
    setup::setup::prepare_custom_entry_point(&mut session, path.as_str());
    assert!(session.sync_odoo.entry_point_mgr.borrow().custom_entry_points.len() == 1);
    let st = &session.sync_odoo.symbol_table;

    let int_type = session.sync_odoo.get_symbol("", (&["builtins"], &["int"]), u32::MAX)[0];
    let str_type = session.sync_odoo.get_symbol("", (&["builtins"], &["str"]), u32::MAX)[0];
    let x = session.sync_odoo.get_symbol(path.as_str(), (&[], &["x"]), u32::MAX);
    assert!(x.len() == 1);
    let x = x[0];
    assert!(st.name(x) == "x");
    assert!(st.evaluations(x).as_ref().unwrap().len() == 2);
    let eval = st.evaluations(x).as_ref().unwrap()[0].symbol.get_symbol_ptr().upgrade_weak(&session.sync_odoo.symbol_table);
    assert!(eval.is_some());
    let eval = eval.unwrap();
    assert!(eval == int_type);


    let x = session.sync_odoo.get_symbol(path.as_str(), (&[], &["x1"]), u32::MAX);
    assert!(x.len() == 1);
    let x = x[0];
    assert!(st.name(x) == "x1");
    assert!(st.evaluations(x).as_ref().unwrap().len() == 2);
    let eval = st.evaluations(x).as_ref().unwrap()[0].symbol.get_symbol_ptr().upgrade_weak(&session.sync_odoo.symbol_table);
    assert!(eval.is_some());
    let eval = eval.unwrap();
    assert!(eval == int_type);
    let eval_str = st.evaluations(x).as_ref().unwrap()[1].symbol.get_symbol_ptr().upgrade_weak(&session.sync_odoo.symbol_table);
    assert!(eval_str.is_some());
    let eval_str = eval_str.unwrap();
    assert!(eval_str == str_type);


    let x = session.sync_odoo.get_symbol(path.as_str(), (&[], &["x2"]), u32::MAX);
    assert!(x.len() == 1);
    let x = x[0];
    assert!(st.name(x) == "x2");
    assert!(st.evaluations(x).as_ref().unwrap().len() == 2);
    let eval = st.evaluations(x).as_ref().unwrap()[0].symbol.get_symbol_ptr().upgrade_weak(&session.sync_odoo.symbol_table);
    assert!(eval.is_some());
    let eval = eval.unwrap();
    assert!(eval == int_type);
    let y = session.sync_odoo.get_symbol(path.as_str(), (&[], &["y2"]), u32::MAX);
    assert!(y.len() == 1);
    let y = y[0];
    assert!(st.name(y) == "y2");
    assert!(st.evaluations(y).as_ref().unwrap().len() == 2);
    let eval = st.evaluations(y).as_ref().unwrap()[0].symbol.get_symbol_ptr().upgrade_weak(&session.sync_odoo.symbol_table);
    assert!(eval.is_some());
    let eval = eval.unwrap();
    assert!(eval == int_type);


    let x = session.sync_odoo.get_symbol(path.as_str(), (&[], &["x3"]), u32::MAX);
    assert!(x.len() == 1);
    let x = x[0];
    assert!(st.name(x) == "x3");
    assert!(st.evaluations(x).as_ref().unwrap().len() == 2);
    let eval = st.evaluations(x).as_ref().unwrap()[0].symbol.get_symbol_ptr().upgrade_weak(&session.sync_odoo.symbol_table);
    assert!(eval.is_some());
    let eval = eval.unwrap();
    assert!(eval == int_type);
    let y = session.sync_odoo.get_symbol(path.as_str(), (&[], &["y3"]), u32::MAX);
    assert!(y.len() == 1);
    let y = y[0];
    assert!(st.name(y) == "y3");
    assert!(st.evaluations(y).as_ref().unwrap().len() == 2);
    let eval = st.evaluations(y).as_ref().unwrap()[0].symbol.get_symbol_ptr().upgrade_weak(&session.sync_odoo.symbol_table);
    assert!(eval.is_some());
    let eval = eval.unwrap();
    assert!(eval == int_type);

    let x = session.sync_odoo.get_symbol(path.as_str(), (&[], &["x4"]), u32::MAX);
    assert!(x.len() == 1);
    let x = x[0];
    assert!(st.name(x) == "x4");
    assert!(st.evaluations(x).as_ref().unwrap().len() == 1);
    let eval = st.evaluations(x).as_ref().unwrap()[0].symbol.get_symbol_ptr().upgrade_weak(&session.sync_odoo.symbol_table);
    assert!(eval.is_some());
    let eval = eval.unwrap();
    assert!(eval == int_type);

    let x = session.sync_odoo.get_symbol(path.as_str(), (&[], &["x5"]), u32::MAX);
    assert!(x.len() == 1);
    let x = x[0];
    assert!(st.name(x) == "x5");
    assert!(st.evaluations(x).as_ref().unwrap().len() == 2);
    let eval = st.evaluations(x).as_ref().unwrap()[0].symbol.get_symbol_ptr().upgrade_weak(&session.sync_odoo.symbol_table);
    assert!(eval.is_some());
    let eval = eval.unwrap();
    assert!(eval == int_type);
    let eval = st.evaluations(x).as_ref().unwrap()[1].symbol.get_symbol_ptr().upgrade_weak(&session.sync_odoo.symbol_table);
    assert!(eval.is_some());
    let eval = eval.unwrap();
    assert!(eval == str_type);

}

fn type_names(session: &mut SessionInfo, path: &str, name: &str) -> Vec<String> {
    let symbols = session.sync_odoo.get_symbol(path, (&[], &[name]), u32::MAX);
    assert_eq!(symbols.len(), 1, "{name} should be declared once");
    test_utils::resolve_symbol_types(session, symbols[0])
        .into_iter()
        .map(|key| session.st().name(key).to_string())
        .collect()
}

#[test]
fn test_for_unpack_types_by_position() {
    let (mut odoo, config) = setup::setup::setup_server(false);
    let mut session = setup::setup::create_init_session(&mut odoo, config);
    let path = env::current_dir().unwrap().join("tests/data/python/expressions/for_loop_unpack.py").sanitize();
    setup::setup::prepare_custom_entry_point(&mut session, path.as_str());

    assert_eq!(type_names(&mut session, &path, "x6"), ["int", "str"]);
    assert_eq!(type_names(&mut session, &path, "y6"), ["int", "str"]);
}

#[test]
fn test_for_unpack_first_element_mismatch() {
    let (mut odoo, config) = setup::setup::setup_server(false);
    let mut session = setup::setup::create_init_session(&mut odoo, config);
    let path = env::current_dir().unwrap().join("tests/data/python/expressions/for_loop_unpack.py").sanitize();
    setup::setup::prepare_custom_entry_point(&mut session, path.as_str());

    assert_eq!(type_names(&mut session, &path, "x7"), ["str"]);
    assert_eq!(type_names(&mut session, &path, "y7"), ["str"]);
}

#[test]
fn test_for_unpack_non_literal_element() {
    let (mut odoo, config) = setup::setup::setup_server(false);
    let mut session = setup::setup::create_init_session(&mut odoo, config);
    let path = env::current_dir().unwrap().join("tests/data/python/expressions/for_loop_unpack.py").sanitize();
    setup::setup::prepare_custom_entry_point(&mut session, path.as_str());

    assert_eq!(type_names(&mut session, &path, "x8"), ["str"]);
    assert_eq!(type_names(&mut session, &path, "y8"), ["str"]);
}

#[test]
fn test_for_unpack_longer_element_no_panic() {
    let (mut odoo, config) = setup::setup::setup_server(false);
    let mut session = setup::setup::create_init_session(&mut odoo, config);
    let path = env::current_dir().unwrap().join("tests/data/python/expressions/for_loop_unpack_longer_element.py").sanitize();
    setup::setup::prepare_custom_entry_point(&mut session, path.as_str());

    assert_eq!(type_names(&mut session, &path, "x"), ["int"]);
}
