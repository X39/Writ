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

const CONTRACTS: &str = "
    pub contract Made<T> { fn made(self) -> T; }
    pub contract Shape { fn area(self) -> int; }
    pub struct Spot { pub x: int }
";

/// A contract is written like a type. Only after a type parameter it can stand alone.
#[test]
fn the_number_of_type_arguments_of_a_contract_is_checked() {
    let library = compile(&[CONTRACTS]).unwrap();
    let wrong = [
        (
            "impl Made for Spot { fn made(self) -> int { 1 } }",
            "`Made` has 0 type arguments, but needs 1",
        ),
        (
            "impl Made<int, int> for Spot { fn made(self) -> int { 1 } }",
            "`Made` has 2 type arguments, but needs 1",
        ),
        (
            "impl Shape<int> for Spot { fn area(self) -> int { 1 } }",
            "`Shape` has 1 type argument, but needs 0",
        ),
        (
            "impl Into for Spot { fn into(self) -> string { \"a\" } }",
            "`Into` has 0 type arguments, but needs 1",
        ),
        (
            "impl Add<Spot> for Spot { operator +(other: Spot) -> Spot { self } }",
            "`Add` has 1 type argument, but needs 2",
        ),
        (
            "fn f(a: Made) {}",
            "`Made` has 0 type arguments, but needs 1",
        ),
        (
            "fn f(a: Iterable) {}",
            "`Iterable` has 0 type arguments, but needs 1",
        ),
        (
            "fn f(all: Made<int, int>[]) {}",
            "`Made` has 2 type arguments, but needs 1",
        ),
        (
            "fn f() { let all: Made[] = []; }",
            "`Made` has 0 type arguments, but needs 1",
        ),
        (
            "fn f<T: Made<int, int>>(a: T) {}",
            "`Made` has 2 type arguments, but needs 1",
        ),
        (
            "fn f<T: Shape<int>>(a: T) {}",
            "`Shape` has 1 type argument, but needs 0",
        ),
        (
            "fn f<T: Add<T>>(a: T) {}",
            "`Add` has 1 type argument, but needs 2",
        ),
        (
            "fn f<T: Shape + Made<Made>>(a: T) {}",
            "`Made` has 0 type arguments, but needs 1",
        ),
        (
            "struct Own<T: Shape<T>> { a: T }",
            "`Shape` has 1 type argument, but needs 0",
        ),
        (
            "class Own<T: Shape<T>> { a: T }",
            "`Shape` has 1 type argument, but needs 0",
        ),
        (
            "enum Own<T: Shape<T>> { A(a: T) }",
            "`Shape` has 1 type argument, but needs 0",
        ),
        (
            "entity Own<T: Shape<T>> { a: T, }",
            "`Shape` has 1 type argument, but needs 0",
        ),
        (
            "contract Own<T: Shape<T>> { fn a(self) -> T; }",
            "`Shape` has 1 type argument, but needs 0",
        ),
        (
            "struct Own<T> { a: T } impl<T: Shape<T>> Own<T> { fn b(self) {} }",
            "`Shape` has 1 type argument, but needs 0",
        ),
        (
            "impl Spot { fn b<T: Shape<T>>(self, a: T) {} }",
            "`Shape` has 1 type argument, but needs 0",
        ),
    ];
    for (wrong, expected) in wrong {
        let main = "pub fn main() {}";
        let same = compile(&[CONTRACTS, wrong, main]).expect_err(wrong);
        let other = compile_with(&[wrong, main], &[&library]).expect_err(wrong);
        for errors in [same, other] {
            let found = errors.iter().filter(|error| error.contains(expected));
            assert_eq!(found.count(), 1, "{wrong}: {errors:?}");
            assert_eq!(errors.len(), 1, "{wrong}: {errors:?}");
        }
    }
    let right = "
        impl Made<int> for Spot { fn made(self) -> int { self.x } }
        impl Shape for Spot { fn area(self) -> int { self.x } }
        impl Into<string> for Spot { fn into(self) -> string { \"spot\" } }
        fn same<T: Eq>(a: T, b: T) -> bool { a == b }
        fn one<T: Made + Shape>(a: T) -> T { a }
        fn two<T: Made<int>>(a: T) -> int { a.made() }
        fn sum<T: Add<T, T>>(a: T, b: T) -> T { a + b }
        fn all(shapes: Shape[], one: Made<int>) -> int { one.made() }
        pub fn main() -> int { two(one(new Spot { x: sum(1, 2) })) }
    ";
    compile(&[CONTRACTS, right]).unwrap_or_else(|errors| panic!("{errors:?}"));
}
