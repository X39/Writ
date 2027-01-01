//! `==` compares the values of every type as the language says.

mod common;

use common::{compile, compile_with, run};
use writ_runtime::Value;

const TYPES: &str = "
    pub struct Spot { pub x: int, pub y: float }
    pub struct Place { pub name: string, pub spot: Spot, pub guard: Guard }
    pub class Guard { pub name: string }
    pub class Coin { pub worth: int, pub year: int }
    impl Coin { operator ==(other: Coin) -> bool { self.worth == other.worth } }
    pub struct Loose { pub x: int, pub noise: int }
    impl Loose {
        operator ==(other: Loose) -> bool { self.x == other.x }
        operator ==(other: int) -> bool { self.x == other }
    }
    pub class Mark { pub x: int }
    impl Mark { operator ==(other: int) -> bool { true } }
    pub enum Shape { None, Circle(radius: float), Named(name: string, spot: Spot), Held(coin: Coin) }
    pub struct Pair<T> { pub a: T, pub b: T }
    pub enum Tree<T> { Leaf, Node(value: T) }
    pub class Cell<T> { pub value: T }
    impl<T> Cell<T> { operator ==(other: Cell<T>) -> bool { self.value == other.value } }
    pub struct Nothing {}
    pub fn spot(x: int) -> Spot { new Spot { x: x, y: 0.5 } }
    pub fn circle(radius: float) -> Shape { Shape::Circle(radius) }
    pub fn guard() -> Guard { new Guard { name: \"Bo\" } }
    pub fn coin(worth: int, year: int) -> Coin { new Coin { worth: worth, year: year } }
    pub fn even<T: Eq<T>>(a: T, b: T) -> bool { a == b }
    pub fn plain<T>(a: T, b: T) -> bool { a == b }
";

/// Each line is `a == b` or `a != b` with the answer. Everything is asked directly.
fn check(setup: &str, lines: &[(&str, bool)]) {
    let mut main = String::new();
    for (at, (line, _)) in lines.iter().enumerate() {
        main += &format!("pub fn case_{at}() -> bool {{ {setup} {line} }}\n");
    }
    for (at, (line, wanted)) in lines.iter().enumerate() {
        let got = run(&[TYPES, &main], &format!("case_{at}"));
        assert_eq!(got, Value::Bool(*wanted), "{line}");
    }
}

#[test]
fn structs_are_equal_if_every_field_is() {
    let setup = "let bo = guard();
        let a = new Place { name: \"gate\", spot: spot(1), guard: bo };
        let b = new Place { name: \"gate\", spot: spot(1), guard: bo };
        let far = new Place { name: \"gate\", spot: spot(2), guard: bo };
        let other = new Place { name: \"gate\", spot: spot(1), guard: guard() };";
    let lines = [
        ("a == b", true),
        ("a != b", false),
        ("a == far", false),
        ("a != far", true),
        ("a == other", false),
        ("new Nothing {} == new Nothing {}", true),
        (
            "new Loose { x: 1, noise: 2 } == new Loose { x: 1, noise: 3 }",
            true,
        ),
        ("new Loose { x: 1, noise: 2 } == 1", true),
        ("new Loose { x: 1, noise: 2 } != 1", false),
        (
            "new Pair<Spot> { a: spot(1), b: spot(2) } == new Pair<Spot> { a: spot(1), b: spot(2) }",
            true,
        ),
        (
            "new Pair<Spot> { a: spot(1), b: spot(2) } == new Pair<Spot> { a: spot(1), b: spot(3) }",
            false,
        ),
        (
            "new Pair<string> { a: \"a\", b: \"b\" } == new Pair<string> { a: \"a\", b: \"b\" }",
            true,
        ),
    ];
    check(setup, &lines);
}

#[test]
fn enums_are_equal_if_variant_and_values_are() {
    let lines = [
        ("Shape::None == Shape::None", true),
        ("Shape::None == Shape::Circle(1.0)", false),
        ("Shape::Circle(1.0) == Shape::Circle(1.0)", true),
        ("Shape::Circle(1.0) == Shape::Circle(2.0)", false),
        (
            "Shape::Named(\"a\", spot(1)) == Shape::Named(\"a\", spot(1))",
            true,
        ),
        (
            "Shape::Named(\"a\", spot(1)) == Shape::Named(\"a\", spot(2))",
            false,
        ),
        ("Shape::Held(coin(1, 2)) == Shape::Held(coin(1, 3))", true),
        ("Shape::Held(coin(1, 2)) != Shape::Held(coin(2, 2))", true),
        ("Tree::Node(spot(1)) == Tree::Node(spot(1))", true),
        ("Tree::Node(\"a\") == Tree::Node(\"b\")", false),
    ];
    check("", &lines);
}

#[test]
fn options_and_results_look_inside() {
    let setup = "let one: int? = Some(1); let two: int? = Some(2); let no: int? = null;
        let near: Spot? = Some(spot(1));
        let ok: Result<int, string> = Ok(1); let bad: Result<int, string> = Err(\"no\");
        let good: Result<int, string> = Ok(1); let worse: Result<int, string> = Err(\"never\");";
    let lines = [
        ("one == Some(1)", true),
        ("one == two", false),
        ("one == no", false),
        ("no == one", false),
        ("no == null", true),
        ("one != null", true),
        ("near == Some(spot(1))", true),
        ("near == Some(spot(2))", false),
        ("ok == good", true),
        ("ok == bad", false),
        ("bad == worse", false),
        ("bad == bad", true),
    ];
    check(setup, &lines);
}

#[test]
fn ranges_are_equal_if_every_part_is() {
    check(
        "",
        &[
            ("even(1..4, 1..4)", true),
            ("even(1..4, 1..5)", false),
            ("even(1..4, 0..4)", false),
            ("even(1..4, 1..=4)", false),
            ("even(0.5..2.5, 0.5..2.5)", true),
            ("even(0.5..2.5, 0.5..3.5)", false),
        ],
    );
}

#[test]
fn classes_arrays_and_functions_are_themselves() {
    let setup = "let bo = guard(); let also = bo; let list = [1, 2]; let same = list;
        let call = fn(a: int) -> int { a }; let again = call;";
    let lines = [
        ("bo == also", true),
        ("bo == guard()", false),
        ("bo != guard()", true),
        ("coin(1, 2) == coin(1, 3)", true),
        ("coin(1, 2) == coin(2, 2)", false),
        ("new Mark { x: 1 } == new Mark { x: 1 }", false),
        ("new Mark { x: 1 } == 7", true),
        ("list == same", true),
        ("list == [1, 2]", false),
        ("call == again", true),
        ("spot == spot", false),
        ("typeof(bo) == typeof(guard())", true),
        ("typeof(bo) == typeof(list)", false),
        ("typeof(bo) != typeof(coin(1, 2))", true),
        (
            "new Cell<Spot> { value: spot(1) } == new Cell<Spot> { value: spot(1) }",
            true,
        ),
        (
            "new Cell<Guard> { value: guard() } == new Cell<Guard> { value: guard() }",
            false,
        ),
    ];
    check(setup, &lines);
}

#[test]
fn a_type_parameter_compares_like_its_type() {
    let setup = "let bo = guard(); let nan = 0.0 / 0.0;";
    let mut lines = vec![];
    for (args, wanted) in [
        ("1, 1", true),
        ("1.5, 2.5", false),
        ("nan, nan", false),
        ("true, true", true),
        ("\"a\", \"a\"", true),
        ("spot(1), spot(1)", true),
        ("bo, bo", true),
        ("bo, guard()", false),
        ("coin(1, 2), coin(1, 3)", true),
        ("new Mark { x: 1 }, new Mark { x: 1 }", false),
        (
            "new Loose { x: 1, noise: 2 }, new Loose { x: 1, noise: 3 }",
            true,
        ),
        ("[1], [1]", false),
        ("Shape::Circle(1.0), Shape::Circle(1.0)", true),
        ("Some(1), Some(1)", true),
        ("spot, spot", false),
    ] {
        lines.push((format!("even({args})"), wanted));
        lines.push((format!("plain({args})"), wanted));
    }
    let lines: Vec<_> = lines.iter().map(|(line, is)| (&**line, *is)).collect();
    check(setup, &lines);
}

#[test]
fn entities_are_the_same_or_have_an_operator() {
    let types = "
        pub entity Dog { name: string = \"dog\" }
        pub entity Twin { id: int = 1 }
        impl Twin { operator ==(other: Twin) -> bool { self.id == other.id } }
        fn same(a: Entity, b: Entity) -> bool { a == b }
        pub fn main() -> int {
            let a = new Dog {}; let b = new Dog {}; let c = new Twin {}; let d = new Twin {};
            let mut found = 0;
            if a == a { found += 1; }
            if a != b { found += 10; }
            if c == d { found += 100; }
            if same(a, a) && !same(a, b) { found += 1000; }
            if same(c, d) && !same(a, c) { found += 10000; }
            Entity.destroy(b);
            if b == b && a != b { found += 100000; }
            found
        }
    ";
    assert_eq!(run(&[types], "main"), Value::Int(111111));
}

#[test]
fn contracts_need_an_operator() {
    let source = "
        pub contract Named { fn name(self) -> string; }
        pub contract Ranked { operator ==(other: Ranked) -> bool; fn rank(self) -> int; }
        pub class Lord { pub level: int }
        impl Named for Lord { fn name(self) -> string { \"lord\" } }
        impl Ranked for Lord {
            operator ==(other: Ranked) -> bool { self.level == other.rank() }
            fn rank(self) -> int { self.level }
        }
        pub fn equal(a: Ranked, b: Ranked) -> bool { a == b }
        pub fn lord() -> Lord { new Lord { level: 3 } }
    ";
    let main = "pub fn main() -> bool { equal(lord(), lord()) && lord() != lord() }";
    assert_eq!(run(&[source, main], "main"), Value::Bool(true));
    for wrong in [
        "fn f(a: Named, b: Named) -> bool { a == b }",
        "fn f(a: Named?, b: Named?) -> bool { a != b }",
        "pub struct Sign { pub by: Named } fn f(a: Sign, b: Sign) -> bool { a == b }",
        "fn f<T: Eq<T>>(a: T, b: T) -> bool { a == b } fn g(a: Named, b: Named) -> bool { f(a, b) }",
        "fn f(a: Lord, b: string) -> bool { a == b }",
    ] {
        assert!(compile(&[source, wrong]).is_err(), "{wrong}");
    }
}

#[test]
fn types_of_a_library_keep_their_equality() {
    let library = compile(&[TYPES]).unwrap();
    let source = "pub fn main() -> int {
        let mut found = 0;
        if new Spot { x: 1, y: 2.0 } == new Spot { x: 1, y: 2.0 } { found += 1; }
        if new Coin { worth: 1, year: 2 } == new Coin { worth: 1, year: 3 } { found += 10; }
        if new Guard { name: \"a\" } != new Guard { name: \"a\" } { found += 100; }
        if circle(1.0) == circle(1.0) && circle(1.0) != circle(2.0) { found += 1000; }
        found
    }";
    let module = compile_with(&[source], &[&library]).unwrap();
    let mut runtime = writ_runtime::RuntimeBuilder::new(module)
        .with_library(library)
        .build()
        .unwrap();
    let main = runtime.find_method("main").unwrap();
    assert_eq!(runtime.call_sync(main, vec![]).unwrap(), Value::Int(1111));
}
