//! Entities with type parameters (spec 1.15.1.1, 2.14.4): the type arguments belong to the
//! type, for scripts and for the host.

mod common;

use common::{Host, compile, compile_with};
use writ_runtime::{EntityType, FullType, Runtime, RuntimeBuilder, Value};

fn load(source: &str) -> Runtime<Host> {
    let module = compile(&[source]).unwrap_or_else(|errors| panic!("{errors:?}"));
    let builder = RuntimeBuilder::new(module).with_host(Host::default());
    builder.with_gc().build().expect("the module loads")
}

fn run(runtime: &mut Runtime<Host>, function: &str, args: &[Value]) -> Result<Value, String> {
    let method = runtime
        .find_method(function)
        .expect("the function is there");
    let result = runtime.call_sync(method, args.to_vec());
    result.map_err(|crash| crash.message)
}

const TYPES: &str = "
    pub extern component Health { pub mut current: int = 80, pub max: int = 90 }
    pub class Wolf { pub age: int = 4 }
    pub class Deer { pub age: int = 6 }
    pub contract Counted { fn count(self) -> int; }
    pub entity Spawner<T> {
        pub mut most: int = 3,
        pub mut made: T[] = [],
        use Health { max: 70 },
        pub fn has_room(self) -> bool { self.made.len() < self.most }
        pub fn add(mut self, one: T) -> T {
            let count = self.made.len();
            if count == 0 { self.made = [one]; } else { self.made.resize(count + 1); }
            self.made[count] = one;
            return one;
        }
        on create { self.most = self.most + 1; }
    }
    pub fn wolves() -> Spawner<Wolf>[] { return Entity.findAll<Spawner<Wolf>>(); }
";

const MAIN: &str = "
    pub fn main() -> int {
        let mut wolves = new Spawner<Wolf> { most: 1 };
        let mut deer = new Spawner<Deer> {};
        let age = wolves.add(new Wolf {}).age;
        wolves.add(new Wolf {});
        if wolves.has_room() || !deer.has_room() || age != 4 { return 1; }
        let found = Entity.findAll<Spawner<Wolf>>();
        if found.len() != 1 || found[0] != wolves || wolves()[0] != wolves { return 2; }
        if Entity.findAll<Entity>().len() != 2 { return 3; }
        if Entity.getOrCreate<Spawner<Deer>>() != deer { return 4; }
        let mut numbers = Entity.getOrCreate<Spawner<int>>();
        numbers.add(7);
        if numbers.made[0] != 7 || Entity.findAll<Spawner<int>>().len() != 1 { return 5; }
        if Entity.findAll<Spawner<int[]>>().len() != 0 { return 6; }
        let any: Entity = wolves;
        if any == deer { return 7; }
        return wolves.most * 1000 + deer.most * 100 + numbers[Health].max;
    }
";

#[test]
fn the_type_arguments_belong_to_the_type() {
    let main = MAIN.replace("wolves()", "crate_wolves()");
    let types = TYPES.replace("fn wolves", "fn crate_wolves");
    let mut runtime = load(&format!("{types}{main}"));
    assert_eq!(run(&mut runtime, "main", &[]), Ok(Value::Int(2470)));

    // The type of a library with types of the library and of the program.
    let library = compile(&[&types]).unwrap();
    let main = format!(
        "{main}
         pub class Fox {{}}
         pub fn foxes() -> int {{
             let mut foxes = new Spawner<Fox> {{}};
             foxes.add(new Fox {{}});
             return Entity.findAll<Spawner<Fox>>().len() * 10 + foxes.made.len();
         }}"
    );
    let module = compile_with(&[&main], &[&library]).unwrap_or_else(|errors| panic!("{errors:?}"));
    let builder = RuntimeBuilder::new(module).with_library(library);
    let mut runtime = builder.with_host(Host::default()).build().unwrap();
    assert_eq!(run(&mut runtime, "main", &[]), Ok(Value::Int(2470)));
    assert_eq!(run(&mut runtime, "foxes", &[]), Ok(Value::Int(11)));
}

#[test]
fn the_host_knows_the_full_type() {
    let mut runtime = load(&format!(
        "{TYPES}
         namespace den {{ pub class Cub {{}} }}
         pub entity Pair<A, B> {{ pub a: A?, pub b: B? }}
         pub fn main() {{
             let one = new Pair<den::Cub[], fn(int, Entity) -> Spawner<string>> {{ a: null, b: null }};
         }}
         pub fn read(one: Spawner<Wolf>) -> int {{ return one.most * 10 + one.made.len(); }}
         pub fn count() -> int {{ return Entity.findAll<Spawner<Wolf>>().len(); }}"
    ));
    run(&mut runtime, "main", &[]).unwrap();
    let pair = runtime.host().entities.iter().next().unwrap();
    let pair = runtime.host().entities.entity_type(pair).cloned().unwrap();
    let domain = runtime.domain();
    let name = domain.entity_type_name(&pair).unwrap();
    assert_eq!(name, "Pair<den::Cub[], fn(int, Entity) -> Spawner<string>>");
    assert_eq!(domain.find_entity_type(&name), Some(pair));

    // The host makes one itself.
    let wolves = domain.find_entity_type("Spawner<Wolf>").unwrap();
    for wrong in [
        "Spawner",
        "Spawner<>",
        "Spawner<Wolf",
        "Spawner<Wolf>>",
        "Spawner<Wolf, Deer>",
        "Spawner<Nobody>",
        "Spawner<T>",
        "Wolf",
        "Wolf<int>",
    ] {
        assert_eq!(domain.find_entity_type(wrong), None, "{wrong}");
    }
    let bare = EntityType::new(wolves.module_idx, wolves.type_def_idx);
    let entity = runtime.host_mut().entities.add(Some(wolves));
    let read = run(&mut runtime, "read", &[Value::Entity(entity)]);
    assert_eq!(read, Ok(Value::Int(30)));
    assert_eq!(run(&mut runtime, "count", &[]), Ok(Value::Int(1)));

    // It has to say the full type.
    let too_many = bare.clone().with_args(vec![FullType::Int, FullType::Int]);
    let open = bare.clone().with_args(vec![FullType::Parameter(0)]);
    for wrong in [bare, too_many, open] {
        let entity = runtime.host_mut().entities.add(Some(wrong));
        let message = run(&mut runtime, "read", &[Value::Entity(entity)]).unwrap_err();
        assert!(message.contains("type arguments"), "{message}");
    }
}

/// Which implementation a call takes depends on the type arguments.
#[test]
fn an_implementation_can_be_for_one_full_type() {
    let source = format!(
        "{TYPES}
         impl Counted for Spawner<Wolf> {{ fn count(self) -> int {{ return 100 + self.made.len(); }} }}
         impl Counted for Spawner<Deer> {{ fn count(self) -> int {{ return 200 + self.made.len(); }} }}
         pub entity Crate<T> {{ pub value: T }}
         impl<T> Crate<T> {{ operator ==(other: Crate<T>) -> bool {{ return true; }} }}
         fn count(one: Counted) -> int {{ return one.count(); }}
         fn same(a: Entity, b: Entity) -> bool {{ return a == b; }}
         pub fn main() -> int {{
             let mut wolves = new Spawner<Wolf> {{}};
             wolves.add(new Wolf {{}});
             if !same(new Crate<int> {{ value: 1 }}, new Crate<int> {{ value: 2 }}) {{ return 1; }}
             if same(new Crate<int> {{ value: 1 }}, new Crate<bool> {{ value: true }}) {{ return 2; }}
             if same(wolves, new Spawner<Wolf> {{}}) {{ return 3; }}
             return count(wolves) * 1000 + count(new Spawner<Deer> {{}});
         }}"
    );
    assert_eq!(run(&mut load(&source), "main", &[]), Ok(Value::Int(101200)));
}

#[test]
fn hooks_run_for_an_entity_with_type_parameters() {
    let source = "
        extern fn tell(number: int);
        entity Holder<T> {
            held: T,
            mut other: T? = null,
            on create { self.other = Option::Some(self.held); tell(1); }
            on destroy { let held: T = self.held; if self.other != null { tell(2); } }
        }
        pub fn main() { Entity.destroy(new Holder<string> { held: \"a\" }); }
    ";
    let mut runtime = load(source);
    run(&mut runtime, "main", &[]).unwrap();
    assert_eq!(runtime.host().numbers, [1, 2]);
}

#[test]
fn the_full_type_has_to_be_known() {
    for (code, expected) in [
        ("fn make<T>() { let one = new Spawner<T> {}; }", "`Spawner<"),
        (
            "fn make<T>() { let one = new Spawner<T[]> {}; }",
            "`Spawner<",
        ),
        (
            "fn all<T>() { let all = Entity.findAll<Spawner<T>>(); }",
            "`Spawner<",
        ),
        ("fn all<T>() { let all = Entity.findAll<T>(); }", "findAll"),
        (
            "fn one<T>() { let one = Entity.getOrCreate<Spawner<T>>(); }",
            "`Spawner<",
        ),
        (
            "fn one<T>() { let one = Entity.getOrCreate<T>(); }",
            "getOrCreate",
        ),
        (
            "impl<T> Spawner<T> { fn next(self) { let one = new Spawner<T> {}; } }",
            "`Spawner<",
        ),
        ("fn make() { let one = new Spawner {}; }", "type argument"),
        (
            "fn make() { let one = new Spawner<int, int> {}; }",
            "type argument",
        ),
        (
            "fn all() { let all = Entity.findAll<Spawner>(); }",
            "type argument",
        ),
        (
            "fn make() { let one: Spawner<Wolf> = new Spawner<Deer> {}; }",
            "mismatch",
        ),
        (
            "fn make() { let mut one = new Spawner<Wolf> {}; one.add(new Deer {}); }",
            "mismatch",
        ),
        ("entity Other<T> { use T {}, }", "`T`"),
        (
            "[Singleton] entity Shop<T> { stock: T[] = [], } dlg talk { @Shop Hello. }",
            "Shop",
        ),
    ] {
        let errors = compile(&[&format!("{TYPES} {code}")]).expect_err(code);
        assert_eq!(errors.len(), 1, "{code}: {errors:?}");
        assert!(errors[0].contains(expected), "{code}: {errors:?}");
    }
}

/// Code with a type parameter can still take and give such entities.
#[test]
fn generic_code_can_use_an_entity() {
    let source = format!(
        "{TYPES}
         fn first<T>(all: Spawner<T>[]) -> Spawner<T> {{ return all[0]; }}
         fn fill<T>(spawner: Spawner<T>, one: T) -> int {{
             let mut same = spawner;
             same.add(one);
             return same.made.len();
         }}
         pub fn main() -> int {{
             let made = new Spawner<Wolf> {{}};
             fill(made, new Wolf {{}});
             return fill(first(wolves()), new Wolf {{}});
         }}"
    );
    assert_eq!(run(&mut load(&source), "main", &[]), Ok(Value::Int(2)));
}
