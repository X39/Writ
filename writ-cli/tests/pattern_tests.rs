//! Values of enums, and matching: `match`, `if let`, `?`, `!` and `try`.

mod common;

use common::{compile, run};
use writ_runtime::Value;

/// The main function calls `code`, which has these types and functions at hand.
fn number(code: &str) -> i64 {
    let source = format!(
        "
        enum Way {{ Left, Right, Up }}
        enum Status {{ Waiting, Running(step: int), Failed(reason: string, code: int) }}
        enum Holder<T> {{ Empty, Full(value: T) }}
        struct Problem {{ code: int }}
        impl Error for Problem {{ fn message(self) -> string {{ \"problem\" }} }}

        fn step_of(status: Status) -> int {{
            match status {{
                Status::Failed(_, code) => {{ code }}
                Status::Running(step) => {{ step }}
                Status::Waiting => {{ 0 }}
            }}
        }}
        fn half(of: int) -> int? {{
            if of % 2 == 0 {{ Some(of / 2) }} else {{ null }}
        }}
        fn quarter(of: int) -> int? {{ half(half(of)?) }}
        fn load(id: int) -> Result<int, Problem> {{
            if id > 0 {{ Result::Ok(id * 10) }} else {{ Result::Err(new Problem {{ code: id }}) }}
        }}
        fn load_both(a: int, b: int) -> Result<int, Problem> {{
            let first = try load(a);
            let second = try load(b);
            Result::Ok(first + second)
        }}
        fn main() -> int {{ {code} }}
        "
    );
    match run(&[&source], "main") {
        Value::Int(number) => number,
        other => panic!("{code} gives {other:?}"),
    }
}

#[test]
fn a_variant_without_data_is_matched() {
    let code = |way| {
        format!(
            "let way = Way::{way};
             match way {{ Way::Right => {{ 2 }} Way::Up => {{ 3 }} Way::Left => {{ 1 }} }}"
        )
    };
    assert_eq!(number(&code("Left")), 1);
    assert_eq!(number(&code("Right")), 2);
    assert_eq!(number(&code("Up")), 3);
}

#[test]
fn a_variant_carries_its_data() {
    assert_eq!(number("step_of(Status::Waiting)"), 0);
    assert_eq!(number("step_of(Status::Running(4))"), 4);
    assert_eq!(number("step_of(Status::Failed(\"why\", 5))"), 5);
    assert_eq!(
        number("match Holder::Full(7) { Holder::Full(it) => { it } Holder::Empty => { 0 } }"),
        7
    );
}

#[test]
fn the_first_pattern_that_matches_wins() {
    let rest = "match Way::Up { Way::Left => { 1 } _ => { 2 } }";
    assert_eq!(number(rest), 2);
    let first = "match Way::Left { _ => { 1 } Way::Left => { 2 } }";
    assert_eq!(number(first), 1);
    let either = "match Way::Up { Way::Right => { 1 } Way::Left | Way::Up => { 2 } }";
    assert_eq!(number(either), 2);
}

#[test]
fn patterns_can_stand_in_patterns() {
    let code = |value| {
        format!(
            "let value: Status? = {value};
             match value {{
                 Option::Some(Status::Running(1..=3)) => {{ 1 }}
                 Some(Status::Running(step) | Status::Failed(\"late\", step)) => {{ step }}
                 Some(_) => {{ 2 }}
                 None => {{ 3 }}
             }}"
        )
    };
    assert_eq!(number(&code("Some(Status::Running(3))")), 1);
    assert_eq!(number(&code("Some(Status::Running(4))")), 4);
    assert_eq!(number(&code("Some(Status::Failed(\"late\", 5))")), 5);
    assert_eq!(number(&code("Some(Status::Failed(\"early\", 5))")), 2);
    assert_eq!(number(&code("null")), 3);
}

#[test]
fn texts_and_numbers_are_matched() {
    let text = "match \"b\" { \"a\" => { 1 } \"b\" => { 2 } _ => { 3 } }";
    assert_eq!(number(text), 2);
    let range = "match 25 { 0 => { 1 } 1..=25 => { 2 } _ => { 3 } }";
    assert_eq!(number(range), 2);
    let above = "match 26 { 0 | 1 => { 1 } 1..=25 => { 2 } other => { other } }";
    assert_eq!(number(above), 26);
}

#[test]
fn if_let_asks_and_binds() {
    let code = "if let Option::Some(it) = half(8) { it } else { 0 }";
    assert_eq!(number(code), 4);
    let code = "if let Some(it) = half(7) { it } else { 9 }";
    assert_eq!(number(code), 9);
    let code = "let mut n = 1; if let Some(it) = half(7) { n = it; } n";
    assert_eq!(number(code), 1);
}

#[test]
fn a_name_of_a_pattern_ends_with_its_way() {
    let code = "let it = 1; if let Some(it) = half(8) { let other = it; } it";
    assert_eq!(number(code), 1);
}

#[test]
fn a_question_mark_hands_on_nothing() {
    assert_eq!(number("quarter(8)!"), 2);
    let code = |of| format!("if let Some(it) = quarter({of}) {{ it }} else {{ -1 }}");
    assert_eq!(number(&code(6)), -1);
    assert_eq!(number(&code(5)), -1);
}

#[test]
fn try_hands_on_the_error() {
    let code = |a, b| {
        format!(
            "match load_both({a}, {b}) {{
                 Result::Ok(sum) => {{ sum }}
                 Result::Err(problem) => {{ problem.code }}
             }}"
        )
    };
    assert_eq!(number(&code(1, 2)), 30);
    assert_eq!(number(&code(1, -2)), -2);
    assert_eq!(number(&code(-1, 2)), -1);
    assert_eq!(number("load(3)!"), 30);
}

#[test]
fn variants_are_compared() {
    let code =
        "let way = Way::Up; if way == Way::Left { 1 } else if way != Way::Up { 2 } else { 3 }";
    assert_eq!(number(code), 3);
}

/// The errors of a function with this code.
fn errors(code: &str) -> String {
    let source = format!(
        "enum Way {{ Left, Right }}
         enum Status {{ Waiting, Running(step: int) }}
         fn main(way: Way, status: Status, maybe: int?) -> int {{ {code} }}"
    );
    compile(&[&source]).expect_err(code).join("; ")
}

#[test]
fn a_match_handles_every_value() {
    let missing = |code: &str, variant: &str| {
        let errors = errors(code);
        assert!(errors.contains(variant), "{code}: {errors}");
    };
    missing("match way { Way::Left => { 1 } }", "Right");
    missing("match maybe { Some(it) => { it } }", "None");
    missing("match maybe { Some(1) => { 1 } None => { 0 } }", "Some");
    missing(
        "match status { Status::Running(1..=3) => { 1 } Status::Waiting => { 0 } }",
        "Running",
    );
}

#[test]
fn mistakes_in_patterns_are_found() {
    errors("match way { Way::Down => { 1 } _ => { 0 } }");
    errors("match way { Status::Waiting => { 1 } _ => { 0 } }");
    errors("match status { Status::Running => { 1 } _ => { 0 } }");
    errors("match status { Status::Running(a, b) => { 1 } _ => { 0 } }");
    errors("match status { Status::Running(a) | Status::Waiting => { 1 } }");
    errors("let it = Status::Running; 1");
    errors("let it = Status::Running(\"a\"); 1");
}
