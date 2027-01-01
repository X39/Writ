//! Ranges are values of the type `Range<T>` (spec 1.6.6 to 1.6.9, 2.18.2).

mod common;

use common::{compile, load};
use writ_runtime::Value;

/// Run `main` and give what it told, or why it crashed.
fn told(body: &str) -> Result<Vec<i64>, String> {
    let source = format!(
        "extern fn tell(number: int);
         fn count(range: Range<int>) -> int {{
             let mut all = 0;
             for one in range {{ all += 1; }}
             return all;
         }}
         pub fn main() {{ {body} }}"
    );
    let mut runtime = load(&[&source]);
    let main = runtime.find_method("main").unwrap();
    let end = runtime.call_sync(main, vec![]);
    end.map_err(|crash| crash.message)?;
    Ok(runtime.host().numbers.clone())
}

fn value(expression: &str) -> Value {
    let source = format!("pub fn main() -> bool {{ {expression} }}");
    common::run(&[&source], "main")
}

fn errors(body: &str) -> Vec<String> {
    compile(&[&format!("pub fn main() {{ {body} }}")]).expect_err(body)
}

#[test]
fn ranges_are_compared_by_their_parts() {
    for (expression, expected) in [
        ("(1..4) == (1..4)", true),
        ("(1..4) == (1..5)", false),
        ("(1..4) == (0..4)", false),
        ("(1..4) == (1..=4)", false),
        ("(1..4) != (1..5)", true),
        ("(1..4) != (1..4)", false),
        ("let a = 1..4; let b = 1..5; a == b", false),
        ("(0.5..2.5) == (0.5..2.5)", true),
        ("(0.5..2.5) == (0.5..3.5)", false),
        ("[1..4, 2..3][1] == (2..3)", true),
        ("Option::Some(1..4) == Option::Some(1..5)", false),
    ] {
        assert_eq!(value(expression), Value::Bool(expected), "{expression}");
    }
}

#[test]
fn a_range_is_no_number() {
    for body in [
        "let a: int = 1..4;",
        "let a = (1..4) + 2;",
        "let a = 2 * (1..4);",
        "let a = -(1..4);",
        "let a = (1..4) < (2..3);",
        "let a = (1..4) & 1;",
        "let a = (1..4) == 3;",
        "let a = (1..4) == (0.5..4.0);",
        "let a = [1, 2..3];",
        "let a: Range<float> = 1..4;",
        "let a = 1..2.0;",
        "let a = \"a\"..1;",
    ] {
        let found = errors(body);
        assert_eq!(found.len(), 1, "{body}: {found:?}");
        assert!(found[0].contains("mismatch"), "{body}: {found:?}");
    }
}

#[test]
fn a_range_is_a_value_with_fields() {
    let found = told(
        "let range = 2..=7;
         tell(range.start); tell(range.end);
         if range.start_inclusive && range.end_inclusive { tell(1); }
         let typed: Range<int> = 3..5;
         if typed.end_inclusive { tell(99); }
         let own = fn(from: int) -> Range<int> { from..from + 4 };
         tell(own(3).end); tell(count(own(3))); tell(count(1..=3)); tell(count(3..1));",
    );
    assert_eq!(found, Ok(vec![2, 7, 1, 7, 4, 3, 0]));
}

#[test]
fn a_loop_goes_through_a_range() {
    let found = told(
        "let range = 1..4;
         for i in range { if i == 2 { continue; } tell(i); }
         for i in 1..=3 { if i == 3 { break; } tell(i * 10); }
         let open = new Range<int> {
             start: 1, end: 3, start_inclusive: false, end_inclusive: true,
         };
         for i in open { tell(i * 100); }",
    );
    assert_eq!(found, Ok(vec![1, 3, 10, 20, 200, 300]));
}

/// A float range goes in steps of 1.0.
#[test]
fn a_loop_goes_through_a_float_range() {
    let found = told(
        "for x in 0.5..3.0 { tell((x * 10.0).into_int()); }
         for x in 1.0..=2.0 { tell((x * 10.0).into_int()); }
         let range = 0.5..=1.5;
         for x in range { tell((x * 100.0).into_int()); }",
    );
    assert_eq!(found, Ok(vec![5, 15, 25, 10, 20, 50, 150]));
}

#[test]
fn only_numbers_can_be_counted() {
    for body in [
        "for x in \"a\"..\"b\" {}",
        "let r = true..false; for x in r {}",
    ] {
        let found = errors(body);
        assert_eq!(found.len(), 1, "{body}: {found:?}");
        assert!(found[0].contains("not iterable"), "{body}: {found:?}");
    }
}

/// The examples of 1.6.6 and 1.6.7.
#[test]
fn a_range_takes_a_part_of_an_array() {
    let source = "
        let items = [10, 20, 30, 40, 50];
        let all = [
            items[1..4], items[..3], items[2..], items[..^1], items[^3..^1], items[1..=3],
            items[..], items[^2..], items[..=^2], items[2..2],
        ];
        for part in all {
            let mut sum = 0;
            for item in part { sum += item; }
            tell(sum * 10 + part.len());
        }
        let middle = 1..4;
        tell(items[middle].len()); tell(items[middle][0]);
        let last = 0..=4;
        tell(items[last].len());
    ";
    let parts = [903, 603, 1203, 1004, 702, 903, 1505, 902, 1004, 0, 3, 20, 5];
    assert_eq!(told(source), Ok(parts.to_vec()));
}

#[test]
fn a_place_can_be_counted_from_the_end() {
    let found = told(
        "let mut items = [10, 20, 30];
         tell(items[^1]); tell(items[^3]);
         items[^1] = 5; items[^2] += 1;
         tell(items[0]); tell(items[1]); tell(items[2]);
         let rows = [[1, 2], [3, 4, 5]];
         tell(rows[^1][^2]);
         let places = [0, 1];
         tell(items[places[^1]]);",
    );
    assert_eq!(found, Ok(vec![30, 10, 10, 21, 5, 4, 21]));
}

#[test]
fn a_part_outside_crashes() {
    for (body, expected) in [
        ("let a = [1, 2]; let b = a[1..3];", "out of bounds"),
        ("let a = [1, 2]; let b = a[2..1];", "out of bounds"),
        ("let a = [1, 2]; let b = a[^3];", "out of bounds"),
        ("let a = [1, 2]; let b = a[^3..];", "out of bounds"),
        ("let a = \"ab\"[1..3];", "out of bounds"),
        ("let a = \"ab\"[2];", "out of bounds"),
        ("let a = \"ab\"[^3];", "out of bounds"),
    ] {
        let end = told(body).unwrap_err();
        assert!(end.contains(expected), "{body}: {end}");
    }
}

/// A part is a copy, so giving it a value would change nothing.
#[test]
fn a_part_is_no_place() {
    for body in [
        "let mut a = [1, 2, 3]; a[0..1] = [5];",
        "let mut a = [1, 2, 3]; a[0..1][0] = 5;",
        "let mut a = \"abc\"; a[0] = \"x\";",
    ] {
        let found = errors(body);
        assert_eq!(found.len(), 1, "{body}: {found:?}");
    }
    let found =
        told("let mut a = [1, 2, 3]; let mut b = a[0..2]; b[0] = 9; tell(a[0]); tell(b[0]);");
    assert_eq!(found, Ok(vec![1, 9]));
}

#[test]
fn a_range_takes_a_part_of_a_text() {
    for (expression, expected) in [
        (
            "let text = \"Hello, world!\"; text[..^1] == \"Hello, world\"",
            true,
        ),
        (
            "let text = \"Hello, world!\"; text[7..] == \"world!\"",
            true,
        ),
        ("\"Hello\"[1..=2] == \"el\"", true),
        ("\"Hello\"[0] == \"H\" && \"Hello\"[^1] == \"o\"", true),
        // Counted in characters, as the length.
        ("\"Größe\"[2..4] == \"öß\" && \"Größe\"[^1] == \"e\"", true),
        ("\"Größe\".len() == 5", true),
        ("let part = 1..3; \"abcd\"[part] == \"bc\"", true),
    ] {
        assert_eq!(value(expression), Value::Bool(expected), "{expression}");
    }
}

#[test]
fn a_type_can_take_a_range_too() {
    let source = "
        pub struct Line {}
        impl Line {
            operator [](at: int) -> int { at }
            operator [](part: Range<int>) -> string { \"part\" }
        }
        pub fn main() -> bool { let line = new Line {}; line[2] == 2 && line[1..2] == \"part\" }
    ";
    assert_eq!(common::run(&[source], "main"), Value::Bool(true));
}

/// Without `[]` there is no end that could be meant.
#[test]
fn open_ranges_are_for_brackets_only() {
    for body in [
        "let a = 1..;",
        "let a = ..3;",
        "for i in (1..) {}",
        "let a = [1, 2]; let b = a[(..1).end];",
    ] {
        let found = errors(body);
        assert_eq!(found.len(), 1, "{body}: {found:?}");
        assert!(found[0].contains("inside `[]`"), "{body}: {found:?}");
    }
}
