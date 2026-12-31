//! An entity in a place for a contract runs its own methods.

mod common;

use common::run;
use writ_runtime::Value;

#[test]
fn an_entity_answers_for_its_contract() {
    let source = "
        pub contract Sized { fn size(self) -> int; }
        pub entity Guard { pub n: int = 4, }
        pub entity Dog { pub n: int = 4, }
        impl Sized for Guard { fn size(self) -> int { self.n } }
        impl Sized for Dog { fn size(self) -> int { 10 } }
        fn of(it: Sized) -> int { it.size() }
        fn twice<T: Sized>(it: T) -> int { it.size() * 2 }
        pub fn main() -> int { of(new Guard {}) + of(new Dog {}) + twice(new Dog {}) }
    ";
    assert_eq!(run(&[source], "main"), Value::Int(34));
}
