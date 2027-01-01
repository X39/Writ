//! What a lambda takes from the code around it (spec 1.13.4.4, 2.9.3): a `let` by value,
//! and a `let mut` as the variable itself.

mod common;

use common::{Host, compile, load};
use writ_runtime::Value;

fn run(source: &str) -> (Value, Vec<i64>) {
    let source = format!("extern fn tell(number: int);\n{source}");
    let mut runtime: writ_runtime::Runtime<Host> = load(&[&source]);
    let main = runtime.find_method("main").unwrap();
    let value = runtime.call_sync(main, vec![]);
    let value = value.unwrap_or_else(|crash| panic!("{}", crash.message));
    (value, runtime.host().numbers.clone())
}

fn number(source: &str) -> i64 {
    match run(source).0 {
        Value::Int(number) => number,
        other => panic!("{other:?}"),
    }
}

/// The example of the spec.
#[test]
fn a_change_inside_is_seen_outside() {
    let source = "pub fn main() -> int {
        let bonus = 10;
        let mut count = 0;
        let process = fn(x: int) -> int { count += 1; x + bonus + count };
        let first = process(10);
        let second = process(10);
        return first * 10000 + second * 100 + count;
    }";
    assert_eq!(number(source), 21 * 10000 + 22 * 100 + 2);
}

#[test]
fn a_change_outside_is_seen_inside() {
    let source = "pub fn main() -> int {
        let mut count = 1;
        let read = fn() -> int { count };
        count = 5;
        let before = read();
        count += 2;
        return before * 10 + read();
    }";
    assert_eq!(number(source), 57);
}

#[test]
fn two_lambdas_share_a_variable() {
    let source = "pub fn main() -> int {
        let mut count = 0;
        let add = fn(by: int) { count += by; };
        let double = fn() { count = count * 2; };
        add(3); double(); add(1);
        return count;
    }";
    assert_eq!(number(source), 7);
}

#[test]
fn a_variable_outlives_its_function() {
    let source = "
        fn counter() -> fn() -> int {
            let mut count = 0;
            return fn() -> int { count += 1; count };
        }
        pub fn main() -> int {
            let first = counter();
            let second = counter();
            first(); first();
            return first() * 10 + second();
        }";
    assert_eq!(number(source), 31);
}

#[test]
fn each_round_of_a_loop_has_its_own_variable() {
    let source = "pub fn main() -> int {
        let mut all = [fn() -> int { 0 }];
        for number in 1..4 {
            let mut own = number * 10;
            all.resize(all.len() + 1); all[all.len() - 1] = fn() -> int { own += 1; own };
            own += 5;
        }
        let mut at = 0;
        while at < 3 {
            let mut own = at;
            all.resize(all.len() + 1); all[all.len() - 1] = fn() -> int { own += 100; own };
            at += 1;
        }
        all[1]();
        return all[1]() * 1000000 + all[2]() * 1000 + all[3]() + all[6]();
    }";
    assert_eq!(number(source), 17 * 1000000 + 26 * 1000 + 36 + 102);
}

#[test]
fn a_struct_is_shared_too() {
    let source = "
        struct Point { mut x: int, mut y: int }
        impl Point { fn move_by(mut self, by: int) { self.x += by; } }
        pub fn main() -> int {
            let mut point = new Point { x: 1, y: 2 };
            let copy = point;
            let change = fn() { point.x += 10; point.move_by(100); };
            change();
            point.y = 7;
            let read = fn() -> int { point.x * 10 + point.y };
            let before = read();
            point = new Point { x: 3, y: 4 };
            change();
            return before * 100000 + point.x * 10 + copy.x;
        }";
    assert_eq!(number(source), 1117 * 100000 + 1130 + 1);
}

/// A `let` of a struct is a copy that nobody changes.
#[test]
fn a_let_is_taken_by_value() {
    let source = "
        struct Point { mut x: int }
        pub fn main() -> int {
            let mut point = new Point { x: 1 };
            let fixed = point;
            let read = fn() -> int { fixed.x };
            point.x = 5;
            return read();
        }";
    assert_eq!(number(source), 1);
}

#[test]
fn a_lambda_in_a_lambda_shares_the_variable() {
    let source = "pub fn main() -> int {
        let mut count = 0;
        let step = 3;
        let outer = fn() {
            let inner = fn() { count += step; };
            inner(); inner();
        };
        outer();
        count += 1;
        return count;
    }";
    assert_eq!(number(source), 7);
}

#[test]
fn names_in_a_lambda_can_hide_the_variable() {
    let source = "pub fn main() -> int {
        let mut count = 1;
        let other = fn(count: int) -> int { count + 1 };
        let own = fn() -> int { let mut count = 50; count += 1; count };
        let both = fn() -> int {
            count += 1;
            if true { let mut count = 500; count += 1; }
            count
        };
        return other(5) * 10000 + own() * 100 + both() * 10 + count;
    }";
    assert_eq!(number(source), 60000 + 5100 + 20 + 2);
}

/// The variable stays the same one while its function waits and while another task runs.
#[test]
fn a_task_can_change_the_variable() {
    let source = "
        fn work(step: fn()) { step(); step(); }
        pub fn main() -> int {
            let mut count = 1;
            let step = fn() { count = count * 3; };
            join spawn work(step);
            let mut done = 0;
            defer { tell(done); }
            let finish = fn() { done = count; };
            finish();
            return count;
        }";
    assert_eq!(run(source), (Value::Int(9), vec![9]));
}

#[test]
fn every_kind_of_use_reaches_the_variable() {
    let source = "
        class Box { mut value: int }
        fn twice(number: int) -> int { number * 2 }
        pub fn main() -> int {
            let mut list: int[] = [1];
            let mut maybe: int? = null;
            let mut text = \"a\";
            let mut box = new Box { value: 1 };
            let change = fn() {
                list.resize(list.len() + 1); list[list.len() - 1] = 2; list[0] = 5;
                maybe = Option::Some(list.len());
                text += \"b\";
                box = new Box { value: 8 };
                box.value += 1;
            };
            change();
            let mut sum = 0;
            let add = fn(by: int) { sum += by; };
            for one in list { add(one); }
            if let Option::Some(found) = maybe { add(found * 10); }
            while sum < 30 { add(1); }
            if $\"{text}!\" == \"ab!\" { add(100); }
            match maybe { Option::Some(found) => { add(twice(found) * 1000); } Option::None => {} }
            return sum + box.value * 100000;
        }";
    assert_eq!(number(source), 904130);
}

#[test]
fn a_method_can_give_its_variables_to_a_lambda() {
    let source = "
        class Shop { mut gold: int }
        impl Shop {
            fn earn(mut self, times: int) -> int {
                let mut earned = 0;
                let step = fn(by: int) { earned += by; };
                for one in 0..times { step(5); }
                self.gold += earned;
                return earned;
            }
        }
        pub fn main() -> int {
            let mut shop = new Shop { gold: 1 };
            shop.earn(3);
            return shop.gold;
        }";
    assert_eq!(number(source), 16);
}

#[test]
fn a_lambda_can_use_self() {
    let source = "
        class Shop { mut gold: int, name: string }
        impl Shop {
            fn later(mut self, by: int) -> fn() {
                return fn() { let again = fn() { self.gold += by; }; again(); again(); };
            }
        }
        struct Point { mut x: int }
        impl Point {
            fn step(mut self) -> int { let go = fn() { self.x += 1; }; go(); go(); return self.x; }
            fn reader(self) -> fn() -> int { return fn() -> int { self.x }; }
        }
        pub fn main() -> int {
            let mut shop = new Shop { gold: 1, name: \"a\" };
            let later = shop.later(10);
            later();
            let mut point = new Point { x: 5 };
            let read = point.reader();
            let stepped = point.step();
            return shop.gold * 1000 + stepped * 100 + point.x * 10 + read();
        }";
    assert_eq!(number(source), 21 * 1000 + 700 + 70 + 5);
}

/// What a lambda takes by value is no variable that it could change.
#[test]
fn a_let_cannot_be_changed_inside() {
    let source = "pub fn main() { let count = 0; let step = fn() { count += 1; }; }";
    let errors = compile(&[source]).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:?}");
}
