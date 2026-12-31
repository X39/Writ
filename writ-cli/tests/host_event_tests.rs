//! The host fires events of entities, and the garbage collection finalizes objects.

mod common;

use common::{Host, compile, load};
use writ_runtime::{ExecutionLimit, HookKind, Runtime, RuntimeBuilder, TaskState, Value};

const GUARD: &str = "
    extern fn tell(number: int);
    pub entity Guard {
        pub mut health: int = 10,
        on interact(who: Entity) {
            tell(self.health);
        }
        on destroy { tell(self.health + 1); }
    }
    pub entity Fragile {
        on destroy { let list: int[] = []; let missing = list[3]; }
    }
    pub entity Plain { pub mut health: int = 10 }
    pub fn guard() -> Guard { return new Guard {}; }
    pub fn fragile() -> Fragile { return new Fragile {}; }
    pub fn plain() -> Plain { return new Plain {}; }
    pub fn break_it() { let it = new Fragile {}; Entity.destroy(it); }
";

fn made(runtime: &mut Runtime<Host>, function: &str) -> writ_runtime::EntityId {
    let method = runtime.find_method(function).unwrap();
    match runtime.call_sync(method, vec![]) {
        Ok(Value::Entity(entity)) => entity,
        Ok(other) => panic!("{function} returned {other:?}"),
        Err(crash) => panic!("{}", crash.format_stacktrace()),
    }
}

#[test]
fn the_host_fires_interact() {
    let mut runtime = load(&[GUARD]);
    let guard = made(&mut runtime, "guard");
    let task = runtime.fire_event(guard, HookKind::Interact, vec![Value::Entity(guard)]);
    let task = task.unwrap().expect("the entity has a hook");
    assert!(
        runtime.host().numbers.is_empty(),
        "it runs with the next tick"
    );
    runtime.tick(0.0, ExecutionLimit::None);
    assert_eq!(runtime.task_state(task), Some(TaskState::Completed));
    assert_eq!(runtime.host().numbers, [10]);
}

#[test]
fn an_event_without_a_hook_starts_nothing() {
    let mut runtime = load(&[GUARD]);
    let plain = made(&mut runtime, "plain");
    let task = runtime.fire_event(plain, HookKind::Interact, vec![Value::Entity(plain)]);
    assert_eq!(task.unwrap(), None);
}

#[test]
fn events_that_do_not_fit_are_refused() {
    let mut runtime = load(&[GUARD]);
    let guard = made(&mut runtime, "guard");
    assert!(
        runtime
            .fire_event(guard, HookKind::Interact, vec![])
            .is_err()
    );
    assert!(
        runtime
            .fire_event(guard, HookKind::Finalize, vec![])
            .is_err()
    );
    assert!(runtime.fire_event(guard, HookKind::None, vec![]).is_err());
}

#[test]
fn an_entity_is_gone_after_the_host_fires_destroy() {
    let mut runtime = load(&[GUARD]);
    let guard = made(&mut runtime, "guard");
    runtime
        .fire_event(guard, HookKind::Destroy, vec![])
        .unwrap();
    runtime.tick(0.0, ExecutionLimit::None);
    assert_eq!(runtime.host().numbers, [11]);
    assert!(!runtime.entity_registry().is_alive(guard));
    assert!(runtime.entity_registry().get_state(guard).is_none());
    assert!(
        runtime
            .fire_event(guard, HookKind::Destroy, vec![])
            .is_err()
    );

    let plain = made(&mut runtime, "plain");
    runtime
        .fire_event(plain, HookKind::Destroy, vec![])
        .unwrap();
    assert!(runtime.entity_registry().get_state(plain).is_none());
}

#[test]
fn an_entity_does_not_survive_a_crash_of_its_hook() {
    let mut runtime = load(&[GUARD]);
    let fragile = made(&mut runtime, "fragile");
    runtime
        .fire_event(fragile, HookKind::Destroy, vec![])
        .unwrap();
    runtime.tick(0.0, ExecutionLimit::None);
    assert!(runtime.entity_registry().get_state(fragile).is_none());

    let other = made(&mut runtime, "fragile");
    let break_it = runtime.find_method("break_it").unwrap();
    assert!(runtime.call_sync(break_it, vec![]).is_err());
    // The slot of the entity that it made is free again, so the next one gets it.
    let next = made(&mut runtime, "fragile");
    assert_ne!(next.index, other.index);
    assert_eq!(next.generation, 1);
}

#[test]
fn a_crash_of_a_hook_is_logged_with_its_type() {
    let mut runtime = load(&[GUARD]);
    let fragile = made(&mut runtime, "fragile");
    runtime
        .fire_event(fragile, HookKind::Destroy, vec![])
        .unwrap();
    runtime.tick(0.0, ExecutionLimit::None);
    let errors = &runtime.host().errors;
    let found = errors
        .iter()
        .any(|error| error.contains("`on destroy` of `Fragile`"));
    assert!(found, "{errors:?}");
}

#[test]
fn an_object_that_nothing_reaches_is_finalized_once() {
    let source = "
        extern fn tell(number: int);
        class File { number: int, on finalize { tell(self.number); } }
        pub fn drop_it() { let file = new File { number: 5 }; }
        pub fn keep_it() -> File { return new File { number: 6 }; }
    ";
    let module = compile(&[source]).unwrap();
    let builder = RuntimeBuilder::new(module).with_host(Host::default());
    let mut runtime = builder.with_gc().build().unwrap();
    let drop_it = runtime.find_method("drop_it").unwrap();
    assert!(runtime.call_sync(drop_it, vec![]).is_ok());

    runtime.collect_garbage();
    assert!(runtime.host().numbers.is_empty(), "not while collecting");
    for _ in 0..3 {
        runtime.tick(0.0, ExecutionLimit::None);
        runtime.collect_garbage();
    }
    assert_eq!(runtime.host().numbers, [5]);
    assert_eq!(runtime.heap().heap_size(), 0);
}
