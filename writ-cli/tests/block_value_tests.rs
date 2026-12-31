//! A block has a value only if it ends with an expression without a semicolon.

mod common;

use common::{compile, run};
use writ_runtime::Value;

#[test]
fn an_expression_at_the_end_is_the_value() {
    let source = "
        fn one() -> int { 1 }
        fn grouped() -> int { (one() + one()) }
        fn text() -> string { $\"plain\" }
        fn branches(first: bool) -> int { if first { one() } else { grouped() } }
        pub fn main() -> int {
            let read = fn() -> int { grouped() };
            let picked = match one() { 1 => { read() } _ => { 0 } };
            branches(false) + picked
        }
        pub fn words() -> bool { text() == \"plain\" }
    ";
    assert_eq!(run(&[source], "main"), Value::Int(4));
    assert_eq!(run(&[source], "words"), Value::Bool(true));
}

#[test]
fn a_semicolon_drops_the_value() {
    // The branches would not match if one of them were a number.
    let source = "
        pub fn count() -> int { 1 }
        pub fn nothing() {}
        pub fn main(way: int) {
            if way > 1 { count(); } else { nothing(); }
            match way { 1 => { count(); } _ => { nothing(); } }
            let run = fn() { count(); };
            run();
        }
    ";
    compile(&[source]).unwrap();
}

#[test]
fn a_dropped_value_is_not_the_result() {
    let functions = [
        "fn f() -> int { 1; }",
        "fn f(a: bool) -> int { if a { 1; } else { 2; } }",
        "fn f(a: int) -> int { match a { 1 => { 1; } _ => { 2; } } }",
        "class Box { a: int } impl Box { fn f(self) -> int { self.a; } }",
        "fn f() { let g = fn() -> int { 1; }; }",
    ];
    for function in functions {
        let errors = compile(&[function]).unwrap_err();
        let expected = |one: &String| one.contains("mismatch");
        assert!(errors.iter().any(expected), "{function}: {errors:?}");
    }
    compile(&["fn f() -> int { return 1; }"]).unwrap();
    compile(&["fn f() { 1; }"]).unwrap();
}

#[test]
fn a_dropped_value_cannot_be_stored() {
    let source = "fn f() { let a: int = { 1; }; }";
    assert!(compile(&[source]).is_err());
}

#[test]
fn blocks_of_a_dialogue_have_no_value() {
    let source = "
        pub dlg talk(who: Entity, met: bool, way: int) {
            $ if met {
                $ choice {
                    \"Yes\" {
                        $ if met { @who Good. } else { $ choice { \"Sure\" { @who Fine. } } }
                    }
                    \"No\" { @who Bad. }
                }
            } else {
                @who Hello.
            }
            $ match way {
                1 => { $ choice { \"One\" { @who One. } } }
                _ => { @who Many. }
            }
            $ choice { \"Bye\" { @who Bye. } }
        }
    ";
    compile(&[source]).unwrap();
}

#[test]
fn code_in_a_dialogue_keeps_its_values() {
    let source = "
        pub fn count(n: int) -> int { n }
        pub dlg talk(who: Entity, met: bool) {
            $ let times = if met { 2 } else { 1 };
            $ if (if met { true } else { false }) { @who Again. }
            $ count(if met { 3 } else { 4 });
            @who Hello {times}.
        }
    ";
    compile(&[source]).unwrap();
}
