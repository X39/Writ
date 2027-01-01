//! A type is written with all its type arguments (spec 1.12).

mod common;

use common::{compile, compile_with};

const TYPES: &str = "
    pub class Pair<A, B> { pub a: A, pub b: B }
    pub struct One<T> { pub t: T }
    pub enum Maybe<T> { Yes(t: T), No }
    pub entity Nest<T> { pub t: T, }
    pub struct Plain { pub a: int }
";

#[test]
fn the_number_of_type_arguments_is_checked() {
    let library = compile(&[TYPES]).unwrap();
    for (wrong, count) in [
        ("fn f(a: Pair<int>) {}", "1 type argument, but needs 2"),
        (
            "fn f(a: One<int, string>) {}",
            "2 type arguments, but needs 1",
        ),
        ("fn f(a: One) {}", "0 type arguments, but needs 1"),
        (
            "fn f(a: Maybe<int, int>) {}",
            "2 type arguments, but needs 1",
        ),
        ("fn f(a: Maybe) {}", "0 type arguments, but needs 1"),
        ("fn f(a: Nest) {}", "0 type arguments, but needs 1"),
        ("fn f(a: Plain<int>) {}", "1 type argument, but needs 0"),
        ("fn f(a: int<int>) {}", "1 type argument, but needs 0"),
        (
            "fn f(a: Option<int, int>) {}",
            "2 type arguments, but needs 1",
        ),
        ("fn f(a: Option) {}", "0 type arguments, but needs 1"),
        ("fn f(a: Result<int>) {}", "1 type argument, but needs 2"),
        (
            "fn f(a: fn(Pair<int>[]) -> int) {}",
            "1 type argument, but needs 2",
        ),
        (
            "struct Own { a: One<One> }",
            "0 type arguments, but needs 1",
        ),
        ("class Own { a: One }", "0 type arguments, but needs 1"),
        (
            "impl One { fn two(self) -> int { 2 } }",
            "0 type arguments, but needs 1",
        ),
        (
            "global mut all: One = new One<int> { t: 1 };",
            "0 type arguments, but needs 1",
        ),
        (
            "fn f() { let a = new Pair<int> { a: 1, b: 2 }; }",
            "1 type argument, but needs 2",
        ),
        (
            "fn f() { let a = new One { t: 1 }; }",
            "0 type arguments, but needs 1",
        ),
        (
            "fn f() { let a = new Plain<int> { a: 1 }; }",
            "1 type argument, but needs 0",
        ),
        (
            "fn f() { let a: One = new One<int> { t: 1 }; }",
            "0 type arguments, but needs 1",
        ),
        (
            "fn f() { let a = fn(one: One) {}; }",
            "0 type arguments, but needs 1",
        ),
        (
            "fn g<T>() {} fn f() { g<One>(); }",
            "0 type arguments, but needs 1",
        ),
    ] {
        let program = format!("pub fn main() {{}} {wrong}");
        let here = compile(&[&format!("{TYPES} {program}")]);
        // The types of a library count the same.
        let there = (!wrong.starts_with("impl")).then(|| compile_with(&[&program], &[&library]));
        for errors in std::iter::once(here).chain(there) {
            let errors = errors.expect_err(wrong);
            assert_eq!(errors.len(), 1, "{wrong}: {errors:?}");
            assert!(errors[0].contains(count), "{wrong}: {errors:?}");
        }
    }
}

#[test]
fn type_parameters_are_types_without_arguments() {
    let program = format!(
        "{TYPES}
         impl<T> One<T> {{ fn swap<B>(self, b: B) -> Pair<T, B> {{ new Pair<T, B> {{ a: self.t, b: b }} }} }}
         fn none<Plain>(a: Plain) -> Plain {{ let b: Plain = a; b }}
         pub fn main() -> int {{ none<int>((new One<int> {{ t: 4 }}).swap(\"b\").a) }}"
    );
    let value = common::run(&[&program], "main");
    assert_eq!(value, writ_runtime::Value::Int(4));
}
