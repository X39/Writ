//! The variants of an enum of another module (spec 1.10, 2.16.5).

use writ_module::Module;
use writ_runtime::{RuntimeBuilder, Value};

mod common;
use common::{Host, compile, compile_with};

const LIBRARY: &str = "
    pub struct Place { pub x: int, pub y: int }
    pub enum Look {
        Plain,
        Framed(width: int),
        At(place: Place, text: string),
        Empty,
    }
    pub fn empty() -> Look { Look::Empty }
    pub fn framed(width: int) -> Look { Look::Framed(width) }
    pub enum Tree<T> { Leaf, Node(left: Tree<T>, value: T, right: Tree<T>) }
    pub fn one(value: int) -> Tree<int> { Tree::Node(Tree::Leaf, value, Tree::Leaf) }
    pub enum Both<A, B> { First(a: A), Second(b: B), Neither }
";

fn library() -> Module {
    compile(&[LIBRARY]).expect("the library compiles")
}

fn run(program: &str) -> Value {
    let library = library();
    let program = compile_with(&[program], &[&library]).expect("the program compiles");
    let mut runtime = RuntimeBuilder::new(program)
        .with_library(library)
        .with_host(Host::default())
        .build()
        .expect("the modules load");
    let main = runtime.find_method("main").expect("main is there");
    runtime.call_sync(main, vec![]).expect("main ends")
}

#[test]
fn a_program_makes_and_matches_the_variants_of_a_library() {
    let program = "
        fn number(look: Look) -> int {
            match look {
                Look::Plain => { 1 }
                Look::Framed(width) => { width }
                Look::At(place, _) => { place.x + place.y }
                Look::Empty => { 4 }
            }
        }
        pub fn main() -> int {
            let at = Look::At(new Place { x: 500, y: 60 }, \"here\");
            let mut sum = number(Look::Plain) + number(Look::Framed(20)) + number(at);
            sum += number(empty()) * 1000 + number(framed(10000));
            if let Look::Framed(width) = framed(200000) { sum += width; }
            if let Look::Plain = empty() { sum = 0; }
            sum
        }
    ";
    assert_eq!(run(program), Value::Int(214581));
}

#[test]
fn variants_of_a_library_are_equal_to_those_of_the_program() {
    let program = "
        pub fn main() -> bool {
            Look::Empty == empty() && Look::Framed(3) == framed(3) && Look::Framed(3) != framed(4)
                && Look::Plain != empty()
                && Tree::Node(Tree::Leaf, 7, Tree::Leaf) == one(7)
        }
    ";
    assert_eq!(run(program), Value::Bool(true));
}

#[test]
fn a_program_uses_generic_enums_of_a_library() {
    let program = "
        fn sum(tree: Tree<int>) -> int {
            match tree {
                Tree::Leaf => { 0 }
                Tree::Node(left, value, right) => { sum(left) + value + sum(right) }
            }
        }
        fn first<A, B>(both: Both<A, B>, other: A) -> A {
            match both { Both::First(a) => { a } Both::Second(_) | Both::Neither => { other } }
        }
        pub fn main() -> int {
            let words: Tree<string> = Tree::Node(Tree::Leaf, \"a\", Tree::Leaf);
            if let Tree::Node(_, word, _) = words { if word != \"a\" { return 0; } }
            let none: Both<int, string> = Both::Neither;
            let text: Both<int, string> = Both::Second(\"b\");
            sum(Tree::Node(one(1), 20, one(300))) + first(none, 1000) + first(text, 2000)
        }
    ";
    assert_eq!(run(program), Value::Int(3321));
}

/// Spec 1.24.4.4.
#[test]
fn a_program_imports_the_variants_of_a_library() {
    let program = "
        using Look::*;
        pub fn main() -> int {
            match Framed(3) { Plain => { 1 } Framed(width) => { width } At(_, _) => { 2 } Empty => { 4 } }
        }
    ";
    assert_eq!(run(program), Value::Int(3));
}

#[test]
fn a_match_has_to_handle_every_variant_of_a_library() {
    let errors = |program: &str| {
        compile_with(&[program], &[&library()])
            .unwrap_err()
            .join("\n")
    };
    let missing =
        errors("pub fn main() { match empty() { Look::Plain => { } Look::At(_, _) => { } } }");
    assert!(
        missing.contains("`Framed`") && missing.contains("`Empty`"),
        "{missing}"
    );
    let unknown = errors("pub fn main() { let look = Look::Round; }");
    assert!(unknown.contains("Look::Round"), "{unknown}");
    let count = errors("pub fn main() { let look = Look::At(1); }");
    assert!(count.contains('2'), "{count}");
    let wrong = errors("pub fn main() { let look = Look::Framed(\"3\"); }");
    assert!(wrong.contains("`int`"), "{wrong}");
}
