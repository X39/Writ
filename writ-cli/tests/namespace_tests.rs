//! What a name means inside and outside of namespaces.

mod common;

use common::{compile, run};
use writ_runtime::Value;

#[track_caller]
fn gives(expected: i64, files: &[&str]) {
    assert_eq!(run(files, "main"), Value::Int(expected), "{files:?}");
}

const SURVIVAL: &str = "
    namespace survival {
        pub fn most() -> int { 7 }
        pub enum Taste { Good, Bad }
        pub struct Potion { pub charges: int }
        impl Potion { pub fn left(self) -> int { self.charges + less() } }
        pub fn brew() -> Potion { let made: Potion = new Potion { charges: most() }; made }
        fn less() -> int { most() - 2 }
        pub fn worth(potion: Potion, taste: Taste) -> int {
            match taste { Taste::Good => { potion.left() } Taste::Bad => { 0 } }
        }
        namespace items {
            pub struct Bread { pub weight: int }
            pub fn bake() -> Bread { new Bread { weight: most() + brew().charges } }
        }
    }
";

#[test]
fn a_block_has_everything_a_file_has() {
    gives(
        12,
        &[
            SURVIVAL,
            "pub fn main() -> int { survival::worth(survival::brew(), survival::Taste::Good) }",
        ],
    );
    gives(
        14,
        &[
            SURVIVAL,
            "pub fn main() -> int { survival::items::bake().weight }",
        ],
    );
}

#[test]
fn a_namespace_of_a_file_works_too() {
    let file = "namespace a;
        pub class Pot { pub mut size: int }
        impl Pot { pub fn grow(mut self) { self.size += step(); } }
        fn step() -> int { 2 }
        pub fn make() -> Pot { let mut pot = new Pot { size: 1 }; pot.grow(); pot }";
    gives(3, &[file, "pub fn main() -> int { a::make().size }"]);
    gives(
        3,
        &[file, "namespace a; pub fn main() -> int { make().size }"],
    );
}

#[test]
fn entities_and_contracts_live_in_namespaces() {
    let source = "namespace zoo {
            pub contract Loud { fn volume(self) -> int; }
            pub entity Dog {
                pub mut n: int = 1,
                on create { self.n = base(); }
            }
            fn base() -> int { 5 }
            impl Loud for Dog { fn volume(self) -> int { self.n * 2 } }
            pub fn of<T: Loud>(it: T) -> int { it.volume() }
        }
        pub fn main() -> int { zoo::of(new zoo::Dog {}) }";
    gives(10, &[source]);
}

#[test]
fn using_brings_names() {
    let with = |text: &str| -> &'static str { Box::leak(text.to_string().into_boxed_str()) };
    for main in [
        "using survival; pub fn main() -> int { let p: Potion = brew(); p.left() }",
        "using survival::brew; pub fn main() -> int { brew().left() }",
        "using s = survival; pub fn main() -> int { let p: s::Potion = s::brew(); p.left() }",
        "using make = survival::brew; pub fn main() -> int { make().left() }",
        "namespace game { using survival; pub fn play() -> int { brew().left() } }
         pub fn main() -> int { game::play() }",
    ] {
        gives(12, &[SURVIVAL, with(main)]);
    }
    let nested = "using survival::items; pub fn main() -> int { bake().weight }";
    gives(14, &[SURVIVAL, nested]);
}

#[test]
fn using_brings_variants() {
    let source = "
        enum Way { Left, Right }
        using Way::*;
        fn turn(way: Way) -> int { match way { Left => { 1 } Right => { 2 } } }
        pub fn main() -> int { turn(Left) * 10 + turn(Right) }";
    gives(12, &[source]);
}

#[test]
fn the_nearest_name_counts() {
    let source = "
        pub fn f() -> int { 1 }
        namespace a {
            pub fn f() -> int { 2 }
            pub fn own() -> int { f() }
            pub fn root() -> int { ::f() }
            namespace b { pub fn outer() -> int { f() } }
        }
        pub fn main() -> int { f() * 1000 + a::own() * 100 + a::root() * 10 + a::b::outer() }";
    gives(1212, &[source]);
}

#[test]
fn private_names_of_two_blocks_do_not_mix() {
    let source = "
        namespace a { fn f() -> int { 1 } pub fn g() -> int { f() } }
        namespace b { fn f() -> int { 2 } pub fn g() -> int { f() } }
        pub fn main() -> int { a::g() * 10 + b::g() }";
    gives(12, &[source]);
}

#[test]
fn names_out_of_reach_are_refused() {
    for main in [
        "pub fn main() -> int { brew().left() }",
        "pub fn main() -> int { survival::less() }",
        "using survival; pub fn main() -> int { less() }",
        "using s = survival; pub fn main() -> int { brew().left() }",
        "namespace game { using survival; } pub fn main() -> int { brew().left() }",
        "namespace a { pub fn f() -> int { nonsense } } pub fn main() -> int { 1 }",
        "namespace a { pub fn brew() {} } using a; using survival; pub fn main() { brew(); }",
        "using nowhere::thing; pub fn main() {}",
    ] {
        assert!(compile(&[SURVIVAL, main]).is_err(), "{main}");
    }
    let private = "fn hidden() -> int { 1 }";
    assert!(compile(&[private, "pub fn main() -> int { hidden() }"]).is_err());
}
