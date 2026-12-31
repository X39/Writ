//! A crash names the line where it happened, and in the callers the line of the call.

mod common;

use writ_runtime::Value;

const SOURCE: &str = "\
pub fn inner(n: int) -> int {
    let a = 1;
    let b = 10 / n;
    let c = 2;
    return b;
}
pub fn outer() -> int {
    let zero = 0;
    let x = inner(zero);
    let y = 3;
    return x;
}
pub fn deferred() {
    defer { let a = 1; }
    let list: int[] = [1];
    let b = list[5];
    let c = 2;
}
";

fn lines(function: &str) -> Vec<(String, u32)> {
    lines_in(&[SOURCE], function)
}

fn lines_in(sources: &[&str], function: &str) -> Vec<(String, u32)> {
    let mut runtime = common::load(sources);
    let method = runtime.find_method(function).unwrap();
    let crash = runtime.call_sync(method, vec![]).unwrap_err();
    let frames = crash.stack_trace.into_iter();
    frames
        .map(|frame| (frame.method_name, frame.line))
        .collect()
}

#[test]
fn frames_name_the_line_of_the_crash_and_of_the_calls() {
    let expected = [("inner".to_string(), 3), ("outer".to_string(), 9)];
    assert_eq!(lines("outer"), expected);
}

#[test]
fn a_crash_with_a_defer_names_its_line() {
    assert_eq!(lines("deferred"), [("deferred".to_string(), 16)]);
}

#[test]
fn a_crash_at_the_first_instruction_names_its_line() {
    let source = "pub fn main(list: int[]) -> int {\n    list[3]\n}\n";
    let mut runtime = common::load(&[source]);
    let method = runtime.find_method("main").unwrap();
    let crash = runtime.call_sync(method, vec![Value::Void]).unwrap_err();
    assert_eq!(crash.stack_trace[0].line, 2);
}

#[test]
fn lines_are_those_of_the_own_file() {
    let first = "pub fn a() {}\n\n\n\n\n\n";
    let second = "\n\npub fn main() -> int {
    let divide = fn(n: int) -> int {
        1 / n
    };
    return divide(0);
}
pub fn direct(n: int) -> int {

    1 / n
}
pub fn indirect() -> int {
    direct(0)
}
";
    let of = |function| {
        let lines = lines_in(&[first, second], function).into_iter();
        lines.map(|(_, line)| line).collect::<Vec<_>>()
    };
    assert_eq!(of("indirect"), [11, 14]);
    assert_eq!(of("main"), [5, 7]);
}
