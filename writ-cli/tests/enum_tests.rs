//! Enums: the forms of their variants, patterns, and what they can do (spec 1.10).

use writ_runtime::Value;

mod common;
use common::{compile, compile_with, run};

const SHAPE: &str = "
    pub enum Shape {
        Empty,
        Circle(int),
        Rect(width: int, height: int),
        Mixed(int, text: string, bool),
        Label { text: string, size: int },
        One { value: int },
    }
";

fn errors(program: &str) -> String {
    compile(&[SHAPE, program]).expect_err(program).join("\n")
}

fn number(program: &str) -> i64 {
    match run(&[SHAPE, program], "main") {
        Value::Int(number) => number,
        other => panic!("{other:?}"),
    }
}

#[test]
fn every_form_of_a_variant_is_made_and_matched() {
    let program = "
        fn size(shape: Shape) -> int {
            match shape {
                Shape::Empty => { 0 }
                Shape::Circle(radius) => { radius }
                Shape::Rect(w, h) => { w * h }
                Shape::Mixed(a, _, true) => { a }
                Shape::Mixed(..) => { 9 }
                Shape::Label { text, size: s } => { if text == \"big\" { s * 2 } else { s } }
                Shape::One { value } => { value }
            }
        }
        pub fn main() -> int {
            let label = Shape::Label { size: 50, text: \"big\" };
            size(Shape::Empty) + size(Shape::Circle(1)) + size(Shape::Rect(2, 5))
                + size(label) * 10 + size(Shape::Mixed(4000, \"\", true))
                + size(Shape::Rect(width: 100, height: 300)) + size(Shape::One { value: 200000, })
        }
    ";
    assert_eq!(number(program), 235011);
}

#[test]
fn patterns_leave_out_fields_with_two_dots() {
    let program = "
        fn of(shape: Shape) -> int {
            match shape {
                Shape::Rect(5, ..) => { 1 }
                Shape::Rect(.., 5) => { 2 }
                Shape::Mixed(a, .., true) => { a }
                Shape::Mixed(.., text, _) => { if text == \"x\" { 3 } else { 4 } }
                Shape::Label { size: 1..=3, .. } => { 5 }
                Shape::Label { text: \"a\" | \"b\", size: _ } => { 6 }
                Shape::Label { .. } => { 7 }
                Shape::Circle(..) | Shape::Rect(..) | Shape::One { .. } | Shape::Empty => { 8 }
            }
        }
        pub fn main() -> int {
            let shapes = [
                Shape::Rect(5, 5), Shape::Rect(1, 5), Shape::Mixed(9, \"\", true),
                Shape::Mixed(1, \"x\", false), Shape::Mixed(1, \"y\", false),
                Shape::Label { text: \"a\", size: 2 }, Shape::Label { text: \"b\", size: 4 },
                Shape::Label { text: \"c\", size: 4 }, Shape::One { value: 1 },
            ];
            let mut all = 0;
            for shape in shapes { all = all * 10 + of(shape); }
            all
        }
    ";
    assert_eq!(number(program), 129345678);
}

/// A value in braces also stands before a block.
#[test]
fn a_variant_in_braces_stands_in_a_condition() {
    let program = "
        pub fn main() -> int {
            let shape = Shape::One { value: 3 };
            let mut found = 0;
            if shape == Shape::One { value: 3 } { found = 1; }
            if let Shape::One { value } = Shape::One { value: 4 } { found += value * 10; }
            match Shape::One { value: 5 } {
                Shape::One { value: v } => { found += v * 100; }
                _ => { }
            }
            let value = 2;
            if shape == Shape::Empty { value } else { found + value }
        }
    ";
    assert_eq!(number(program), 543);
}

#[test]
fn a_variant_keeps_to_its_declared_form() {
    for (code, part) in [
        ("let a = Shape::Label(\"a\", 1);", "`Shape::Label`"),
        ("let a = Shape::Label;", "`Shape::Label`"),
        (
            "let a = Shape::Rect { width: 1, height: 2 };",
            "`Shape::Rect`",
        ),
        ("let a = Shape::Label { text: \"a\" };", "`size`"),
        (
            "let a = Shape::Label { text: \"a\", size: 1, size: 2 };",
            "`size`",
        ),
        (
            "let a = Shape::Label { text: \"a\", size: 1, colour: 2 };",
            "`colour`",
        ),
        ("let a = Shape::Label { text: 1, size: 1 };", "`string`"),
        ("let a = Shape::Rect(height: 1, width: 2);", "`height`"),
        ("let a = Shape::Circle(radius: 1);", "`radius`"),
        ("let a = Nothing { value: 1 };", "`Nothing`"),
        ("let a = Shape::Nothing { value: 1 };", "`Shape::Nothing`"),
        (
            "if let Shape::Label(a, b) = Shape::Empty { }",
            "`Shape::Label`",
        ),
        (
            "if let Shape::Rect { width, .. } = Shape::Empty { }",
            "`Shape::Rect`",
        ),
        ("if let Shape::Label { text } = Shape::Empty { }", "`size`"),
        (
            "if let Shape::Label { text, size, colour } = Shape::Empty { }",
            "`colour`",
        ),
        (
            "if let Shape::Label { size, size: s, .. } = Shape::Empty { }",
            "`size`",
        ),
        ("if let Shape::Rect(a) = Shape::Empty { }", "expects 2"),
        (
            "if let Shape::Rect(a, b, .., c) = Shape::Empty { }",
            "expects 2",
        ),
        ("if let Shape::Rect(.., a, ..) = Shape::Empty { }", "`..`"),
        ("if let Shape::Rect(a, a) = Shape::Empty { }", "`a`"),
        (
            "if let Shape::Rect(a, 1) | Shape::Mixed(1, a, _) = Shape::Empty { }",
            "`string`",
        ),
    ] {
        let found = errors(&format!("pub fn main() {{ {code} }}"));
        assert!(found.contains(part), "{code}: {found}");
    }
}

#[test]
fn a_struct_is_not_made_without_new() {
    let found = errors("struct Point { pub x: int } pub fn main() { let p = Point { x: 1 }; }");
    assert!(
        found.contains("`Point` is no variant of an enum"),
        "{found}"
    );
}

#[test]
fn names_differ_in_an_enum_and_in_a_variant() {
    assert!(errors("enum Way { Left, Right, Left }").contains("`Left`"));
    assert!(errors("enum Way { Left(a: int, b: int, a: int) }").contains("`a`"));
    assert!(errors("enum Way { Left { a: int, a: string } }").contains("`a`"));
    let fine = "enum Way { Left(a: int, int, int), Right { a: int }, None() } pub fn main() { let way = Way::None; }";
    compile(&[fine]).expect("the names differ");
}

/// A program sees the forms of a library, and gives the same errors.
#[test]
fn the_forms_of_a_library_are_known() {
    let library = compile(&[SHAPE]).unwrap();
    let program = "
        using Shape::*;
        pub fn main() -> int {
            let label = Shape::Label { text: \"a\", size: 3 };
            if label == Label { size: 3, text: \"a\" } { }
            match Circle(4) {
                Label { size, .. } => { size }
                Circle(radius) => { radius }
                Rect(..) | Mixed(..) | Empty | One { .. } => { 0 }
            }
        }
    ";
    let module = compile_with(&[program], &[&library]).expect("it compiles");
    let mut runtime = writ_runtime::RuntimeBuilder::new(module)
        .with_library(library.clone())
        .build()
        .unwrap();
    let main = runtime.find_method("main").unwrap();
    assert_eq!(runtime.call_sync(main, vec![]).unwrap(), Value::Int(4));
    for (code, part) in [
        ("let a = Shape::Label(\"a\", 1);", "`Shape::Label`"),
        ("let a = Shape::Circle { radius: 1 };", "`Shape::Circle`"),
        ("let a = Shape::Circle(radius: 1);", "`radius`"),
        ("if let Shape::Label { text } = Shape::Empty { }", "`size`"),
    ] {
        let found = compile_with(&[&format!("pub fn main() {{ {code} }}")], &[&library]);
        let found = found.expect_err(code).join("\n");
        assert!(found.contains(part), "{code}: {found}");
    }
}

// What enums have in common with those of Rust.

#[test]
fn generic_enums_work_in_every_form() {
    let program = "
        enum Slot<T> { Free, Full(T), Shared { value: T, count: int } }
        impl<T> Slot<T> {
            fn or(self, other: T) -> T {
                match self {
                    Slot::Free => { other }
                    Slot::Full(value) | Slot::Shared { value, .. } => { value }
                }
            }
        }
        pub fn main() -> int {
            let free: Slot<int> = Slot::Free;
            let word = Slot::Shared { value: \"a\", count: 1 };
            let same = word == Slot::Shared { value: \"a\", count: 1 } && word.or(\"b\") == \"a\";
            let slots = [free, Slot::Full(20), Slot::Shared { value: 300, count: 2 }];
            let mut sum = if same { 4000 } else { 0 };
            for slot in slots { sum += slot.or(1); }
            sum
        }
    ";
    assert_eq!(number(program), 4321);
}

#[test]
fn enums_have_methods_and_contracts() {
    let program = "
        contract Sized { fn size(self) -> int; }
        enum Way { Left, Right { by: int } }
        impl Sized for Way {
            fn size(self) -> int { match self { Way::Left => { 1 } Way::Right { by } => { by } } }
        }
        impl Way { fn twice(self) -> int { self.size() * 2 } }
        fn of<T: Sized>(value: T) -> int { value.size() }
        pub fn main() -> int {
            let any: Sized = Way::Right { by: 30 };
            of(Way::Left) + any.size() + Way::Right { by: 100 }.twice()
        }
    ";
    assert_eq!(number(program), 231);
}

#[test]
fn a_match_over_nested_enums_is_complete_or_an_error() {
    let inner =
        "enum Side { Left, Right } enum Two { Both(Side, Side), One { side: Side, far: bool } }";
    let program = |arms: &str| {
        let source = format!(
            "{inner} pub fn main() -> int {{ match Two::Both(Side::Left, Side::Right) {{ {arms} }} }}"
        );
        compile(&[&source]).map(|_| ())
    };
    let all = "Two::Both(Side::Left, _) => { 1 } Two::Both(_, Side::Left) => { 2 }
        Two::Both(Side::Right, Side::Right) => { 3 }";
    program(&format!("{all} Two::One {{ far: true, .. }} => {{ 4 }} Two::One {{ far: false, side: _ }} => {{ 5 }}"))
        .expect("everything is handled");
    let missing = program(&format!("{all} Two::One {{ far: true, .. }} => {{ 4 }}")).unwrap_err();
    assert!(missing.join("").contains("`One"), "{missing:?}");
    let missing =
        program("Two::Both(Side::Left, _) => { 1 } Two::One { .. } => { 2 }").unwrap_err();
    assert!(missing.join("").contains("`Both(Right, _)`"), "{missing:?}");
}

/// Spec 2.15.5: an enum that holds itself is a value like any other.
#[test]
fn enums_hold_themselves() {
    let program = "
        struct Counter { pub mut count: int }
        enum List { End, Item { counter: Counter, next: List } }
        fn list(length: int) -> List {
            let mut list = List::End;
            for i in 0..length { list = List::Item { counter: new Counter { count: i }, next: list }; }
            list
        }
        fn sum(start: List) -> int {
            let mut list = start;
            let mut sum = 0;
            let mut more = true;
            while more {
                match list {
                    List::End => { more = false; }
                    List::Item { counter, next } => { sum += counter.count; list = next; }
                }
            }
            sum
        }
        pub fn main() -> int {
            let first = list(100000);
            let copy = first;
            if let List::Item { counter, .. } = first { let mut own = counter; own.count = 5; }
            if first != copy || first != list(100000) || first == list(99999) { return 0; }
            sum(copy)
        }
    ";
    assert_eq!(number(program), 4999950000);
}

/// Spec 1.13.5.2: a function without `self` is called on its type.
#[test]
fn a_type_has_functions_without_a_value() {
    let program = "
        enum Way { Left, Right(int) }
        impl Way {
            fn of(by: int) -> Way { if by == 0 { Way::Left } else { Way::Right(by) } }
            fn of(by: bool) -> Way { if by { Way::Right(7) } else { Way::Left } }
            fn by(self) -> int { match self { Way::Left => { 0 } Way::Right(by) => { by } } }
        }
        struct Merchant { pub gold: int }
        impl Merchant { fn gold() -> Merchant { new Merchant { gold: 1000 } } }
        class Chest { pub gold: int }
        impl Chest { fn full() -> Chest { new Chest { gold: 20000 } } }
        enum Slot<T> { Free, Full(T) }
        impl<T> Slot<T> {
            fn with(value: T) -> Slot<T> { Slot::Full(value) }
            fn free() -> Slot<T> { Slot::Free }
            fn or(self, other: T) -> T {
                match self { Slot::Free => { other } Slot::Full(value) => { value } }
            }
        }
        pub fn main() -> int {
            let free: Slot<int> = Slot::free();
            if free.or(1) != 1 { return 0; }
            Way::of(3).by() + Way::of(0).by() + Way::of(true).by() * 10 + Merchant::gold().gold
                + Chest::full().gold + Slot::with(300000).or(1)
        }
    ";
    assert_eq!(number(program), 321073);
    let found =
        errors("impl Shape { fn size(self) -> int { 1 } } pub fn main() { Shape::size(); }");
    assert!(found.contains("`Shape::size` needs a value"), "{found}");
    assert!(errors("pub fn main() { Shape::nothing(1); }").contains("`Shape::nothing`"));
}

#[test]
fn a_library_has_functions_without_a_value() {
    let library = "
        pub enum Way { Left, Right(int) }
        impl Way {
            pub fn of(by: int) -> Way { Way::Right(by) }
            pub fn by(self) -> int { match self { Way::Left => { 0 } Way::Right(by) => { by } } }
        }
    ";
    let library = compile(&[library]).unwrap();
    let module = compile_with(&["pub fn main() -> int { Way::of(5).by() }"], &[&library]);
    let mut runtime = writ_runtime::RuntimeBuilder::new(module.expect("it compiles"))
        .with_library(library.clone())
        .build()
        .unwrap();
    let main = runtime.find_method("main").unwrap();
    assert_eq!(runtime.call_sync(main, vec![]).unwrap(), Value::Int(5));
}

/// Spec 1.4 and 1.11.2: a type with `Into<string>` stands in a text.
#[test]
fn a_value_stands_in_a_text_with_into_string() {
    let program = "
        impl Into<string> for Shape {
            fn into(self) -> string { match self { Shape::Empty => { \"nothing\" } _ => { \"a shape\" } } }
        }
        struct Coin { pub worth: int }
        impl Into<string> for Coin { fn into(self) -> string { $\"{self.worth} gold\" } }
        impl Into<int> for Coin { fn into(self) -> int { self.worth } }
        pub fn main() -> int {
            let coin = new Coin { worth: 5 };
            let text = $\"{Shape::Empty}, {Shape::Circle(1)}, {coin}\";
            if text == \"nothing, a shape, 5 gold\" { coin.into<int>() } else { 0 }
        }
    ";
    assert_eq!(number(program), 5);
    let found = errors("pub fn main() -> string { $\"{Shape::Empty}\" }");
    assert!(
        found.contains("`Shape` does not implement contract `Into<string>`"),
        "{found}"
    );
}

#[test]
fn nested_values_survive_the_garbage_collector() {
    let program = "
        enum List { End, Item(value: int, next: List) }
        global mut kept: List = List::End;
        pub fn fill() { for i in 0..100000 { kept = List::Item(i, kept); } }
        pub fn count() -> int {
            let mut number = 0;
            while let_next() { number += 1; }
            number
        }
        fn let_next() -> bool {
            if let List::Item(_, next) = kept { kept = next; true } else { false }
        }
    ";
    let module = compile(&[program]).unwrap();
    let builder = writ_runtime::RuntimeBuilder::new(module).with_gc();
    let mut runtime = builder.build().unwrap();
    let mut call = |name: &str| {
        let method = runtime.find_method(name).unwrap();
        let result = runtime.call_sync(method, vec![]).unwrap();
        runtime.collect_garbage();
        result
    };
    call("fill");
    assert_eq!(call("count"), Value::Int(100000));
}
