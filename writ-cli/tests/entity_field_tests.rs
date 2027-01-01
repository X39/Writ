//! The host keeps the script fields of an entity from one run to the next (spec 2.14.4).

mod common;

use common::{Host, compile, load};
use writ_runtime::{
    EntityId, ExecutionLimit, FieldsError, ForgetError, HookKind, Runtime, RuntimeBuilder, Shown,
    ShownValue, Value,
};

type Fields = Vec<(String, ShownValue)>;

fn call(runtime: &mut Runtime<Host>, name: &str, args: &[Value]) -> Value {
    let method = runtime.find_method(name).expect("the function is there");
    let result = runtime.call_sync(method, args.to_vec());
    result.unwrap_or_else(|crash| panic!("{name} crashed: {}", crash.format_stacktrace()))
}

/// An entity that the host has made.
fn meet(runtime: &mut Runtime<Host>, name: &str) -> EntityId {
    let entity_type = runtime.domain().find_entity_type(name);
    assert!(entity_type.is_some(), "{name}");
    runtime.host_mut().entities.add(entity_type)
}

fn give(
    runtime: &mut Runtime<Host>,
    entity: EntityId,
    name: &str,
    fields: &Fields,
) -> Result<(), FieldsError> {
    let entity_type = runtime.domain().find_entity_type(name).expect(name);
    runtime.set_entity_fields(entity, &entity_type, fields)
}

fn given(fields: &[(&str, ShownValue)]) -> Fields {
    let fields = fields.iter();
    fields
        .map(|(name, value)| (name.to_string(), value.clone()))
        .collect()
}

const GUARD: &str = "
    extern fn tell(number: int);
    enum Mood { Calm, Angry(at: Entity, since: int), Lost(Spot) }
    struct Spot { x: int, mut y: int, }
    class Bag { mut names: string[], mut best: Bag?, }
    class Pair<A, B> { mut a: A, mut b: B }
    fn first() -> int { tell(1); 3 }
    pub entity Guard {
        mut calm: int = first(),
        mut speed: float = 0.5,
        awake: bool = true,
        mut name: string = \"nobody\",
        mut friend: Entity? = null,
        mut way: Spot[] = [],
        mut mood: Mood = Mood::Calm,
        mut bag: Bag = new Bag { names: [], best: null },
        mut pair: Pair<int, string> = new Pair<int, string> { a: 1, b: \"b\" },
        mut score: int? = null,
        mut end: Result<int, string> = Result::Ok(1),
        on create { tell(2); }
    }
    pub fn live(it: Guard, friend: Entity) { let mut one = it;
        one.calm = 7;
        one.speed = 2.25;
        one.name = \"Ada\";
        one.friend = Option::Some(friend);
        one.way = [new Spot { x: 1, y: 2 }, new Spot { x: 3, y: 4 }];
        one.mood = Mood::Angry(friend, 9);
        one.bag.names.resize(1); one.bag.names[0] = \"rope\";
        one.bag.best = Option::Some(new Bag { names: [\"key\"], best: null });
        one.pair.b = \"c\";
        one.score = Option::Some(5);
        one.end = Result::Err(\"lost\");
    }
    pub fn tale(it: Guard) -> string { let mut one = it;
        one.way = [one.way[0], one.way[1], new Spot { x: 5, y: 6 }];
        one.bag.names.resize(2);
        one.way[0].y += 10;
        let since = match one.mood { Mood::Angry(_, since) => { since } _ => { 0 } };
        let friend = match one.friend { Option::Some(_) => { \"friend\" } Option::None => { \"alone\" } };
        let score = match one.score { Option::Some(n) => { n } Option::None => { 0 } };
        let best = match one.bag.best { Option::Some(bag) => { bag.names[0] } Option::None => { \"\" } };
        let end = match one.end { Result::Ok(_) => { \"ok\" } Result::Err(why) => { why } };
        $\"{one.calm} {one.speed} {one.awake} {one.name} {friend} {one.way.len()} {one.way[0].y} {since} {one.bag.names[0]} {best} {one.pair.a}{one.pair.b} {score} {end}\"
    }
";

fn tale(runtime: &mut Runtime<Host>, guard: EntityId) -> String {
    let told = call(runtime, "tale", &[Value::Entity(guard)]);
    let Value::Ref(told) = told else {
        panic!("{told:?}");
    };
    runtime.heap().read_string(told).unwrap().to_string()
}

#[test]
fn an_entity_goes_on_in_the_next_run() {
    let mut runtime = load(&[GUARD]);
    let guard = meet(&mut runtime, "Guard");
    assert_eq!(runtime.entity_fields(guard), Ok(None));
    let friend = runtime.host_mut().entities.add(None);
    call(
        &mut runtime,
        "live",
        &[Value::Entity(guard), Value::Entity(friend)],
    );
    let kept = runtime.entity_fields(guard).unwrap().unwrap();
    assert_eq!(kept[0], ("calm".into(), ShownValue::Int(7)));
    assert_eq!(kept[4], ("friend".into(), ShownValue::Entity(friend)));
    assert_eq!(runtime.entity_fields(guard).unwrap().as_ref(), Some(&kept));
    let told = tale(&mut runtime, guard);
    assert_eq!(told, "7 2.25 true Ada friend 3 12 9 rope key 1c 5 lost");

    // The same program, and one in which every number of a type and a variant is another.
    let before = "struct Other { a: int } entity Another { a: int = 1, } fn other() {}";
    let changed = GUARD.replace("enum Mood { Calm,", "enum Mood { New(a: int), Calm,");
    let changed = format!("{before}{changed}");
    assert!(changed.contains("New("));
    for source in [GUARD, &changed] {
        let mut runtime = load(&[source]);
        let guard = meet(&mut runtime, "Guard");
        give(&mut runtime, guard, "Guard", &kept).unwrap();
        let again = runtime.entity_fields(guard).unwrap().unwrap();
        if source == GUARD {
            assert_eq!(again, kept);
        }
        runtime.collect_garbage();
        assert_eq!(tale(&mut runtime, guard), told);
        // No default and no hook has run.
        assert!(runtime.host().numbers.is_empty());
        assert!(runtime.host().errors.is_empty());
    }
}

#[test]
fn given_fields_are_in_the_saved_state() {
    let module = compile(&[GUARD]).unwrap();
    let builder = || {
        let builder = RuntimeBuilder::new(module.clone());
        builder.with_host(Host::default()).with_gc()
    };
    let mut runtime = builder().build().unwrap();
    let guard = meet(&mut runtime, "Guard");
    let friend = runtime.host_mut().entities.add(None);
    let both = [Value::Entity(guard), Value::Entity(friend)];
    call(&mut runtime, "live", &both);
    let kept = runtime.entity_fields(guard).unwrap().unwrap();

    let mut next = builder().build().unwrap();
    give(&mut next, guard, "Guard", &kept).unwrap();
    let bytes = next.save().unwrap();
    let mut restored = builder().restore(&bytes).unwrap();
    assert_eq!(restored.entity_fields(guard), Ok(Some(kept)));
    assert_eq!(tale(&mut restored, guard), tale(&mut next, guard));
}

#[test]
fn fields_that_have_changed_are_an_error_and_change_nothing() {
    let source = "
        struct Spot { x: int, y: int }
        struct Place { x: int, y: int }
        enum Mood { Calm, Angry(since: int) }
        pub entity Guard {
            mut calm: int = 3, mut way: Spot[] = [], mut mood: Mood = Mood::Calm,
            mut name: string? = null,
        }
        pub fn calm(one: Guard) -> int { one.calm }
    ";
    let spot = |name: &str, fields: &[(&str, ShownValue)]| {
        ShownValue::Object(Shown {
            type_name: name.into(),
            type_args: Some(vec![]),
            fields: given(fields),
        })
    };
    let mood = |type_name: &str, name: &str, values: Vec<ShownValue>| ShownValue::Variant {
        type_name: type_name.into(),
        variant: u16::from(name == "Angry"),
        name: name.into(),
        values,
    };
    let int = ShownValue::Int;
    let right = given(&[
        ("calm", int(5)),
        (
            "way",
            ShownValue::Array(vec![spot("Spot", &[("x", int(1)), ("y", int(2))])]),
        ),
        ("mood", mood("Mood", "Angry", vec![int(4)])),
        ("name", ShownValue::Null),
    ]);
    let with = |name: &str, value: ShownValue| {
        let mut fields = right.clone();
        fields.iter_mut().find(|(one, _)| one == name).unwrap().1 = value;
        fields
    };
    let way = |value| with("way", ShownValue::Array(vec![value]));
    let missing = |field: &str| FieldsError::Missing {
        field: field.into(),
    };
    let unknown = |field: &str| FieldsError::Unknown {
        field: field.into(),
    };
    let wrong = |field: &str, needed: &str| FieldsError::WrongType {
        field: field.into(),
        needed: needed.into(),
    };
    let mut more = right.clone();
    more.push(("old".into(), int(1)));
    let mut twice = right.clone();
    twice.push(right[0].clone());

    let cases = [
        (right[1..].to_vec(), missing("calm")),
        (vec![], missing("calm")),
        (more, unknown("old")),
        (twice, unknown("calm")),
        (with("calm", ShownValue::Float(1.0)), wrong("calm", "int")),
        (with("calm", ShownValue::Null), wrong("calm", "int")),
        (with("calm", ShownValue::Opaque), wrong("calm", "int")),
        (with("name", int(1)), wrong("name", "string")),
        (with("way", int(1)), wrong("way", "Spot[]")),
        (way(int(1)), wrong("way[0]", "Spot")),
        (way(spot("Spot", &[("x", int(1))])), missing("way[0].y")),
        (
            way(spot("Spot", &[("x", int(1)), ("y", int(1)), ("z", int(1))])),
            unknown("way[0].z"),
        ),
        (
            way(spot(
                "Spot",
                &[("x", int(1)), ("y", ShownValue::Bool(true))],
            )),
            wrong("way[0].y", "int"),
        ),
        (
            way(spot("Place", &[("x", int(1)), ("y", int(1))])),
            wrong("way[0]", "Spot"),
        ),
        (
            with("mood", mood("Mood", "Gone", vec![])),
            wrong("mood", "Mood"),
        ),
        (
            with("mood", mood("Other", "Calm", vec![])),
            wrong("mood", "Mood"),
        ),
        (
            with("mood", mood("Mood", "Angry", vec![])),
            wrong("mood", "Mood"),
        ),
        (
            with("mood", mood("Mood", "Angry", vec![ShownValue::Null])),
            wrong("mood.since", "int"),
        ),
    ];
    for used in [false, true] {
        let mut runtime = load(&[source]);
        let guard = meet(&mut runtime, "Guard");
        if used {
            give(&mut runtime, guard, "Guard", &with("calm", int(8))).unwrap();
        }
        for (fields, expected) in &cases {
            let before = runtime.entity_fields(guard);
            let error = give(&mut runtime, guard, "Guard", fields);
            assert_eq!(error.as_ref(), Err(expected), "{fields:?}");
            assert_eq!(runtime.entity_fields(guard), before);
        }
        let calm = call(&mut runtime, "calm", &[Value::Entity(guard)]);
        assert_eq!(calm, Value::Int(if used { 8 } else { 3 }));
        give(&mut runtime, guard, "Guard", &right).unwrap();
        assert_eq!(runtime.entity_fields(guard), Ok(Some(right.clone())));
    }
}

#[test]
fn what_only_one_run_can_use_is_an_error() {
    let cases = [
        ("mut f: fn() = fn() { },", "", "f", "function"),
        ("mut f: Shape = new Spot { x: 1 },", "", "f", "contract"),
        (
            "mut f: int?? = Option::Some(Option::Some(1)),",
            "",
            "f",
            "option in an option",
        ),
        (
            "mut f: Node = new Node { next: null },",
            "one.f.next = Option::Some(one.f);",
            "f.next",
            "twice",
        ),
        (
            "mut a: int[] = [1], mut f: int[] = [],",
            "one.f = one.a;",
            "f",
            "twice",
        ),
        (
            "mut f: Node[] = [new Node { next: null }],",
            "one.f.resize(2); one.f[1] = one.f[0];",
            "f[1]",
            "twice",
        ),
        (
            "mut f: Node = new Node { next: null },",
            "for i in 0..300 { one.f = new Node { next: Option::Some(one.f) }; }",
            "f",
            "deep",
        ),
        // 60 values that are 2 to the power of 60 places.
        (
            "mut f: Tree = Tree::Leaf,",
            "for i in 0..60 { one.f = Tree::Both(one.f, one.f); }",
            "f",
            "too large",
        ),
    ];
    for (fields, body, field, reason) in cases {
        let source = format!(
            "contract Shape {{ fn area(self) -> int; }}
             struct Spot {{ x: int }}
             impl Shape for Spot {{ fn area(self) -> int {{ self.x }} }}
             class Node {{ mut next: Node? }}
             enum Tree {{ Leaf, Both(a: Tree, b: Tree) }}
             entity Guard {{ mut n: int = 1, {fields} }}
             pub fn live(it: Guard) {{ let mut one = it; one.n = 2; {body} }}"
        );
        let mut runtime = load(&[&source]);
        let guard = meet(&mut runtime, "Guard");
        call(&mut runtime, "live", &[Value::Entity(guard)]);
        match runtime.entity_fields(guard) {
            Err(FieldsError::NotKept {
                field: found,
                reason: why,
            }) => {
                assert!(found.starts_with(field), "{fields}: {found}");
                assert!(why.contains(reason), "{fields}: {why}");
            }
            other => panic!("{fields}: {other:?}"),
        }
    }
}

/// A struct is a value: two fields with the same one do not share it.
#[test]
fn a_struct_and_a_text_can_be_in_two_fields() {
    let source = "
        struct Spot { mut x: int }
        entity Guard { mut a: Spot = new Spot { x: 1 }, mut b: Spot = new Spot { x: 1 },
                       mut c: string = \"c\", mut d: string = \"d\", }
        pub fn live(it: Guard) { let mut one = it; one.b = one.a; one.d = one.c; }
        pub fn next(it: Guard) -> int { let mut one = it; one.a.x = 5; one.b.x }
    ";
    let mut runtime = load(&[source]);
    let guard = meet(&mut runtime, "Guard");
    call(&mut runtime, "live", &[Value::Entity(guard)]);
    let kept = runtime.entity_fields(guard).unwrap().unwrap();
    let mut runtime = load(&[source]);
    give(&mut runtime, guard, "Guard", &kept).unwrap();
    let entity_type = runtime.domain().find_entity_type("Guard");
    let guard = [Value::Entity(guard)];
    assert!(entity_type.is_some());
    assert_eq!(call(&mut runtime, "next", &guard), Value::Int(1));
}

#[test]
fn a_type_without_all_defaults_can_be_used_again() {
    let source = "
        pub entity Guard<T> { mut thing: T, mut all: T[] = [], }
        pub fn thing(it: Guard<string>) -> string { let mut one = it; one.all = [one.thing]; one.all[0] }
        pub fn make() -> Guard<string> { new Guard<string> { thing: \"rope\" } }
    ";
    let mut runtime = load(&[source]);
    let Value::Entity(guard) = call(&mut runtime, "make", &[]) else {
        panic!("it makes an entity");
    };
    let kept = runtime.entity_fields(guard).unwrap().unwrap();
    assert_eq!(kept[0].1, ShownValue::String("rope".into()));

    let mut runtime = load(&[source]);
    let guard = meet(&mut runtime, "Guard<string>");
    let wrong = give(&mut runtime, guard, "Guard<int>", &kept);
    let needed = "int".to_string();
    let field = "thing".to_string();
    assert_eq!(wrong, Err(FieldsError::WrongType { field, needed }));
    give(&mut runtime, guard, "Guard<string>", &kept).unwrap();
    call(&mut runtime, "thing", &[Value::Entity(guard)]);
}

#[test]
fn only_a_complete_entity_of_the_same_type_gets_fields() {
    let source = "
        extern fn tell(number: int);
        pub entity Guard { mut calm: int = 3, on destroy { tell(self.calm); } }
        pub entity Cat { mut calm: int = 4, }
        pub entity Plain { on interact(who: Entity) { } }
        global mut one: Guard? = null;
        pub fn calm(one: Guard) -> int { one.calm }
        pub fn destroy(one: Guard) { Entity.destroy(one); }
    ";
    let mut runtime = load(&[source]);
    let guard = meet(&mut runtime, "Guard");
    let calm = |number| given(&[("calm", ShownValue::Int(number))]);
    give(&mut runtime, guard, "Guard", &calm(5)).unwrap();
    let other = give(&mut runtime, guard, "Cat", &calm(5));
    assert_eq!(other, Err(FieldsError::OtherType));
    // Fields that are in use are replaced.
    let it = [Value::Entity(guard)];
    assert_eq!(call(&mut runtime, "calm", &it), Value::Int(5));
    give(&mut runtime, guard, "Guard", &calm(6)).unwrap();
    assert_eq!(call(&mut runtime, "calm", &it), Value::Int(6));

    // In the middle of its end.
    let task = runtime
        .fire_event(guard, HookKind::Destroy, vec![])
        .unwrap();
    assert!(task.is_some());
    assert_eq!(
        runtime.entity_fields(guard),
        Err(FieldsError::EntityChanges)
    );
    let late = give(&mut runtime, guard, "Guard", &calm(7));
    assert_eq!(late, Err(FieldsError::EntityChanges));
    runtime.tick(0.0, ExecutionLimit::None);
    assert_eq!(runtime.host().numbers, [6]);

    // A type without script fields has none to keep.
    let plain = meet(&mut runtime, "Plain");
    assert_eq!(runtime.entity_fields(plain), Ok(None));
    assert_eq!(give(&mut runtime, plain, "Plain", &vec![]), Ok(()));
    let unknown = give(&mut runtime, plain, "Plain", &calm(1));
    assert!(matches!(unknown, Err(FieldsError::Unknown { .. })));

    // Types that are none of this program.
    for (module, row) in [(99, 0), (1, 999), (0, 0)] {
        let wrong = writ_runtime::EntityType::new(module, row);
        let error = runtime.set_entity_fields(plain, &wrong, &[]);
        assert_eq!(error, Err(FieldsError::NoSuchType));
    }
}

/// Values of the host can be as deep as it likes, and a half-made object has no end.
#[test]
fn a_refused_value_leaves_nothing_behind() {
    let source = "
        extern fn tell(number: int);
        class Node { mut next: Node?, mut n: int, on finalize { tell(self.n); } }
        pub entity Guard { mut node: Node? = null, mut n: int = 1, }
        pub fn drop(it: Guard) { let mut one = it; one.node = null; }
    ";
    let module = compile(&[source]).unwrap();
    let builder = RuntimeBuilder::new(module).with_host(Host::default());
    let mut runtime = builder.with_gc().build().unwrap();
    let guard = meet(&mut runtime, "Guard");
    let chain = |length: i64| {
        (0..length).fold(ShownValue::Null, |next, n| {
            ShownValue::Object(Shown {
                type_name: "Node".into(),
                type_args: None,
                fields: given(&[("next", next), ("n", ShownValue::Int(n))]),
            })
        })
    };
    let fields = |node, n| given(&[("node", node), ("n", n)]);
    let deep = give(
        &mut runtime,
        guard,
        "Guard",
        &fields(chain(500), ShownValue::Int(1)),
    );
    assert!(matches!(deep, Err(FieldsError::NotKept { .. })), "{deep:?}");
    let wrong = fields(chain(3), ShownValue::Null);
    assert!(give(&mut runtime, guard, "Guard", &wrong).is_err());
    runtime.collect_garbage();
    runtime.tick(0.0, ExecutionLimit::None);
    assert!(runtime.host().numbers.is_empty());

    let right = fields(chain(3), ShownValue::Int(1));
    give(&mut runtime, guard, "Guard", &right).unwrap();
    runtime.collect_garbage();
    runtime.tick(0.0, ExecutionLimit::None);
    assert!(runtime.host().numbers.is_empty());
    call(&mut runtime, "drop", &[Value::Entity(guard)]);
    runtime.collect_garbage();
    runtime.tick(0.0, ExecutionLimit::None);
    let mut ended = runtime.host().numbers.clone();
    ended.sort();
    assert_eq!(ended, [0, 1, 2]);
}

const CALM: &str = "
    extern fn tell(number: int);
    class Box { mut one: Entity? }
    pub entity Guard { mut calm: int = 3, mut friend: Entity? = null,
        on destroy { tell(9); }
    }
    pub entity Cat { mut name: string = \"cat\", }
    global mut held: Entity? = null;
    global mut boxes: Box[] = [];
    fn child(one: Guard) -> Guard { one }
    pub fn worry(it: Guard) -> int { let mut one = it; one.calm -= 1; one.calm }
    pub fn calm(one: Guard) -> int { one.calm }
    pub fn befriend(it: Guard, other: Entity) { let mut one = it; one.friend = Option::Some(other); }
    pub fn hold(one: Entity) { held = Option::Some(one); }
    pub fn pack(one: Entity) { boxes = [new Box { one: Option::Some(one) }]; }
    pub fn drop() { held = null; boxes = []; }
    pub fn give(one: Guard) -> Guard { one }
    pub fn spawned(one: Guard) { let task = spawn child(one); let same = join task; }
    pub fn slow(it: Guard) -> int { let mut one = it; one.calm = 7; for n in 0..50 { one.calm += 1; } one.calm }
";

/// A runtime of this program with each kind of heap.
fn with_both_heaps(source: &str, check: impl Fn(&dyn Fn() -> RuntimeBuilder<Host>)) {
    let module = compile(&[source]).unwrap_or_else(|errors| panic!("{errors:?}"));
    for uses_gc in [false, true] {
        check(&|| {
            let builder = RuntimeBuilder::new(module.clone()).with_host(Host::default());
            if uses_gc { builder.with_gc() } else { builder }
        });
    }
}

#[test]
fn a_runtime_is_as_new_for_the_next_run() {
    with_both_heaps(CALM, |builder| {
        let mut runtime = builder().build().unwrap();
        let mut calm = 1000;
        for run in 0..500 {
            // Each run has its own list of entities, and the same number is another one.
            runtime.host_mut().entities = Default::default();
            let name = if run % 2 == 0 { "Guard" } else { "Cat" };
            let first = meet(&mut runtime, name);
            let guard = meet(&mut runtime, "Guard");
            assert_eq!(runtime.entity_fields(first), Ok(None));
            assert_eq!(runtime.entity_fields(guard), Ok(None));
            let fields = [
                ("calm", ShownValue::Int(calm)),
                ("friend", ShownValue::Null),
            ];
            give(&mut runtime, guard, "Guard", &given(&fields)).unwrap();
            if name == "Guard" {
                // Without fields from the host it starts with the defaults again.
                let worry = call(&mut runtime, "worry", &[Value::Entity(first)]);
                assert_eq!(worry, Value::Int(2));
            } else {
                let fields = given(&[("name", ShownValue::String("Tom".into()))]);
                give(&mut runtime, first, "Cat", &fields).unwrap();
            }
            calm -= 1;
            let worry = call(&mut runtime, "worry", &[Value::Entity(guard)]);
            assert_eq!(worry, Value::Int(calm));
            let kept = runtime.entity_fields(guard).unwrap().unwrap();
            assert_eq!(kept[0].1, ShownValue::Int(calm));

            assert_eq!(runtime.forget_entities(), Ok(vec![]));
            assert!(runtime.entity_registry().is_empty());
            runtime.collect_garbage();
        }
        // No `on destroy` has run, and nothing of a run is left in the saved state.
        assert!(runtime.host().numbers.is_empty());
        let mut fresh = builder().build().unwrap();
        assert_eq!(runtime.save().unwrap().len(), fresh.save().unwrap().len());
    });
}

#[test]
fn what_something_still_holds_stays_as_it_is() {
    with_both_heaps(CALM, |builder| {
        for hold in ["hold", "pack"] {
            let mut runtime = builder().build().unwrap();
            let held = meet(&mut runtime, "Guard");
            let friend = meet(&mut runtime, "Guard");
            let plain = runtime.host_mut().entities.add(None);
            let lost = meet(&mut runtime, "Guard");
            let as_value = Value::Entity;
            for guard in [held, friend, lost] {
                call(&mut runtime, "worry", &[as_value(guard)]);
            }
            // What a field names is held like the entity itself, also without own fields.
            call(
                &mut runtime,
                "befriend",
                &[as_value(held), as_value(friend)],
            );
            call(
                &mut runtime,
                "befriend",
                &[as_value(friend), as_value(plain)],
            );
            call(&mut runtime, hold, &[as_value(held)]);

            let bytes = runtime.save().unwrap();
            let mut restored = builder().restore(&bytes).unwrap();
            assert_eq!(restored.forget_entities(), Ok(vec![held, friend, plain]));
            assert_eq!(runtime.forget_entities(), Ok(vec![held, friend, plain]));
            let after = runtime.save().unwrap();
            assert_eq!(restored.save().unwrap(), after);
            assert!(after.len() < bytes.len());
            let mut again = builder().restore(&after).unwrap();
            assert_eq!(again.forget_entities(), Ok(vec![held, friend, plain]));

            runtime.collect_garbage();
            for guard in [held, friend] {
                assert_eq!(
                    call(&mut runtime, "calm", &[as_value(guard)]),
                    Value::Int(2)
                );
            }
            assert_eq!(runtime.entity_fields(lost), Ok(None));
            assert_eq!(call(&mut runtime, "calm", &[as_value(lost)]), Value::Int(3));

            call(&mut runtime, "drop", &[]);
            assert_eq!(runtime.forget_entities(), Ok(vec![]));
            assert!(runtime.entity_registry().is_empty());
        }
    });
}

#[test]
fn results_and_values_of_the_host_hold_an_entity() {
    with_both_heaps(CALM, |builder| {
        let mut runtime = builder().build().unwrap();
        let guard = meet(&mut runtime, "Guard");
        let method = runtime.find_method("give").unwrap();
        let task = runtime
            .spawn_task(method, vec![Value::Entity(guard)])
            .unwrap();
        runtime.tick(0.0, ExecutionLimit::None);
        assert_eq!(runtime.forget_entities(), Ok(vec![guard]));
        runtime.forget_task(task);
        assert_eq!(runtime.forget_entities(), Ok(vec![]));

        // A task that a script has started and that nobody can join any more holds nothing.
        call(&mut runtime, "spawned", &[Value::Entity(guard)]);
        assert_eq!(runtime.forget_entities(), Ok(vec![]));
    });
}

#[test]
fn nothing_is_forgotten_while_a_script_runs() {
    with_both_heaps(CALM, |builder| {
        let mut runtime = builder().build().unwrap();
        let guard = meet(&mut runtime, "Guard");
        let other = meet(&mut runtime, "Guard");
        call(&mut runtime, "worry", &[Value::Entity(other)]);
        let method = runtime.find_method("slow").unwrap();
        let task = runtime
            .spawn_task(method, vec![Value::Entity(guard)])
            .unwrap();
        for _ in 0..5 {
            runtime.tick(0.0, ExecutionLimit::Instructions(20));
            let before = runtime.save().unwrap();
            assert_eq!(runtime.forget_entities(), Err(ForgetError::TaskRuns(task)));
            assert_eq!(runtime.save().unwrap(), before);
            runtime = {
                let mut restored = builder().restore(&before).unwrap();
                std::mem::swap(restored.host_mut(), runtime.host_mut());
                restored
            };
        }
        while runtime.return_value(task).is_none() {
            runtime.tick(0.0, ExecutionLimit::None);
        }
        assert_eq!(runtime.return_value(task), Some(Value::Int(57)));
        let worried = runtime.entity_fields(other).unwrap().unwrap();
        assert_eq!(worried[0].1, ShownValue::Int(2));

        let end = runtime
            .fire_event(guard, HookKind::Destroy, vec![])
            .unwrap();
        let error = Err(ForgetError::TaskRuns(end.unwrap()));
        assert_eq!(runtime.forget_entities(), error);
        runtime.tick(0.0, ExecutionLimit::None);
        assert_eq!(runtime.forget_entities(), Ok(vec![]));
    });
}

/// The host may still have the handle, but a script that gets it finds no old fields.
#[test]
fn a_forgotten_entity_that_is_gone_is_an_error() {
    with_both_heaps(CALM, |builder| {
        let mut runtime = builder().build().unwrap();
        let guard = meet(&mut runtime, "Guard");
        call(&mut runtime, "worry", &[Value::Entity(guard)]);
        assert_eq!(runtime.forget_entities(), Ok(vec![]));
        assert!(runtime.host_mut().entities.remove(guard));
        let other = meet(&mut runtime, "Guard");
        assert_ne!(guard, other);
        let calm = runtime.find_method("calm").unwrap();
        let crash = runtime
            .call_sync(calm, vec![Value::Entity(guard)])
            .unwrap_err();
        assert!(crash.message.contains("is not alive"), "{}", crash.message);
        assert_eq!(
            call(&mut runtime, "calm", &[Value::Entity(other)]),
            Value::Int(3)
        );
    });
}

/// An `on finalize` that is still to come sees what it has seen before.
#[test]
fn an_on_finalize_that_waits_holds_its_entities() {
    let source = "
        extern fn tell(number: int);
        pub entity Guard { mut calm: int = 3, on finalize { tell(self.calm); } }
        class Note { one: Guard, on finalize { tell(self.one.calm); } }
        pub fn note(it: Guard) { let mut one = it; one.calm = 5; let note = new Note { one: one }; }
        pub fn destroy(one: Guard) { Entity.destroy(one); }
    ";
    let module = compile(&[source]).unwrap();
    let builder = RuntimeBuilder::new(module).with_host(Host::default());
    let mut runtime = builder.with_gc().build().unwrap();
    let guard = meet(&mut runtime, "Guard");
    call(&mut runtime, "note", &[Value::Entity(guard)]);
    assert_eq!(runtime.forget_entities(), Ok(vec![guard]));
    runtime.collect_garbage();
    assert!(matches!(
        runtime.forget_entities(),
        Err(ForgetError::TaskRuns(_))
    ));
    runtime.tick(0.0, ExecutionLimit::None);
    assert_eq!(runtime.host().numbers, [5]);
    assert_eq!(runtime.forget_entities(), Ok(vec![]));

    let calm = given(&[("calm", ShownValue::Int(6))]);
    give(&mut runtime, guard, "Guard", &calm).unwrap();
    call(&mut runtime, "destroy", &[Value::Entity(guard)]);
    assert_eq!(runtime.forget_entities(), Err(ForgetError::EntityChanges));
    runtime.collect_garbage();
    runtime.tick(0.0, ExecutionLimit::None);
    assert_eq!(runtime.host().numbers, [5, 6]);
    assert_eq!(runtime.forget_entities(), Ok(vec![]));
    assert!(runtime.entity_registry().is_empty());
}
