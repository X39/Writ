//! The methods that stand in an entity can be called like those of an impl block.

mod common;

use common::{compile, compile_with, run};
use writ_runtime::{RuntimeBuilder, Value};

const GUARD: &str = "
    pub entity Guard {
        pub mut health: int = 10,
        pub fn hurt(mut self, by: int) -> int {
            self.health = self.health - by;
            return self.health;
        }
        pub fn hurt_twice(mut self, by: int) -> int {
            self.hurt(by);
            return self.hurt(by);
        }
    }
";

#[test]
fn methods_of_an_entity_can_be_called() {
    let source =
        "pub fn main() -> int { let mut guard = new Guard {}; return guard.hurt_twice(3); }";
    assert_eq!(run(&[GUARD, source], "main"), Value::Int(4));
}

#[test]
fn private_entities_with_the_same_name_keep_their_methods() {
    let first = "
        entity Thing { fn value(self) -> int { return 1; } }
        pub fn first() -> int { let it = new Thing {}; return it.value(); }
    ";
    let second = "
        entity Thing { fn value(self) -> int { return 2; } }
        pub fn second() -> int { let it = new Thing {}; return it.value(); }
    ";
    assert_eq!(run(&[first, second], "first"), Value::Int(1));
    assert_eq!(run(&[first, second], "second"), Value::Int(2));
}

#[test]
fn mistakes_in_methods_of_an_entity_are_found() {
    let source = "pub entity Guard { fn wrong(self) -> int { return missing; } }";
    let errors = compile(&[source]).expect_err("the name does not exist");
    assert!(
        errors.iter().any(|error| error.contains("missing")),
        "{errors:?}"
    );
}

#[test]
fn methods_of_an_entity_belong_to_its_type() {
    let module = compile(&[GUARD]).unwrap();
    let names = module.type_method_indices(0).into_iter().map(|index| {
        writ_module::heap::read_string(&module.string_heap, module.method_defs[index].name).unwrap()
    });
    // The default of its field is a method, too.
    let wanted = ["hurt", "hurt_twice", "default health"];
    assert_eq!(names.collect::<Vec<_>>(), wanted);
}

#[test]
fn methods_of_an_entity_of_another_module_can_be_called() {
    let library = compile(&[GUARD]).unwrap();
    let source = "pub fn main() -> int { let mut guard = new Guard { health: 10 }; return guard.hurt_twice(2); }";
    let program = compile_with(&[source], &[&library]).expect("the program compiles");
    let builder = RuntimeBuilder::new(program).with_library(library);
    let mut runtime = builder.with_host(common::Host::default()).build().unwrap();
    let main = runtime.find_method("main").unwrap();
    assert_eq!(runtime.call_sync(main, vec![]).ok(), Some(Value::Int(6)));
}
