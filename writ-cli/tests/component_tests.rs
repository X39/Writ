//! Components belong to the host (spec 1.15.3, 1.16, 2.14.4): a script reaches them by the
//! entity, and every read and write of a field goes to the host.

mod common;

use common::{Host, compile, compile_with};
use writ_runtime::host::HostError;
use writ_runtime::{
    ComponentType, ComponentValues, ExecutionLimit, GcStats, HostRequest, HostResponse, LogLevel,
    RequestId, Runtime, RuntimeBuilder, RuntimeHost, TaskState, TickResult, Value,
};

#[derive(Default)]
struct World {
    host: Host,
    waits: bool,
    /// What it answers to a write.
    refuses: bool,
    writes: usize,
}

impl RuntimeHost for World {
    fn on_request(&mut self, id: RequestId, request: &HostRequest) -> HostResponse {
        if self.waits {
            return HostResponse::Suspend;
        }
        if let HostRequest::FieldWrite { .. } = request {
            self.writes += 1;
            if self.refuses {
                return HostResponse::Error(HostError::Failed("too much light".into()));
            }
        }
        self.host.on_request(id, request)
    }

    fn on_log(&mut self, level: LogLevel, message: &str) {
        self.host.on_log(level, message);
    }

    fn on_gc_complete(&mut self, _: &GcStats) {}

    fn held_values(&self) -> Vec<Value> {
        self.host.entities.held_values()
    }
}

fn load(source: &str) -> Runtime<World> {
    let module = compile(&[source]).unwrap_or_else(|errors| panic!("{errors:?}"));
    let builder = RuntimeBuilder::new(module).with_host(World::default());
    builder.with_gc().build().expect("the module loads")
}

fn run(runtime: &mut Runtime<World>, function: &str, args: &[Value]) -> Result<Value, String> {
    let method = runtime
        .find_method(function)
        .expect("the function is there");
    let result = runtime.call_sync(method, args.to_vec());
    result.map_err(|crash| crash.message)
}

const TYPES: &str = "
    pub extern component Health { pub mut current: int = 80, pub max: int = 90 }
    pub extern component Light { pub mut strength: float = 0.5, pub mut name: string = \"lamp\" }
    pub extern component Place { pub mut at: Spot = new Spot { x: 1 } }
    pub struct Spot { pub mut x: int }
    pub entity Guard { pub mut number: int = 1, use Health { max: 100 }, use Light {}, use Place {}, }
    pub entity Lamp { use Light {}, }
";

const MAIN: &str = "
    pub fn heal(guard: Guard, amount: int) {
        let mut health = guard[Health];
        health.current += amount;
        if health.current > health.max { health.current = health.max; }
    }
    fn has(one: Entity) -> int {
        if let Option::Some(health) = one[Health] { return health.current; }
        return -1;
    }
    pub fn main() -> int {
        let guard = new Guard {};
        let other = new Guard {};
        let lamp = new Lamp {};
        heal(guard, 5);
        heal(other, 50);
        if lamp[Health] != null { return 1; }
        if guard[Health] == other[Health] || guard[Health] != guard[Health] { return 2; }
        let mut light = guard[Light];
        light.name = light.name + \"!\";
        if guard[Light].name != \"lamp!\" || lamp[Light].name != \"lamp\" { return 3; }
        if has(lamp) != -1 { return 4; }
        return has(guard) * 1000 + has(other);
    }
";

#[test]
fn components_are_used_through_the_entity() {
    let mut runtime = load(&format!("{TYPES}{MAIN}"));
    assert_eq!(run(&mut runtime, "main", &[]), Ok(Value::Int(85100)));

    // The types of a library.
    let library = compile(&[TYPES]).unwrap();
    let module = compile_with(&[MAIN], &[&library]).unwrap();
    let builder = RuntimeBuilder::new(module).with_library(library);
    let mut runtime = builder.with_host(World::default()).build().unwrap();
    assert_eq!(run(&mut runtime, "main", &[]), Ok(Value::Int(85100)));
}

#[test]
fn a_task_waits_for_each_field() {
    let mut runtime = load(&format!("{TYPES}{MAIN}"));
    runtime.host_mut().waits = true;
    let main = runtime.find_method("main").unwrap();
    let task = runtime.spawn_task(main, vec![]).unwrap();
    while let TickResult::TasksSuspended(waiting) = runtime.tick(0.0, ExecutionLimit::None) {
        runtime.collect_garbage();
        for one in waiting {
            runtime.host_mut().waits = false;
            let answer = runtime.host_mut().on_request(one.request_id, &one.request);
            runtime.host_mut().waits = true;
            runtime.confirm(one.request_id, answer).unwrap();
        }
    }
    assert_eq!(runtime.return_value(task), Some(Value::Int(85100)));
    assert_eq!(runtime.host().writes, 4, "nothing is written twice");
}

/// The host can change a field whenever it wants.
#[test]
fn a_component_that_a_script_keeps_is_no_copy() {
    let mut runtime = load(&format!(
        "{TYPES}
         extern fn change();
         pub fn main() -> int {{
             let guard = new Guard {{}};
             let mut health = guard[Health];
             let same = guard[Health];
             health.current = 7;
             return same.current;
         }}
         pub fn read(guard: Guard) -> int {{ return guard[Health].current; }}"
    ));
    assert_eq!(run(&mut runtime, "main", &[]), Ok(Value::Int(7)));
    let guard = runtime.host().host.entities.iter().next().unwrap();
    let (id, task_id) = (RequestId(0), writ_runtime::TaskId::new(0, 0));
    let component = health_of(&runtime);
    let change = HostRequest::FieldWrite {
        task_id,
        entity: guard,
        component,
        field: 0,
        value: Value::Int(3),
    };
    runtime.host_mut().on_request(id, &change);
    let read = run(&mut runtime, "read", &[Value::Entity(guard)]);
    assert_eq!(read, Ok(Value::Int(3)));
}

fn health_of(runtime: &Runtime<World>) -> ComponentType {
    let domain = runtime.domain();
    let found = domain.find_component_type("Health");
    found.expect("there is this component")
}

/// A struct in a component is a value, like everywhere.
#[test]
fn a_struct_of_a_component_is_a_copy() {
    let mut runtime = load(&format!(
        "{TYPES}
         pub fn main() -> int {{
             let guard = new Guard {{}};
             let mut place = guard[Place];
             let mut spot = place.at;
             spot.x = 5;
             let before = place.at.x;
             place.at = spot;
             spot.x = 6;
             return before * 10 + place.at.x;
         }}"
    ));
    assert_eq!(run(&mut runtime, "main", &[]), Ok(Value::Int(15)));
}

#[test]
fn the_host_can_refuse_a_write() {
    let source = format!(
        "{TYPES} pub fn main() {{
             let guard = new Guard {{}}; let mut light = guard[Light]; light.strength = 100.0;
         }}"
    );
    let mut runtime = load(&source);
    runtime.host_mut().refuses = true;
    let message = run(&mut runtime, "main", &[]).unwrap_err();
    assert!(message.contains("too much light"), "{message}");
}

#[test]
fn a_dead_entity_has_no_components() {
    let mut runtime = load(&format!(
        "{TYPES}
         pub fn get() {{ let guard = new Guard {{}}; Entity.destroy(guard); let health = guard[Health]; }}
         pub fn ask() {{ let one: Entity = new Guard {{}}; Entity.destroy(one); let health = one[Health]; }}
         pub fn read() -> int {{
             let guard = new Guard {{}};
             let health = guard[Health];
             Entity.destroy(guard);
             return health.current;
         }}"
    ));
    for function in ["get", "ask", "read"] {
        let message = run(&mut runtime, function, &[]).expect_err(function);
        assert!(message.contains("no such entity"), "{function}: {message}");
    }
}

/// The type says that there is one, but the host made the entity without it.
#[test]
fn a_declared_component_has_to_be_there() {
    let mut runtime = load(&format!(
        "{TYPES} pub fn read(lamp: Lamp) -> float {{ return lamp[Light].strength; }}"
    ));
    let lamp_type = runtime.domain().find_entity_type("Lamp");
    let lamp = runtime.host_mut().host.entities.add(lamp_type.clone());
    let message = run(&mut runtime, "read", &[Value::Entity(lamp)]).unwrap_err();
    assert!(message.contains("Light"), "{message}");

    let component = runtime.domain().find_component_type("Light").unwrap();
    let fields = vec![(0, Value::Float(2.5))];
    let entities = &mut runtime.host_mut().host.entities;
    let lamp = entities.add_with(lamp_type, vec![ComponentValues { component, fields }]);
    let read = run(&mut runtime, "read", &[Value::Entity(lamp)]);
    assert_eq!(read, Ok(Value::Float(2.5)));
}

#[test]
fn only_components_of_the_right_kind_can_be_used() {
    for (body, expected) in [
        ("let health = lamp[Health].current;", "current"),
        ("let one = lamp[Lamp];", "Lamp"),
        ("let one = lamp[1];", "component"),
        ("let one = any[Missing];", "Missing"),
        ("let one = any[lamp];", "lamp"),
        ("let mut health = guard[Health]; health.max = 4;", "max"),
        ("let light = guard[Light]; light.name = \"x\";", "light"),
        ("let light = any[Light]; let name = light.name;", "name"),
    ] {
        let source =
            format!("{TYPES} pub fn main(guard: Guard, lamp: Lamp, any: Entity) {{ {body} }}");
        let errors = compile(&[&source]).expect_err(body);
        assert_eq!(errors.len(), 1, "{body}: {errors:?}");
        assert!(errors[0].contains(expected), "{body}: {errors:?}");
    }
}

#[test]
fn a_component_is_found_by_its_full_name() {
    let body = "namespace body;
        pub extern component Health { pub mut current: int = 3 }
        pub entity Guard { use Health {}, }";
    let other = "pub extern component Health { pub mut current: int = 4 }
        pub fn main() -> int {
            let guard = new body::Guard {};
            if guard[Health] != null { return 0; }
            return guard[body::Health].current;
        }";
    match compile(&[body, other]) {
        Ok(module) => {
            let builder = RuntimeBuilder::new(module).with_host(World::default());
            let mut runtime = builder.build().unwrap();
            assert_eq!(run(&mut runtime, "main", &[]), Ok(Value::Int(3)));
        }
        Err(errors) => panic!("{errors:?}"),
    }
}

/// A component value is no object of the garbage collection, but what is in it may be.
#[test]
fn the_values_that_the_host_keeps_stay() {
    let mut runtime = load(&format!(
        "{TYPES}
         pub fn make() {{ let guard = new Guard {{}}; let mut light = guard[Light]; light.name = \"a\" + \"b\"; }}
         pub fn read() -> bool {{
             let guard = Entity.findAll<Guard>()[0];
             return guard[Light].name == \"ab\" && guard[Place].at.x == 1;
         }}"
    ));
    run(&mut runtime, "make", &[]).unwrap();
    runtime.collect_garbage();
    assert_eq!(run(&mut runtime, "read", &[]), Ok(Value::Bool(true)));
    let main = runtime.find_method("make").unwrap();
    let task = runtime.spawn_task(main, vec![]).unwrap();
    runtime.tick(0.0, ExecutionLimit::None);
    assert_eq!(runtime.task_state(task), Some(TaskState::Completed));
}
