//! The default of a field is a method of its own, which every construction calls.

mod common;

use common::{compile, compile_with, run};
use writ_module::Module;
use writ_module::heap::read_string;
use writ_runtime::{RuntimeBuilder, Value};

const TYPES: &str = "
    global mut made: int = 0;
    fn next() -> int { made += 1; made }
    fn seven() -> int { 7 }
    pub struct Spot { pub x: int = next(), pub y: int = seven() * 2 }
    pub class Count { pub mut n: int = 0 }
    pub class Bag<T> {
        pub mut items: T[] = [],
        pub mut count: Count = new Count {},
        pub best: T? = null,
        pub size: int? = Some(3),
        pub place: Spot = new Spot { x: 1 },
        pub grow: fn(int) -> int = fn(a: int) -> int { a + seven() },
    }
    pub entity Guard { health: int = 100, name: string = \"Bo\" + \"b\" }
";

#[test]
fn a_left_out_field_gets_a_new_value_each_time() {
    let main = "pub fn main() -> int {
        let a = new Spot {}; let b = new Spot { y: 1 }; let c = new Spot { x: 50 };
        a.x * 1000 + b.x * 100 + c.x + c.y + next()
    }";
    assert_eq!(
        run(&[&TYPES.replace("fn next", "pub fn next"), main], "main"),
        Value::Int(1267)
    );
    let main = "pub fn main() -> int {
        let mut a = new Bag<string> {}; let b = new Bag<string> {}; let g = new Guard {};
        a.count.n = 2;
        let mut sum = a.count.n * 10 + b.count.n + b.items.len() + b.place.y;
        if a.best == null && a.size == Some(3) { sum += 100; }
        if g.health == 100 && g.name == \"Bob\" { sum += 1000; }
        sum + (a.grow)(1)
    }";
    assert_eq!(run(&[TYPES, main], "main"), Value::Int(1142));
}

#[test]
fn a_type_of_a_library_brings_its_defaults() {
    let library = compile(&[TYPES]).unwrap();
    let source = "pub fn main() -> int {
        let spot = new Spot {}; let bag = new Bag<int> {}; let guard = new Guard {};
        let mut sum = spot.x + spot.y + bag.items.len() + (bag.grow)(3) + guard.health;
        if bag.size == Some(3) { sum += 1000; }
        sum
    }";
    let module = compile_with(&[source], &[&library]).unwrap();
    let mut runtime = RuntimeBuilder::new(module)
        .with_library(library)
        .with_host(common::Host::default())
        .build()
        .unwrap();
    let main = runtime.find_method("main").unwrap();
    assert_eq!(runtime.call_sync(main, vec![]).unwrap(), Value::Int(1125));
}

/// The type and the name of each field with the name of its method.
fn defaults(module: &Module) -> Vec<(String, String, String)> {
    let text = |at| read_string(&module.string_heap, at).unwrap().to_string();
    let mut all = Vec::new();
    for (at, ty) in module.type_defs.iter().enumerate() {
        for field in &module.field_defs[module.type_field_range(at)] {
            assert_eq!(field.init.is_null(), field.flags & 2 == 0);
            if let Some(row) = field.init.row_index() {
                let method = &module.method_defs[row as usize - 1];
                assert_eq!(method.param_count, 0);
                all.push((text(ty.name), text(field.name), text(method.name)));
            }
        }
    }
    all
}

#[test]
fn the_module_names_the_method_of_each_default() {
    let source = "
        extern component Health { pub current: int = 80 + 1, pub max: int }
        extern component Light { pub strength: float = 0.5, pub lit: bool }
        pub struct Spot { pub x: int, pub y: int = 1 }
    ";
    let module = compile(&[source]).unwrap();
    let wanted = [
        ("Health", "current", "default current"),
        ("Light", "strength", "default strength"),
        ("Spot", "y", "default y"),
    ];
    let mut found = defaults(&module);
    found.sort();
    let wanted = wanted.map(|(a, b, c)| (a.to_string(), b.to_string(), c.to_string()));
    assert_eq!(found, wanted);
}

#[test]
fn a_wrong_default_is_an_error_where_it_stands() {
    for source in [
        "pub struct Spot { pub x: int = \"a\" }",
        "extern component Health { pub current: int = missing }",
        "pub entity Guard { name: string = 5 }",
        "pub class Bag<T> { pub best: T = 5 }",
    ] {
        assert_eq!(
            compile(&[source]).err().map(|all| all.len()),
            Some(1),
            "{source}"
        );
    }
}
