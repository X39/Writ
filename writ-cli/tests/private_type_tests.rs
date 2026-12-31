//! Types and contracts without `pub` can do whatever public ones can, in their file.

mod common;

use common::run;
use writ_runtime::Value;

#[test]
fn private_types_have_methods() {
    let source = "
        struct Pair { a: int, b: int }
        impl Pair { fn sum(self) -> int { self.a + self.b } }

        class Box { mut held: int }
        impl Box { fn add(mut self, more: int) { self.held = self.held + more; } }

        enum Way { Left, Right }
        impl Way {
            fn sign(self) -> int { -1 }
        }

        pub fn main() -> int {
            let pair = new Pair { a: 1, b: 2 };
            let mut held = new Box { held: 10 };
            held.add(pair.sum());
            let way = Way::Left;
            return held.held * way.sign();
        }
    ";
    assert_eq!(run(&[source], "main"), Value::Int(-13));
}

#[test]
fn private_generic_types_have_methods() {
    let source = "
        class Holder<T> { held: T }
        impl<T> Holder<T> { fn get(self) -> T { self.held } }

        pub fn main() -> int {
            let mut holder = new Holder<int> { held: 7 };
            return holder.get();
        }
    ";
    assert_eq!(run(&[source], "main"), Value::Int(7));
}

#[test]
fn private_contracts_can_be_implemented_and_required() {
    let source = "
        contract Measured { fn size(self) -> int; }
        struct Plank { length: int }
        impl Measured for Plank { fn size(self) -> int { self.length } }

        fn twice<T: Measured>(it: T) -> int { 2 }
        fn size_of(it: Measured) -> int { it.size() }

        pub fn main() -> int {
            let plank = new Plank { length: 4 };
            return twice(plank) * plank.size() * size_of(plank);
        }
    ";
    assert_eq!(run(&[source], "main"), Value::Int(32));
}

#[test]
fn files_can_have_private_things_with_the_same_name() {
    let first = "
        struct Thing { a: int }
        impl Thing { fn value(self) -> int { self.a } }
        enum Way { On, Off }
        fn help(thing: Thing) -> int { thing.value() }
        pub fn first() -> int {
            let way = Way::On;
            help(new Thing { a: 3 })
        }
    ";
    let second = "
        struct Thing { b: int, c: int }
        impl Thing { fn value(self) -> int { self.b * self.c } }
        enum Way { Up, Down }
        fn help(thing: Thing) -> int { thing.value() + 1 }
        pub fn second() -> int {
            let way = Way::Down;
            help(new Thing { b: 5, c: 6 })
        }
    ";
    assert_eq!(run(&[first, second], "first"), Value::Int(3));
    assert_eq!(run(&[first, second], "second"), Value::Int(31));
}
