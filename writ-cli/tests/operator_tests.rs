//! Operators that a type declares, operators and bounds on `T`, and functions as values.

mod common;

use common::{compile, compile_with, run};
use writ_runtime::Value;

const MONEY: &str = "
    pub struct Money { pub coins: int }
    impl Money {
        operator +(other: Money) -> Money { new Money { coins: self.coins + other.coins } }
        operator +(other: int) -> Money { new Money { coins: self.coins + other } }
        operator -(other: Money) -> Money { new Money { coins: self.coins - other.coins } }
        operator *(by: int) -> int { self.coins * by }
        operator /(by: int) -> int { self.coins / by }
        operator %(by: int) -> int { self.coins % by }
        operator &(other: Money) -> int { self.coins & other.coins }
        operator |(other: Money) -> int { self.coins | other.coins }
        operator -() -> Money { new Money { coins: 0 - self.coins } }
        operator !() -> bool { self.coins == 0 }
        operator <(other: Money) -> bool { self.coins < other.coins }
    }
    pub class Purse { pub mut first: int, pub mut second: int }
    impl Purse {
        operator [](at: int) -> int { if at == 0 { self.first } else { self.second } }
        operator []=(at: int, value: int) {
            if at == 0 { self.first = value; } else { self.second = value; }
        }
    }
    pub class Pair<T> { pub a: T, pub b: T }
    impl<T> Pair<T> { operator [](at: int) -> T { if at == 0 { self.a } else { self.b } } }
    pub fn of(coins: int) -> Money { new Money { coins: coins } }
";

fn main_of(ty: &str, body: &str) -> Value {
    let main = format!("pub fn main() -> {ty} {{ {body} }}");
    run(&[MONEY, &main], "main")
}

fn int(body: &str) -> i64 {
    match main_of("int", body) {
        Value::Int(value) => value,
        other => panic!("{body} gives {other:?}"),
    }
}

fn is(body: &str) -> bool {
    match main_of("bool", body) {
        Value::Bool(value) => value,
        other => panic!("{body} gives {other:?}"),
    }
}

fn refused(source: &str) -> String {
    compile(&[MONEY, source])
        .expect_err("the program has an error")
        .join("\n")
}

#[test]
fn operators_of_a_type_are_called() {
    assert_eq!(int("let sum = of(2) + of(3); sum.coins"), 5);
    assert_eq!(int("let sum = of(2) + 40; sum.coins"), 42);
    assert_eq!(int("let mut sum = of(2); sum += of(5); sum.coins"), 7);
    assert_eq!(int("(of(9) - of(2)).coins"), 7);
    assert_eq!(int("of(9) * 2 + of(9) / 2 + of(9) % 5"), 26);
    assert_eq!(int("(of(6) & of(3)) * 10 + (of(6) | of(3))"), 27);
    assert_eq!(int("(-of(4)).coins"), -4);
    assert!(is("!of(0)"));
}

#[test]
fn an_order_gives_all_four_comparisons() {
    for (a, b) in [(1, 2), (2, 2), (3, 2)] {
        assert_eq!(is(&format!("of({a}) < of({b})")), a < b);
        assert_eq!(is(&format!("of({a}) > of({b})")), a > b);
        assert_eq!(is(&format!("of({a}) <= of({b})")), a <= b);
        assert_eq!(is(&format!("of({a}) >= of({b})")), a >= b);
    }
    assert!(is("\"apple\" < \"pear\""));
    assert!(!is("\"pear\" <= \"apple\""));
}

#[test]
fn places_of_a_type_are_read_and_written() {
    let body = "let mut purse = new Purse { first: 1, second: 2 };
        purse[0] = 5; purse[1] += 4; purse[0] * 10 + purse[1]";
    assert_eq!(int(body), 56);
    let body = "let pair = new Pair<Money> { a: of(1), b: of(2) }; pair[1].coins";
    assert_eq!(int(body), 2);
    let fixed = "pub fn main() { let purse = new Purse { first: 1, second: 2 }; purse[0] = 5; }";
    assert!(refused(fixed).contains("mut"), "{}", refused(fixed));
    let missing = "pub fn main() { let mut pair = new Pair<int> { a: 1, b: 2 }; pair[0] = 5; }";
    refused(missing);
    refused("pub fn main() -> int { let one = of(1); one[0] }");
}

#[test]
fn operators_that_a_type_does_not_have_are_errors() {
    refused("pub fn main() { let pair = new Pair<int> { a: 1, b: 2 }; pair < pair; }");
    refused("pub fn main() { of(1) + \"x\"; }");
    refused("pub fn main() { false < true; }");
    refused("fn f<T>(a: T, b: T) -> T { a + b }");
}

#[test]
fn bounds_give_operators_to_a_type_parameter() {
    let source = "
        fn sum<T: Add<T, T>>(a: T, b: T) -> T { a + b }
        fn larger<T: Ord<T>>(a: T, b: T) -> T { if a < b { b } else { a } }
        fn at<T: Index<int, int>>(from: T, place: int) -> int { from[place] }
        fn both<T: Add<T, T> + Ord<T>>(a: T, b: T) -> T { sum(larger(a, b), b) }
        fn text<T: Into<string>>(it: T) -> string { \"it\" }
        pub fn numbers() -> int { sum(1, 2) * 100 + larger(3, 4) * 10 + both(1, 2) }
        pub fn texts() -> string { sum(\"a\", \"b\") + larger(\"a\", \"c\") + text(1) }
        pub fn own() -> int { larger(of(3), of(4)).coins + at(new Purse { first: 7, second: 8 }, 1) }
    ";
    assert_eq!(run(&[MONEY, source], "numbers"), Value::Int(344));
    assert_eq!(run(&[MONEY, source], "own"), Value::Int(12));
    let check = "pub fn main() -> bool { texts() == \"abcit\" }";
    assert_eq!(run(&[MONEY, source, check], "main"), Value::Bool(true));
    let source =
        "fn larger<T: Ord<T>>(a: T, b: T) -> T { a } pub fn main() { larger(true, false); }";
    assert!(refused(source).contains("Ord"));
    // It makes no difference who names the type.
    let larger = "fn larger<T: Ord<T>>(a: T, b: T) -> T { if a < b { b } else { a } }";
    let source = format!("{larger} pub fn main() -> int {{ larger<int>(3, 4) }}");
    assert_eq!(run(&[&source], "main"), Value::Int(4));
    let source = format!("{larger} pub fn main() {{ larger<bool>(true, false); }}");
    assert!(refused(&source).contains("Ord"));
}

#[test]
fn a_contract_can_ask_for_operators() {
    let contract = "
        pub contract Weight { operator <(other: Weight) -> bool; fn a(self) -> int; fn b(self) -> int; }
        pub class Stone { pub grams: int }
        impl Weight for Stone {
            fn b(self) -> int { 2 }
            fn a(self) -> int { self.grams }
            operator <(other: Weight) -> bool { self.grams < other.a() }
        }
    ";
    let source = "
        fn lighter(a: Weight, b: Weight) -> int { if a < b { a.a() * 10 + a.b() } else { 0 } }
        pub fn main() -> int { lighter(new Stone { grams: 3 }, new Stone { grams: 5 }) }
    ";
    assert_eq!(run(&[contract, source], "main"), Value::Int(32));
    let library = compile(&[contract]).unwrap();
    compile_with(&[source], &[&library]).unwrap();
    let source = "
        pub contract Weight { operator <(other: Weight) -> bool; }
        pub class Air {} impl Weight for Air {}
    ";
    assert!(refused(source).contains("incomplete"));
}

#[test]
fn functions_are_values() {
    let source = "
        fn five() -> int { 5 }
        fn add(a: int, b: int) -> int { a + b }
        fn same<T>(it: T) -> T { it }
        fn call(f: fn() -> int) -> int { f() }
        fn pick() -> fn(int, int) -> int { add }
        pub fn main() -> int {
            let f = five;
            let g = pick();
            let h: fn(int) -> int = same;
            f() + call(five) * 10 + g(1, 2) * 100 + h(4) * 1000 + tools::one() * 10000
        }
    ";
    let tools = "namespace tools; pub fn one() -> int { let f = tools::two; f() - 1 } pub fn two() -> int { 2 }";
    assert_eq!(run(&[source, tools], "main"), Value::Int(14355));
    let source = "extern fn shake(by: int); pub fn main() { let f = shake; }";
    assert!(refused(source).contains("shake"));
}
