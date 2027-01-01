//! The code of lifecycle hooks is compiled and runs.

mod common;

use common::{compile, compile_with, load};
use writ_runtime::RuntimeBuilder;

/// The numbers that the host got while `main` ran.
fn numbers(source: &str) -> Vec<i64> {
    let mut runtime = load(&[source]);
    let main = runtime.find_method("main").unwrap();
    if let Err(crash) = runtime.call_sync(main, vec![]) {
        panic!("{}", crash.format_stacktrace());
    }
    runtime.host().numbers.clone()
}

#[test]
fn hooks_of_an_entity_run() {
    let source = "
        extern fn tell(number: int);
        pub entity Guard {
            pub mut health: int = 10,
            on create { self.health = self.health + 1; tell(self.health); }
            on destroy { tell(self.health * 2); }
        }
        pub fn main() {
            let mut guard = new Guard {};
            tell(1);
            Entity.destroy(guard);
            tell(2);
        }
    ";
    assert_eq!(numbers(source), [11, 1, 22, 2]);
}

#[test]
fn hook_on_create_of_a_class_runs() {
    let source = "
        extern fn tell(number: int);
        pub class Merchant {
            pub mut gold: int,
            on create { self.gold = self.gold * 2; }
        }
        pub fn main() { let mut one = new Merchant { gold: 4 }; tell(one.gold); }
    ";
    assert_eq!(numbers(source), [8]);
}

#[test]
fn hook_on_create_of_a_generic_class_runs() {
    let source = "
        extern fn tell(number: int);
        class Holder<T> {
            held: T,
            mut made: int = 0,
            on create { let held: T = self.held; self.made = self.made + 5; }
        }
        pub fn main() { let mut one = new Holder<string> { held: \"a\" }; tell(one.made); }
    ";
    assert_eq!(numbers(source), [5]);
}

#[test]
fn hook_on_create_of_a_class_of_another_module_runs() {
    let library = "
        pub class Merchant {
            pub mut gold: int,
            on create { self.gold = self.gold * 2; }
        }
    ";
    let library = compile(&[library]).unwrap();
    let source = "
        extern fn tell(number: int);
        pub fn main() { let mut one = new Merchant { gold: 4 }; tell(one.gold); }
    ";
    let program = compile_with(&[source], &[&library]).expect("the program compiles");
    let builder = RuntimeBuilder::new(program).with_library(library);
    let mut runtime = builder.with_host(common::Host::default()).build().unwrap();
    let main = runtime.find_method("main").unwrap();
    assert!(runtime.call_sync(main, vec![]).is_ok());
    assert_eq!(runtime.host().numbers, [8]);
}

#[test]
fn a_hook_can_use_methods_and_functions_as_values() {
    let source = "
        extern fn tell(number: int);
        pub entity Guard {
            pub mut health: int = 10,
            fn heal(mut self, by: int) { self.health = self.health + by; }
            on create {
                let double = fn(number: int) -> int { number * 2 };
                self.heal(double(4));
            }
        }
        pub fn main() {
            let triple = fn(number: int) -> int { number * 3 };
            let mut guard = new Guard {};
            tell(guard.health);
            tell(triple(5));
        }
    ";
    assert_eq!(numbers(source), [18, 15]);
}

#[test]
fn a_method_with_the_name_of_a_hook_is_none() {
    let source = "
        extern fn tell(number: int);
        pub entity Guard { pub fn on_create(self) { tell(1); } }
        pub class Merchant { pub gold: int }
        impl Merchant { pub fn on_create(self) { tell(2); } }
        pub fn main() {
            let mut guard = new Guard {};
            let mut one = new Merchant { gold: 1 };
            tell(3);
            guard.on_create();
            one.on_create();
        }
    ";
    assert_eq!(numbers(source), [3, 1, 2]);
}

#[test]
fn a_hook_and_a_method_of_that_name_are_two_things() {
    let source = "
        extern fn tell(number: int);
        pub class Merchant {
            pub gold: int,
            on create { tell(self.gold); }
        }
        impl Merchant { pub fn on_create(self) { tell(100); } }
        pub fn main() { let mut one = new Merchant { gold: 1 }; one.on_create(); }
    ";
    assert_eq!(numbers(source), [1, 100]);
}

#[test]
fn hooks_cannot_be_called() {
    let source = "
        pub class Merchant { pub gold: int, on create { } }
        pub fn main() { let mut one = new Merchant { gold: 1 }; one.on_create(); }
    ";
    assert!(compile(&[source]).is_err());
}

#[test]
fn mistakes_in_hooks_are_found() {
    for source in [
        "pub entity Guard { on create { let a = missing; } }",
        "pub class Merchant { on create { let a = missing; } }",
        "pub entity Guard { on interact(who: Missing) { } }",
    ] {
        let errors = compile(&[source]).expect_err("the name does not exist");
        let found = errors
            .iter()
            .any(|error| error.to_lowercase().contains("missing"));
        assert!(found, "{source}: {errors:?}");
    }
}

#[test]
fn only_types_that_have_a_hook_accept_it() {
    for (source, fits) in [
        (
            "class A { on create { } on finalize { } on serialize { } on deserialize { } }",
            true,
        ),
        ("class A { on interact { } }", false),
        ("class A { on destroy { } }", false),
        ("class A { on lunch { } }", false),
        ("struct A { a: int, on serialize { } }", false),
        ("struct A { a: int, on deserialize { } }", false),
        ("struct A { a: int, on create { } }", false),
    ] {
        assert_eq!(compile(&[source]).is_ok(), fits, "{source}");
    }
}

#[test]
fn a_type_has_each_hook_only_once() {
    for (code, hook) in [
        (
            "class One { on create {} on finalize {} on create {} }",
            "on create",
        ),
        (
            "entity One { on destroy {} on create {} on destroy {} }",
            "on destroy",
        ),
        (
            "entity One { on interact(who: Entity) {} on interact(who: Entity) {} }",
            "on interact",
        ),
    ] {
        let errors = compile(&[code]).expect_err(code);
        assert_eq!(
            errors,
            [format!("duplicate definition of `{hook}`")],
            "{code}"
        );
    }
}
