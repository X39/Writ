//! A value of type `T: Contract` has the methods of the contract.

mod common;

use common::{compile, run};
use writ_runtime::Value;

const TYPES: &str = "
    pub contract Measured { fn size(self) -> int; fn grow(mut self, by: int); }
    pub contract Named { fn name(self) -> string; }
    pub contract Holds<V> { fn held(self) -> V; }
    pub struct Plank { pub length: int }
    impl Measured for Plank {
        fn size(self) -> int { self.length }
        fn grow(mut self, by: int) {}
    }
    pub class Tree { pub mut height: int, pub kind: Kind }
    impl Measured for Tree {
        fn size(self) -> int { self.height }
        fn grow(mut self, by: int) { self.height += by; }
    }
    impl Named for Tree { fn name(self) -> string { \"tree\" } }
    pub enum Kind { Oak, Pine }
    impl Named for Kind {
        fn name(self) -> string { match self { Kind::Oak => { \"oak\" } Kind::Pine => { \"pine\" } } }
    }
    pub class Box { pub value: int }
    impl Holds<int> for Box { fn held(self) -> int { self.value } }
";

#[test]
fn methods_of_the_contract_are_called() {
    let source = "
        fn twice<T: Measured>(it: T) -> int { it.size() * 2 }
        fn first<T: Measured + Named>(it: T) -> int { if it.name() == \"tree\" { it.size() } else { 0 } }
        fn name_of<T: Named>(it: T) -> string { it.name() }
        fn open<V, T: Holds<V>>(it: T, other: V) -> V { it.held() }
        pub fn main() -> int {
            let tree = new Tree { height: 5, kind: Kind::Pine };
            let mut sum = twice(new Plank { length: 4 }) + first(tree) * 100;
            if name_of(tree.kind) == \"pine\" { sum += 1000; }
            return sum + open(new Box { value: 2 }, 1) * 10000;
        }
    ";
    assert_eq!(run(&[TYPES, source], "main"), Value::Int(21508));
}

#[test]
fn methods_see_the_bounds_of_their_type() {
    let source = "
        pub class Shelf<T: Measured> { pub it: T }
        impl<T: Measured> Shelf<T> { pub fn size(self) -> int { self.it.size() } }
        pub fn main() -> int { new Shelf<Plank> { it: new Plank { length: 3 } }.size() }
    ";
    assert_eq!(run(&[TYPES, source], "main"), Value::Int(3));
}

#[test]
fn other_methods_are_refused() {
    let without_bound = "fn f<T>(it: T) -> int { it.size() }";
    let other_method = "fn f<T: Measured>(it: T) -> string { it.name() }";
    let not_mutable = "fn f<T: Measured>(it: T) { it.grow(1); }";
    for source in [without_bound, other_method, not_mutable] {
        assert!(compile(&[TYPES, source]).is_err(), "{source}");
    }
}
