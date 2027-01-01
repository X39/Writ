//! The values with which entities start: of their components, of a singleton that
//! `getOrCreate` makes, and of an entity that the host made (spec 1.15.7, 2.14.4, 2.16.5).

mod common;

use common::{Host, compile, compile_with};
use writ_module::Module;
use writ_runtime::{
    ExecutionLimit, GcStats, HookKind, HostRequest, HostResponse, LogLevel, RequestId, Runtime,
    RuntimeBuilder, RuntimeHost, TaskState, TickResult, Value,
};

/// Keeps with which component values the entities were made.
#[derive(Default)]
struct World {
    host: Host,
    spawned: Vec<HostRequest>,
    waits: bool,
}

impl RuntimeHost for World {
    fn on_request(&mut self, id: RequestId, request: &HostRequest) -> HostResponse {
        if self.waits && !matches!(request, HostRequest::ExternCall { .. }) {
            return HostResponse::Suspend;
        }
        if let HostRequest::EntitySpawn { .. } = request {
            self.spawned.push(request.clone());
        }
        self.host.on_request(id, request)
    }

    fn on_log(&mut self, level: LogLevel, message: &str) {
        self.host.on_log(level, message);
    }

    fn on_gc_complete(&mut self, _: &GcStats) {}
}

fn load(module: Module, libraries: &[Module]) -> Runtime<World> {
    let mut builder = RuntimeBuilder::new(module);
    for library in libraries {
        builder = builder.with_library(library.clone());
    }
    let builder = builder.with_host(World::default()).with_gc();
    builder.build().expect("the module loads")
}

fn run(runtime: &mut Runtime<World>, function: &str, args: &[Value]) -> Result<Value, String> {
    let method = runtime
        .find_method(function)
        .expect("the function is there");
    let result = runtime.call_sync(method, args.to_vec());
    result.map_err(|crash| crash.format_stacktrace())
}

/// The component values of the entities that were made, as `Component.field=value`.
fn components(runtime: &Runtime<World>) -> Vec<Vec<String>> {
    let show = |value: &Value| match value {
        Value::Int(number) => number.to_string(),
        Value::Bool(yes) => yes.to_string(),
        Value::Ref(text) => runtime.heap().read_string(*text).unwrap().to_string(),
        other => format!("{other:?}"),
    };
    let mut all = vec![];
    for request in &runtime.host().spawned {
        let HostRequest::EntitySpawn { components, .. } = request else {
            unreachable!();
        };
        let mut shown = vec![];
        for values in components {
            let component = &values.component;
            let name = runtime.domain().component_type_name(component).unwrap();
            if values.fields.is_empty() {
                shown.push(name.clone());
            }
            for (field, value) in &values.fields {
                let field = runtime.domain().component_field_name(component, *field);
                shown.push(format!("{name}.{}={}", field.unwrap(), show(value)));
            }
        }
        all.push(shown);
    }
    all
}

const TYPES: &str = r#"
    extern fn tell(number: int);
    global mut made: int = 0;
    pub fn next() -> int { made += 1; tell(made); return made; }
    pub extern component Health { pub mut current: int = 80, pub max: int = 90, pub armour: int }
    pub extern component Label { pub text: string, pub shown: bool = true }
    pub extern component Marker {}
    pub entity Guard {
        pub mut number: int = next(),
        use Label { text: "Bo" + "b" },
        use Health { max: next() * 10 },
        use Marker {},
    }
"#;

#[test]
fn the_host_gets_the_values_of_the_components() {
    let main = "pub fn main() -> int {
        let one = new Guard {}; let two = new Guard { number: 7 }; one.number * 10 + two.number
    }";
    let expected = |max: i64| {
        let max = format!("Health.max={max}");
        [
            "Label.text=Bob",
            "Label.shown=true",
            "Health.current=80",
            &max,
            "Marker",
        ]
        .map(str::to_string)
        .to_vec()
    };
    // From the same module, and from a library.
    let same = load(compile(&[&format!("{TYPES}{main}")]).unwrap(), &[]);
    let library = compile(&[TYPES]).unwrap();
    let module = compile_with(&[main], &[&library]).unwrap();
    let from_library = load(module, std::slice::from_ref(&library));
    // The components come from a library, and the entity is of the module itself.
    let (start, entity) = TYPES.split_at(TYPES.find("pub entity").unwrap());
    let library = compile(&[start]).unwrap();
    let module = compile_with(&[&format!("{entity}{main}")], &[&library]).unwrap();
    let components_from_library = load(module, std::slice::from_ref(&library));

    for mut runtime in [same, from_library, components_from_library] {
        assert_eq!(run(&mut runtime, "main", &[]), Ok(Value::Int(17)));
        assert_eq!(components(&runtime), [expected(20), expected(30)]);
        assert_eq!(runtime.host().host.numbers, [1, 2, 3]);
    }
}

#[test]
fn values_of_a_component_have_to_fit_it() {
    for (values, expected) in [
        ("max: \"many\"", "int"),
        ("maximum: 5", "maximum"),
        ("max: 5, max: 6", "max"),
        ("max: self.number", "self"),
        ("max: missing", "missing"),
    ] {
        let source = format!(
            "extern component Health {{ max: int }}
             entity Guard {{ number: int = 1, use Health {{ {values} }}, }}"
        );
        let errors = compile(&[&source]).expect_err(values);
        assert!(
            errors.iter().any(|error| error.contains(expected)),
            "{values}: {errors:?}"
        );
    }
}

#[test]
fn a_crash_of_a_component_value_makes_no_entity() {
    let source = "
        extern component Health { max: int = 1 }
        fn bad() -> int { let list: int[] = []; return list[2]; }
        entity Guard { number: int = 1, use Health { max: bad() }, }
        pub fn main() {
            let one =
                new Guard {};
        }
    ";
    let mut runtime = load(compile(&[source]).unwrap(), &[]);
    let trace = run(&mut runtime, "main", &[]).expect_err("it crashes");
    assert!(
        trace.contains("at use Health max") && trace.contains("at main (line 6"),
        "it was making the entity: {trace}"
    );
    assert!(runtime.host().spawned.is_empty());
    assert!(runtime.host().host.entities.is_empty());
}

/// A handler goes on after a crash in another one. Values that were left over there must
/// not become those of the next entity.
#[test]
fn values_do_not_stay_after_a_crash_in_a_defer() {
    let source = "
        extern component Health { max: int = 1, more: int = 2 }
        fn bad() -> int { let list: int[] = []; return list[2]; }
        entity Bad { use Health { max: 50, more: bad() }, }
        entity Good { use Health { max: 60 }, }
        pub fn main() { defer { let good = new Good {}; } defer { let bad = new Bad {}; } }
    ";
    let mut runtime = load(compile(&[source]).unwrap(), &[]);
    assert_eq!(run(&mut runtime, "main", &[]), Ok(Value::Void));
    let expected = ["Health.max=60".to_string(), "Health.more=2".to_string()];
    assert_eq!(components(&runtime), [expected]);
}

const CLOCK: &str = "
    extern fn tell(number: int);
    extern component Label { text: string }
    entity Hand {}
    fn hour() -> int { let hand = new Hand {}; tell(4); return 4; }
    [Singleton]
    entity Clock {
        pub mut hour: int = hour(),
        pub name: string = \"Tick\",
        use Label { text: \"clock\" },
        on create { tell(self.hour); }
    }
    pub fn main() -> int {
        let mut clock = Entity.getOrCreate<Clock>();
        clock.hour += 1;
        let again = Entity.getOrCreate<Clock>();
        if again.name != \"Tick\" { return 0; }
        return again.hour;
    }
";

#[test]
fn get_or_create_uses_the_defaults() {
    let mut runtime = load(compile(&[CLOCK]).unwrap(), &[]);
    assert_eq!(run(&mut runtime, "main", &[]), Ok(Value::Int(5)));
    assert_eq!(runtime.host().host.numbers, [4, 4]);
    let label = vec!["Label.text=clock".to_string()];
    assert_eq!(components(&runtime), [vec![], label]);

    // A host that answers later gets the same.
    let mut runtime = load(compile(&[CLOCK]).unwrap(), &[]);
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
    assert_eq!(runtime.return_value(task), Some(Value::Int(5)));
    assert_eq!(runtime.host().host.numbers, [4, 4]);
    assert_eq!(runtime.host().spawned.len(), 2);
}

/// Answer all questions that wait, the oldest first, until none is left. `refuse` says
/// which one gets an error.
fn answer_all(runtime: &mut Runtime<World>, refuse: impl Fn(&HostRequest, usize) -> bool) {
    let mut spawns = 0;
    loop {
        let waiting = match runtime.tick(0.0, ExecutionLimit::None) {
            TickResult::TasksSuspended(waiting) => waiting,
            TickResult::ExecutionLimitReached => continue,
            _ => return,
        };
        runtime.collect_garbage();
        for one in waiting {
            let is_spawn = matches!(one.request, HostRequest::EntitySpawn { .. });
            spawns += usize::from(is_spawn);
            let answer = if refuse(&one.request, spawns) {
                HostResponse::Error(writ_runtime::host::HostError::Failed("full".into()))
            } else {
                runtime.host_mut().waits = false;
                runtime.host_mut().on_request(one.request_id, &one.request)
            };
            runtime.host_mut().waits = true;
            runtime.confirm(one.request_id, answer).unwrap();
        }
    }
}

const TWO_AT_ONCE: &str = "
    extern fn tell(number: int);
    pub entity Clock { pub mut hour: int = 4, on create { tell(1); self.hour += 10; } }
    pub entity Calendar { pub day: int = 2 }
    fn work() -> int {
        let mut clock = Entity.getOrCreate<Clock>();
        clock.hour += 1;
        return Entity.getOrCreate<Calendar>().day;
    }
    pub fn main() -> int {
        let first = spawn work(); let second = spawn work(); let third = spawn work();
        join first; join second;
        let day = join third;
        return Entity.getOrCreate<Clock>().hour * 10 + day;
    }
";

#[test]
fn two_tasks_get_the_same_singleton() {
    let mut runtime = load(compile(&[TWO_AT_ONCE]).unwrap(), &[]);
    runtime.host_mut().waits = true;
    let main = runtime.find_method("main").unwrap();
    let task = runtime.spawn_task(main, vec![]).unwrap();
    answer_all(&mut runtime, |_, _| false);
    assert_eq!(runtime.return_value(task), Some(Value::Int(172)));
    assert_eq!(runtime.host().spawned.len(), 2);
    assert_eq!(runtime.host().host.numbers, [1]);
}

/// If the one that makes it fails or is cancelled, the next one makes it.
#[test]
fn a_singleton_does_not_wait_for_a_task_that_is_gone() {
    // The first task crashes, so nobody can join it.
    let source = TWO_AT_ONCE.replace("join first;", "");
    let mut runtime = load(compile(&[&source]).unwrap(), &[]);
    runtime.host_mut().waits = true;
    let main = runtime.find_method("main").unwrap();
    let task = runtime.spawn_task(main, vec![]).unwrap();
    let first =
        |request: &HostRequest, at| at == 1 && matches!(request, HostRequest::EntitySpawn { .. });
    answer_all(&mut runtime, first);
    assert_eq!(runtime.return_value(task), Some(Value::Int(162)));
    assert_eq!(runtime.host().spawned.len(), 2);

    let main = "pub fn main() -> int {
        let first = spawn work(); let second = spawn work(); let third = spawn work();
        let none = Entity.findAll<Calendar>();
        cancel first; cancel second;
        return join third;
    }";
    let cancelled = TWO_AT_ONCE.split("pub fn main").next().unwrap();
    let source = format!("{cancelled} {main}");
    let mut runtime = load(compile(&[&source]).unwrap(), &[]);
    let method = runtime.find_method("main").unwrap();
    runtime.host_mut().waits = true;
    let task = runtime.spawn_task(method, vec![]).unwrap();
    answer_all(&mut runtime, |_, _| false);
    assert_eq!(runtime.return_value(task), Some(Value::Int(2)));
    assert_eq!(runtime.host().spawned.len(), 2);
}

#[test]
fn get_or_create_needs_all_defaults() {
    let source = "
        entity Guard { name: string = \"Bob\", health: int }
        pub fn main() { let guard = Entity.getOrCreate<Guard>(); }
    ";
    let errors = compile(&[source]).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("`health`"), "{errors:?}");
}

const HOST_MADE: &str = "
    extern fn tell(number: int);
    fn seven() -> int { tell(7); return 7; }
    pub entity Guard {
        pub mut health: int = seven(),
        pub mut name: string = \"Bo\" + \"b\",
        on create { self.health += 1; }
        on destroy { tell(self.health); }
    }
    pub entity Strict { pub mut health: int = 1, pub name: string }
    pub contract Named { fn number(self) -> int; }
    impl Named for Strict { fn number(self) -> int { return 1; } }
    fn number_of<T: Named>(one: T) -> int { return one.number(); }
    pub fn read(guard: Guard) -> int { return guard.health; }
    pub fn write(guard: Guard) { let mut same = guard; same.health = 50; }
    pub fn named(guard: Guard) -> bool { return guard.name == \"Bob\"; }
    pub fn strict(one: Strict) -> int { return one.health; }
    pub fn strict_call(one: Strict) -> int { return number_of(one); }
";

fn made_by_host(runtime: &mut Runtime<World>, name: &str) -> Value {
    let entity_type = runtime.domain().find_entity_type(name);
    assert!(entity_type.is_some(), "{name}");
    Value::Entity(runtime.host_mut().host.entities.add(entity_type))
}

#[test]
fn an_entity_of_the_host_starts_with_the_defaults() {
    let mut runtime = load(compile(&[HOST_MADE]).unwrap(), &[]);
    let one = [made_by_host(&mut runtime, "Guard")];
    let other = [made_by_host(&mut runtime, "Guard")];
    assert_eq!(run(&mut runtime, "read", &one), Ok(Value::Int(7)));
    run(&mut runtime, "write", &one).unwrap();
    runtime.collect_garbage();
    assert_eq!(run(&mut runtime, "read", &one), Ok(Value::Int(50)));
    assert_eq!(run(&mut runtime, "named", &one), Ok(Value::Bool(true)));
    run(&mut runtime, "write", &other).unwrap();
    assert_eq!(run(&mut runtime, "read", &other), Ok(Value::Int(50)));
    assert_eq!(runtime.host().host.numbers, [7, 7]);
}

#[test]
fn the_script_fields_of_an_entity_of_the_host_end_with_it() {
    let mut runtime = load(compile(&[HOST_MADE]).unwrap(), &[]);
    let Value::Entity(guard) = made_by_host(&mut runtime, "Guard") else {
        unreachable!();
    };
    for (event, expected) in [
        (HookKind::Create, &[7][..]),
        (HookKind::Destroy, &[7, 8][..]),
    ] {
        let task = runtime.fire_event(guard, event, vec![]).unwrap().unwrap();
        runtime.tick(0.0, ExecutionLimit::None);
        assert_eq!(runtime.task_state(task), Some(TaskState::Completed));
        assert_eq!(runtime.host().host.numbers, expected);
    }
    assert!(runtime.entity_registry().is_empty());

    // Also one whose fields no script has used yet.
    let Value::Entity(guard) = made_by_host(&mut runtime, "Guard") else {
        unreachable!();
    };
    let fired = runtime.fire_event(guard, HookKind::Destroy, vec![]);
    fired.unwrap().unwrap();
    runtime.tick(0.0, ExecutionLimit::None);
    assert_eq!(runtime.host().host.numbers, [7, 8, 7, 7]);
    assert!(runtime.entity_registry().is_empty());
}

#[test]
fn the_host_cannot_make_an_entity_without_all_defaults() {
    let mut runtime = load(compile(&[HOST_MADE]).unwrap(), &[]);
    let one = [made_by_host(&mut runtime, "Strict")];
    for function in ["strict", "strict_call"] {
        let trace = run(&mut runtime, function, &one).expect_err("it crashes");
        assert!(
            trace.contains("Strict") && trace.contains("`name`"),
            "{trace}"
        );
    }
    let Value::Entity(one) = one[0] else {
        unreachable!();
    };
    assert!(runtime.fire_event(one, HookKind::Interact, vec![]).is_err());
}
