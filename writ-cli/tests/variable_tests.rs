//! Every variable has a value of its own, and its name ends with its block.

mod common;

use common::run;
use writ_runtime::Value;

#[track_caller]
fn gives(expected: i64, body: &str) {
    let source = format!("pub fn main() -> int {{ {body} }}");
    let source: &'static str = Box::leak(source.into_boxed_str());
    assert_eq!(run(&[source], "main"), Value::Int(expected), "{body}");
}

#[test]
fn a_new_variable_does_not_share_the_old_one() {
    gives(1, "let a = 1; let mut b = a; b = 5; a");
    gives(1, "let mut a = 1; let b = a; a = 5; b");
    gives(1, "let mut a = 1; match a { x => { a = 5; x } }");
}

#[test]
fn a_loop_leaves_its_bounds_alone() {
    gives(0, "let mut from = 0; for i in from..5 {} from");
    gives(0, "let from = 0; for i in from..5 {} from");
    gives(
        3,
        "let mut to = 3; let mut n = 0; for i in 0..to { to = 9; n += 1; } n",
    );
}

#[test]
fn a_name_ends_with_its_block() {
    gives(1, "let a = 1; if true { let a = 2; } a");
    gives(1, "let a = 1; { let a = 2; } a");
    gives(1, "let a = 1; for a in 5..7 { let a = 3; } a");
    gives(
        1,
        "let a = 1; let mut go = true; while go { let a = 2; go = false; } a",
    );
    gives(3, "let a = 1; let b = { let a = 2; a }; a + b");
}

#[test]
fn continue_goes_on_with_the_next_element() {
    gives(
        8,
        "let mut n = 0; for i in 0..5 { if i == 2 { continue; } n += i; } n",
    );
    gives(
        4,
        "let mut n = 0; for i in [1, 2, 3] { if i == 2 { continue; } n += i; } n",
    );
}
