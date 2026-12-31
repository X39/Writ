//! Entities belong to the host: it makes their handles, and the runtime asks it which
//! there are, whether they live, and what they are.

mod common;

use common::{Host, compile, load};
use writ_runtime::host::HostError;
use writ_runtime::{
    EntityId, ExecutionLimit, HookKind, HostRequest, HostResponse, LogLevel, RequestId, Runtime,
    RuntimeBuilder, RuntimeHost, TaskState, TickResult, Value,
};

const PROGRAM: &str = "
    extern fn tell(number: int);
    pub contract Numbered { fn number(self) -> int; }
    pub entity Guard {
        pub mut health: int = 10,
        on create { tell(1); }
        on destroy { tell(self.health); }
    }
    pub entity Cat {
        on interact(who: Entity) { tell(5); }
    }
    [Singleton]
    pub entity Clock {
        on create { tell(2); }
        on destroy { tell(3); }
    }
    impl Numbered for Guard { fn number(self) -> int { return self.health; } }
    impl Numbered for Cat { fn number(self) -> int { return 7; } }
    fn number_of<T: Numbered>(one: T) -> int { return one.number(); }

    pub fn make() {
        let first = new Guard {};
        let cat = new Cat {};
        let second = new Guard { health: 3 };
    }
    pub fn healths() -> int {
        let mut sum = 0;
        for guard in Entity.findAll<Guard>() { sum += guard.health; }
        return sum;
    }
    pub fn cats() -> int { return Entity.findAll<Cat>().len(); }
    pub fn all() -> int { return Entity.findAll<Entity>().len(); }
    pub fn number_of_cat(cat: Cat) -> int { return number_of(cat); }
    pub fn lives(one: Entity) -> bool { return Entity.isAlive(one); }
    pub fn destroy(one: Entity) { Entity.destroy(one); }
    pub fn clock() -> Clock { return Entity.getOrCreate<Clock>(); }
    pub fn story() -> int {
        make();
        let clock = Entity.getOrCreate<Clock>();
        let same = Entity.getOrCreate<Clock>() == clock;
        Entity.destroy(clock);
        let dead = !Entity.isAlive(clock);
        let next = Entity.getOrCreate<Clock>();
        if same && dead && next != clock { return healths() + 100 * all(); }
        return 0;
    }
";

fn call<H: RuntimeHost>(runtime: &mut Runtime<H>, name: &str, args: &[Value]) -> Value {
    let method = runtime.find_method(name).expect("the function is there");
    let result = runtime.call_sync(method, args.to_vec());
    result.unwrap_or_else(|crash| panic!("{name} crashed: {}", crash.format_stacktrace()))
}

fn crash<H: RuntimeHost>(runtime: &mut Runtime<H>, name: &str, args: &[Value]) -> String {
    let method = runtime.find_method(name).expect("the function is there");
    let result = runtime.call_sync(method, args.to_vec());
    result.expect_err("it crashes").message
}

/// An entity that the host makes without a script.
fn made_by_host(runtime: &mut Runtime<Host>, name: &str) -> EntityId {
    let entity_type = runtime.domain().find_entity_type(name);
    assert!(entity_type.is_some(), "{name}");
    runtime.host_mut().entities.add(entity_type)
}

#[test]
fn a_script_finds_the_entities_of_a_type() {
    let mut runtime = load(&[PROGRAM]);
    assert_eq!(call(&mut runtime, "healths", &[]), Value::Int(0));
    call(&mut runtime, "make", &[]);
    assert_eq!(call(&mut runtime, "healths", &[]), Value::Int(13));
    assert_eq!(call(&mut runtime, "cats", &[]), Value::Int(1));
    assert_eq!(call(&mut runtime, "all", &[]), Value::Int(3));
}

#[test]
fn an_entity_of_the_host_is_like_one_of_the_script() {
    let mut runtime = load(&[PROGRAM]);
    let cat = made_by_host(&mut runtime, "Cat");
    let plain = runtime.host_mut().entities.add(None);
    assert_eq!(call(&mut runtime, "cats", &[]), Value::Int(1));
    assert_eq!(call(&mut runtime, "all", &[]), Value::Int(2));
    let one = [Value::Entity(cat)];
    assert_eq!(call(&mut runtime, "number_of_cat", &one), Value::Int(7));
    assert_eq!(call(&mut runtime, "lives", &one), Value::Bool(true));

    let who = vec![Value::Entity(plain)];
    let task = runtime.fire_event(cat, HookKind::Interact, who).unwrap();
    runtime.tick(0.0, ExecutionLimit::None);
    assert_eq!(
        runtime.task_state(task.unwrap()),
        Some(TaskState::Completed)
    );
    assert_eq!(runtime.host().numbers, [5]);

    call(&mut runtime, "destroy", &one);
    assert_eq!(call(&mut runtime, "all", &[]), Value::Int(1));
}

#[test]
fn a_dead_entity_can_only_be_asked_about() {
    let mut runtime = load(&[PROGRAM]);
    let cat = made_by_host(&mut runtime, "Cat");
    runtime.host_mut().entities.remove(cat);
    let one = [Value::Entity(cat)];
    assert_eq!(call(&mut runtime, "lives", &one), Value::Bool(false));
    for function in ["number_of_cat", "destroy"] {
        let message = crash(&mut runtime, function, &one);
        assert!(message.contains("not alive"), "{message}");
    }
    assert!(runtime.fire_event(cat, HookKind::Destroy, vec![]).is_err());
}

#[test]
fn the_singleton_of_the_host_is_the_one() {
    let mut runtime = load(&[PROGRAM]);
    let clock = made_by_host(&mut runtime, "Clock");
    assert_eq!(call(&mut runtime, "clock", &[]), Value::Entity(clock));
    assert!(runtime.host().numbers.is_empty(), "nothing was created");
    runtime.host_mut().entities.remove(clock);
    let Value::Entity(next) = call(&mut runtime, "clock", &[]) else {
        panic!("a clock is an entity");
    };
    assert_ne!(next, clock);
    assert_eq!(runtime.host().numbers, [2]);
    assert_eq!(call(&mut runtime, "clock", &[]), Value::Entity(next));
}

/// Answers everything about entities later, or a certain way.
#[derive(Default)]
struct Slow {
    inner: Host,
    /// What it answers when it shall make an entity.
    spawned: Option<HostResponse>,
    waits: bool,
}

impl RuntimeHost for Slow {
    fn on_request(&mut self, id: RequestId, request: &HostRequest) -> HostResponse {
        match (request, &self.spawned) {
            (HostRequest::ExternCall { .. }, _) => self.inner.on_request(id, request),
            (HostRequest::EntitySpawn { .. }, Some(answer)) => answer.clone(),
            _ if self.waits => HostResponse::Suspend,
            _ => self.inner.on_request(id, request),
        }
    }
    fn on_log(&mut self, level: LogLevel, message: &str) {
        self.inner.on_log(level, message);
    }
}

fn load_slow(host: Slow) -> Runtime<Slow> {
    let builder = RuntimeBuilder::new(compile(&[PROGRAM]).unwrap());
    builder.with_host(host).build().unwrap()
}

#[test]
fn a_task_waits_for_the_answers_of_the_host() {
    let mut at_once = load(&[PROGRAM]);
    assert_eq!(call(&mut at_once, "story", &[]), Value::Int(413));

    let mut runtime = load_slow(Slow {
        waits: true,
        ..Slow::default()
    });
    let method = runtime.find_method("story").unwrap();
    let task = runtime.spawn_task(method, vec![]).unwrap();
    let mut answered = 0;
    while let TickResult::TasksSuspended(_) = runtime.tick(0.0, ExecutionLimit::None) {
        for waiting in runtime.pending_requests() {
            let host = &mut runtime.host_mut().inner;
            let answer = host.on_request(waiting.request_id, &waiting.request);
            runtime.confirm(waiting.request_id, answer).unwrap();
            answered += 1;
        }
    }
    assert!(answered > 10, "{answered}");
    assert_eq!(runtime.return_value(task), Some(Value::Int(413)));
    assert_eq!(runtime.host().inner.numbers, at_once.host().numbers);
    assert_eq!(runtime.host().inner.numbers, [1, 1, 2, 3, 2]);
}

#[test]
fn the_host_decides_what_a_handle_contains() {
    let handle = EntityId::new(u32::MAX - 1, 77);
    let mut runtime = load_slow(Slow {
        spawned: Some(HostResponse::EntityHandle(handle)),
        ..Slow::default()
    });
    let make = runtime.find_method("clock").unwrap();
    let made = runtime.call_sync(make, vec![]).ok();
    assert_eq!(made, Some(Value::Entity(handle)));
}

#[test]
fn without_a_handle_there_is_no_entity() {
    let failed = HostResponse::Error(HostError::Failed("no room for a guard".into()));
    for (answer, expected) in [
        (failed, "no room for a guard"),
        (HostResponse::Confirmed, "handle"),
    ] {
        let mut runtime = load_slow(Slow {
            spawned: Some(answer),
            ..Slow::default()
        });
        let message = crash(&mut runtime, "make", &[]);
        assert!(message.contains(expected), "{message}");
        assert!(runtime.entity_registry().is_empty());
        assert!(runtime.host().inner.numbers.is_empty());
    }
}

#[test]
fn the_script_fields_end_with_the_entity() {
    let mut runtime = load(&[PROGRAM]);
    call(&mut runtime, "make", &[]);
    assert_eq!(runtime.entity_registry().len(), 2, "a cat has no fields");
    let guards: Vec<_> = runtime.host().entities.iter().collect();
    for guard in guards {
        call(&mut runtime, "destroy", &[Value::Entity(guard)]);
    }
    assert!(runtime.entity_registry().is_empty());
    assert!(runtime.host().entities.is_empty());
    assert_eq!(runtime.host().numbers, [1, 1, 10, 3]);
}

#[test]
fn only_an_entity_type_can_be_found() {
    for (body, expected) in [
        ("Entity.findAll<int>();", "int"),
        ("Entity.findAll<T>();", "T"),
        ("Entity.getOrCreate<T>();", "T"),
        ("Entity.getOrCreate<Entity>();", "Entity"),
        ("Entity.findAll();", "findAll"),
    ] {
        let source = format!("pub fn find<T>(one: T) {{ let found = {body} }}");
        let errors = compile(&[&source]).expect_err(body);
        assert!(
            errors.iter().any(|one| one.contains(expected)),
            "{errors:?}"
        );
    }
}
