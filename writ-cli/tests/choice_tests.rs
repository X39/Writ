//! Choices in a dialogue, and the kinds that scripts define (spec 1.14.4, 1.14.6, 1.30.2).

mod common;

use common::{Host, compile, load};
use writ_runtime::{
    EntityId, ExecutionLimit, HostRequest, HostResponse, LogLevel, NullHost, RequestId, Runtime,
    RuntimeBuilder, RuntimeHost, ShownValue, TaskState, Value,
};

/// The four kinds of the specification's examples: options that can be locked, options that
/// go away once they were chosen, a time limit, and pictures.
const KINDS: &str = "
    pub struct LockedOpt {
        pub label: Text,
        pub body: fn() -> Option<fn()>,
        pub when: bool = true,
        pub reason: Text = new Text { key: \"\", text: \"\" },
    }
    pub struct WithReasons { pub options: LockedOpt[] }
    impl ChoiceKind for WithReasons {
        fn run(mut self) -> Option<fn()> {
            let at = choice(self);
            if at == null { return null; }
            let body = self.options[at!].body;
            body()
        }
    }

    pub struct OnceOpt {
        pub label: Text,
        pub body: fn() -> Option<fn()>,
        pub once: bool = true,
        pub leaves: bool = false,
    }
    pub class Loop { pub mut options: OnceOpt[], pub title: string }
    impl ChoiceKind for Loop {
        fn run(mut self) -> Option<fn()> {
            while self.options.len() > 0 {
                let at = choice(self);
                if at == null { return null; }
                let chosen = self.options[at!];
                let go = chosen.body;
                let next = go();
                if next != null || chosen.leaves { return next; }
                if chosen.once { self.options = without(self.options, at!); }
            }
            null
        }
    }
    fn without(all: OnceOpt[], at: int) -> OnceOpt[] {
        let mut rest = all.slice(0, all.len());
        for i in at..all.len() - 1 { rest[i] = all[i + 1]; }
        rest.resize(all.len() - 1);
        rest
    }

    pub struct Timed { pub options: ChoiceOpt[], pub seconds: float, pub otherwise: int? = null }
    impl ChoiceKind for Timed {
        fn run(mut self) -> Option<fn()> {
            let at = choice(self);
            let body = if at == null {
                if self.otherwise == null { return null; }
                self.options[self.otherwise!].body
            } else {
                self.options[at!].body
            };
            body()
        }
    }

    pub enum Look { Plain, Framed(width: int) }
    pub struct PictureOpt {
        pub label: Text,
        pub body: fn() -> Option<fn()>,
        pub picture: string,
        pub look: Look = Look::Plain,
        pub tags: string[] = [],
        pub shown: fn() -> bool = fn() -> bool { true },
    }
    pub struct Pictures<T> { pub options: PictureOpt[], pub about: T }
    impl<T> ChoiceKind for Pictures<T> {
        fn run(mut self) -> Option<fn()> {
            let at = choice(self);
            if at == null { return null; }
            let body = self.options[at!].body;
            body()
        }
    }
";

/// Run the dialogue `main` with these selections and give the numbers that it tells.
fn told(files: &[&str], select: &[Option<i64>]) -> (Vec<i64>, Runtime<Host>) {
    let mut runtime = load(files);
    runtime.host_mut().select = select.iter().copied().collect();
    let main = runtime.find_method("main").unwrap();
    runtime
        .call_sync(main, vec![])
        .unwrap_or_else(|crash| panic!("{}", crash.format_stacktrace()));
    (runtime.host().numbers.clone(), runtime)
}

fn text(runtime: &Runtime<Host>, show: usize, option: usize, field: &str) -> (String, String) {
    let (_, options) = &runtime.host().shown[show];
    let (key, text) = options[option].text(field).unwrap();
    (key.to_string(), text.to_string())
}

fn errors(source: &str) -> Vec<String> {
    compile(&[KINDS, source]).expect_err(source)
}

#[test]
fn the_selected_option_runs() {
    let source = "
        extern fn tell(number: int);
        pub dlg main {
            $ let mut count = 1;
            $ choice {
                \"One\" { $ tell(1); $ count += 1; }
                \"Two\" #two { $ tell(2); $ count += 2; }
            }
            $ tell(count * 10);
        }
    ";
    for (select, expected) in [
        (Some(0), vec![1, 20]),
        (Some(1), vec![2, 30]),
        (None, vec![10]),
    ] {
        let (numbers, runtime) = told(&[source], &[select]);
        assert_eq!(numbers, expected);
        let (kind, options) = &runtime.host().shown[0];
        assert_eq!(
            (kind.type_name.as_str(), options.len()),
            ("writ::Choice", 2)
        );
        assert_eq!(options[0].type_name, "writ::ChoiceOpt");
        let names: Vec<_> = options[0].fields.iter().map(|(name, _)| name).collect();
        assert_eq!(names, ["label"], "the body is for the script only");
        assert_eq!(text(&runtime, 0, 1, "label"), ("two".into(), "Two".into()));
    }
}

#[test]
fn an_option_that_is_not_there_is_an_error() {
    let source = "pub dlg main { $ choice { \"One\" { } \"Two\" { } } }";
    for wrong in [2, -1] {
        let mut runtime = load(&[source]);
        runtime.host_mut().select = [Some(wrong)].into();
        let main = runtime.find_method("main").unwrap();
        let crash = runtime.call_sync(main, vec![]).unwrap_err();
        let expected = format!("selects option {wrong} of 2");
        assert!(crash.message.contains(&expected), "{}", crash.message);
    }
}

#[test]
fn a_host_has_to_know_the_kind() {
    let source = "pub dlg main { $ choice<WithReasons> { \"One\" (when: false) { } } }";
    let module = compile(&[KINDS, source]).unwrap();
    let mut runtime: Runtime<NullHost> = RuntimeBuilder::new(module).build().unwrap();
    let main = runtime.find_method("main").unwrap();
    let crash = runtime.call_sync(main, vec![]).unwrap_err();
    assert!(crash.message.contains("WithReasons"), "{}", crash.message);
}

#[test]
fn options_can_be_locked_with_a_reason() {
    let source = "
        extern fn tell(number: int);
        fn has_key() -> bool { tell(0); false }
        pub dlg main {
            $ choice<WithReasons> {
                \"Open it.\" #open (when: has_key(), reason: \"You need a key.\" #locked) {
                    $ tell(1);
                }
                \"Kick it.\" (when: 1 > 2, reason: \"Too heavy.\") { }
                \"Leave it.\" #leave { $ tell(2); }
            }
        }
    ";
    let (numbers, runtime) = told(&[KINDS, source], &[Some(2)]);
    assert_eq!(numbers, [0, 2], "the values are worked out once");
    let (kind, options) = &runtime.host().shown[0];
    assert_eq!(kind.type_name, "WithReasons");
    assert!(kind.fields.is_empty());
    let when = options.iter().map(|option| option.field("when").unwrap());
    let when: Vec<_> = when.cloned().collect();
    let truth = ShownValue::Bool;
    assert_eq!(when, [truth(false), truth(false), truth(true)]);
    let reason = |option| text(&runtime, 0, option, "reason");
    assert_eq!(reason(0), ("locked".into(), "You need a key.".into()));
    assert_eq!(reason(1).1, "Too heavy.");
    assert_eq!(reason(1).0.len(), 8, "a text gets a localization key");
    assert_eq!(reason(2), (String::new(), String::new()));
}

#[test]
fn a_kind_can_show_its_options_again() {
    let source = "
        extern fn tell(number: int);
        pub dlg main {
            $ choice<Loop>(title: \"Ask\") {
                \"A\" { $ tell(1); }
                \"B\" (once: false) { $ tell(2); }
                \"C\" (leaves: true) { $ tell(3); }
            }
            $ tell(4);
        }
    ";
    let select = [Some(1), Some(0), Some(0), Some(1)];
    let (numbers, runtime) = told(&[KINDS, source], &select);
    assert_eq!(numbers, [2, 1, 2, 3, 4]);
    let shown = runtime.host().shown.iter();
    let counts: Vec<_> = shown.map(|(_, options)| options.len()).collect();
    assert_eq!(counts, [3, 3, 2, 2]);
    let title = runtime.host().shown[0].0.field("title");
    assert_eq!(title, Some(&ShownValue::String("Ask".into())));
}

#[test]
fn a_time_limit_can_select_an_option() {
    let source = "
        extern fn tell(number: int);
        pub dlg main {
            $ choice<Timed>(seconds: 2.5, otherwise: Option::Some(1)) { \"A\" { $ tell(1); } \"B\" { $ tell(2); } }
            $ choice<Timed>(seconds: 4.0) { \"A\" { $ tell(3); } }
        }
    ";
    let (numbers, runtime) = told(&[KINDS, source], &[None, None]);
    assert_eq!(numbers, [2]);
    let (kind, _) = &runtime.host().shown[0];
    assert_eq!(kind.field("seconds"), Some(&ShownValue::Float(2.5)));
    assert_eq!(kind.field("otherwise"), Some(&ShownValue::Int(1)));
    let (kind, _) = &runtime.host().shown[1];
    assert_eq!(kind.field("otherwise"), Some(&ShownValue::Null));
}

#[test]
fn the_host_sees_every_field() {
    let source = "
        pub struct Place { pub name: string, pub at: float }
        pub dlg main {
            $ choice<Pictures<Place>>(about: new Place { name: \"inn\", at: 1.5 }) {
                \"A\" (picture: \"a\" + \".png\", look: Look::Framed(3), tags: [\"x\", \"y\"]) { }
            }
        }
    ";
    let (_, runtime) = told(&[KINDS, source], &[Some(0)]);
    let (kind, options) = &runtime.host().shown[0];
    let Some(ShownValue::Object(about)) = kind.field("about") else {
        panic!("{kind:?}")
    };
    assert_eq!(about.type_name, "Place");
    assert_eq!(about.type_args, Some(vec![]));
    assert_eq!(kind.type_name, "Pictures");
    assert_eq!(kind.type_args, Some(vec!["Place".to_string()]));
    assert_eq!(about.field("at"), Some(&ShownValue::Float(1.5)));
    let string = |text: &str| ShownValue::String(text.into());
    let option = &options[0];
    assert_eq!(option.field("picture"), Some(&string("a.png")));
    let tags = ShownValue::Array(vec![string("x"), string("y")]);
    assert_eq!(option.field("tags"), Some(&tags));
    let look = ShownValue::Variant {
        type_name: "Look".into(),
        variant: 1,
        name: "Framed".into(),
        values: vec![ShownValue::Int(3)],
    };
    assert_eq!(option.field("look"), Some(&look));
    assert_eq!(option.field("shown"), Some(&ShownValue::Opaque));
}

/// A value that is nested without end in sight does not overflow the stack of the host.
#[test]
fn the_host_sees_only_the_first_of_many_nested_values() {
    let source = "
        pub enum Chain { End, Link(next: Chain) }
        pub fn chain(length: int) -> Chain {
            let mut chain = Chain::End;
            for i in 0..length { chain = Chain::Link(chain); }
            chain
        }
        pub dlg main {
            $ choice<Pictures<Chain>>(about: chain(100000)) { \"A\" (picture: \"a\", look: Look::Plain, tags: [\"x\"]) { } }
        }
    ";
    let (_, runtime) = told(&[KINDS, source], &[Some(0)]);
    let (kind, _) = &runtime.host().shown[0];
    let mut value = kind.field("about").unwrap();
    let mut depth = 0;
    while let ShownValue::Variant { values, .. } = value {
        (value, depth) = (&values[0], depth + 1);
    }
    assert!(depth > 100, "{depth}");
    assert_eq!(value, &ShownValue::Opaque);
}

/// Spec 1.14.6: `->` in an option ends the whole dialogue.
#[test]
fn an_option_can_lead_to_another_dialogue() {
    let source = "
        extern fn tell(number: int);
        fn number(n: int) -> int { tell(n); n }
        dlg cellar(depth: int) { $ tell(depth); }
        pub dlg main {
            $ let mut depth = 5;
            $ choice {
                \"Down\" { $ depth += 1; -> cellar(number(depth) * 10) }
                \"Maybe\" { $ if depth > 5 { -> cellar(7) } $ tell(8); }
                \"Stay\" { $ tell(1); }
            }
            $ tell(2);
        }
    ";
    for (select, expected) in [(0, vec![6, 60]), (1, vec![8, 2]), (2, vec![1, 2])] {
        let (numbers, _) = told(&[source], &[Some(select)]);
        assert_eq!(numbers, expected);
    }
}

#[test]
fn a_choice_in_an_option_leads_on_too() {
    let source = "
        extern fn tell(number: int);
        enum Way { Up, Down }
        dlg cellar { $ tell(9); }
        pub dlg main {
            $ let way = Way::Down;
            $ choice {
                \"On\" {
                    $ match way {
                        Way::Up => { -> main }
                        Way::Down => {
                            $ choice<WithReasons> {
                                \"Cellar\" { -> cellar }
                                \"Wait\" { $ tell(1); }
                            }
                            $ tell(2);
                        }
                    }
                    $ tell(3);
                }
            }
            $ tell(4);
        }
    ";
    let (numbers, _) = told(&[KINDS, source], &[Some(0), Some(0)]);
    assert_eq!(numbers, [9]);
    let (numbers, _) = told(&[KINDS, source], &[Some(0), Some(1)]);
    assert_eq!(numbers, [1, 2, 3, 4]);
}

/// Spec 1.26.2: equal texts of a dialogue are counted in the order of the source.
#[test]
fn every_text_has_its_own_key() {
    let source = "
        pub dlg main {
            $ choice<WithReasons> {
                \"No\" (reason: \"No\") { $ choice { \"No\" { } \"Yes\" #yes { } } }
                \"No\" { }
            }
        }
    ";
    let (_, runtime) = told(&[KINDS, source], &[Some(0), None]);
    let keys = [
        text(&runtime, 0, 0, "label").0,
        text(&runtime, 0, 0, "reason").0,
        text(&runtime, 1, 0, "label").0,
        text(&runtime, 0, 1, "label").0,
    ];
    let key = |index: u32| {
        let input = format!("\0main\0\0\"No\"\0{index}");
        let hash = input.bytes().fold(0x811c9dc5u32, |hash, byte| {
            (hash ^ u32::from(byte)).wrapping_mul(0x01000193)
        });
        format!("{hash:08x}")
    };
    assert_eq!(keys, [key(0), key(1), key(2), key(3)]);
    let twice = "pub dlg main { $ choice { \"A\" #one { } \"B\" #one { } } }";
    assert!(compile(&[twice]).is_err());
}

#[test]
fn code_can_make_a_choice() {
    let source = "
        extern fn tell(number: int);
        pub fn main() {
            let mut one = new Choice { options: [
                new ChoiceOpt {
                    label: new Text { key: \"a\", text: \"A\" },
                    body: fn() -> Option<fn()> { tell(1); Option::Some(fn() { tell(2); }) },
                },
            ] };
            if let Option::Some(next) = one.run() { next(); }
            if choice(one) != null { tell(9); }
            if one.options[0].label == new Text { key: \"a\", text: \"A\" } { tell(3); }
        }
    ";
    let (numbers, _) = told(&[source], &[Some(0), None]);
    assert_eq!(numbers, [1, 2, 3]);
}

#[test]
fn names_of_a_script_go_first() {
    let source = "
        pub struct Text { pub size: int }
        pub struct Choice { pub number: int }
        pub fn main() -> int { return new Text { size: 2 }.size + new Choice { number: 3 }.number; }
        pub dlg talk { $ choice { \"A\" { } } }
    ";
    assert_eq!(common::run(&[source], "main"), Value::Int(5));
}

#[test]
fn a_kind_has_to_fit() {
    for (types, kind, expected) in [
        ("", "int", "is no kind"),
        ("pub struct K { pub options: ChoiceOpt[] }", "K", "is no kind"),
        (
            "pub struct K { pub other: int } impl ChoiceKind for K { fn run(mut self) -> Option<fn()> { null } }",
            "K",
            "is no kind",
        ),
        (
            "pub struct K { pub options: int[] } impl ChoiceKind for K { fn run(mut self) -> Option<fn()> { null } }",
            "K",
            "is no kind",
        ),
        (
            "pub struct O { pub label: string, pub body: fn() -> Option<fn()> }
             pub struct K { pub options: O[] } impl ChoiceKind for K { fn run(mut self) -> Option<fn()> { null } }",
            "K",
            "is no kind",
        ),
        (
            "pub struct O { pub label: Text, pub body: fn() }
             pub struct K { pub options: O[] } impl ChoiceKind for K { fn run(mut self) -> Option<fn()> { null } }",
            "K",
            "is no kind",
        ),
    ] {
        let source = format!("{types} pub dlg main {{ $ choice<{kind}> {{ \"A\" {{ }} }} }}");
        let found = errors(&source);
        assert_eq!(found.len(), 1, "{source}: {found:?}");
        assert!(found[0].contains(expected), "{source}: {found:?}");
    }
}

#[test]
fn values_in_parentheses_are_checked() {
    for (choice, expected) in [
        ("<Timed>(seconds: 1.0, options: []) { }", "gives `options`"),
        ("<Timed> { }", "seconds"),
        ("<Timed>(seconds: 1.0, seconds: 2.0) { }", "more than once"),
        ("<Timed>(seconds: 1.0, colour: 2) { }", "colour"),
        ("<Timed>(seconds: \"a\") { }", "mismatch"),
        ("<Loop>(title: \"a\" #key) { }", "is no `Text`"),
        (
            "<WithReasons> { \"A\" (label: \"B\") { } }",
            "gives `label`",
        ),
        ("<WithReasons> { \"A\" (body: 1) { } }", "gives `body`"),
        ("<WithReasons> { \"A\" (when: 1) { } }", "mismatch"),
        (
            "<WithReasons> { \"A\" (reason: \"a\" + \"b\") { } }",
            "mismatch",
        ),
        ("<WithReasons> { \"A\" { $ { return; } } }", ""),
    ] {
        let source = format!("pub dlg main {{ $ choice{choice} }}");
        let found = errors(&source);
        assert_eq!(found.len(), 1, "{source}: {found:?}");
        assert!(found[0].contains(expected), "{source}: {found:?}");
    }
}

/// Answers a choice later.
#[derive(Default)]
struct Slow {
    asked: Vec<RequestId>,
    numbers: Vec<i64>,
}

impl RuntimeHost for Slow {
    fn on_request(&mut self, id: RequestId, request: &HostRequest) -> HostResponse {
        match request {
            HostRequest::Choice { .. } => {
                self.asked.push(id);
                HostResponse::Suspend
            }
            HostRequest::ExternCall { args, .. } => {
                self.numbers
                    .extend(args.iter().filter_map(|value| match value {
                        Value::Int(number) => Some(*number),
                        _ => None,
                    }));
                HostResponse::Value(Value::Void)
            }
            _ => HostResponse::Confirmed,
        }
    }

    fn on_log(&mut self, _: LogLevel, _: &str) {}
}

#[test]
fn the_host_can_answer_later() {
    // What another task changes in the meantime is not shown, and does not ask again.
    let source = "
        extern fn tell(number: int);
        pub global mut kept: Loop? = null;
        fn change() { let mut one = kept!; one.options = []; tell(5); }
        pub fn main() {
            let mut one = new Loop { title: \"a\", options: [new OnceOpt {
                label: new Text { key: \"a\", text: \"A\" },
                body: fn() -> Option<fn()> { null },
            }] };
            kept = Option::Some(one);
            spawn change();
            let at = choice(one);
            tell(at!);
        }
    ";
    let module = compile(&[KINDS, source]).unwrap();
    let builder = RuntimeBuilder::new(module).with_host(Slow::default());
    let mut runtime = builder.build().unwrap();
    let main = runtime.find_method("main").unwrap();
    let task = runtime.spawn_task(main, vec![]).unwrap();
    runtime.tick(0.0, ExecutionLimit::None);
    runtime.tick(0.0, ExecutionLimit::None);
    assert_eq!(runtime.host().numbers, [5]);
    let id = runtime.host().asked[0];
    runtime
        .confirm(id, HostResponse::Value(Value::Int(0)))
        .unwrap();
    runtime.tick(0.0, ExecutionLimit::None);
    assert_eq!(runtime.host().asked.len(), 1);
    assert_eq!(runtime.host().numbers, [5, 0]);
    assert_eq!(runtime.task_state(task), Some(TaskState::Completed));
}

/// An entity in a field is its handle, and an object in itself ends the description.
#[test]
fn handles_and_circles() {
    let source = "
        entity Wolf {}
        pub class Ring { pub options: ChoiceOpt[] = [], pub mut next: Ring? = null, pub wolf: Entity = new Wolf {} }
        impl ChoiceKind for Ring { fn run(mut self) -> Option<fn()> { null } }
        pub fn main() {
            let mut ring = new Ring {};
            ring.next = Option::Some(ring);
            let none = choice(ring);
        }
    ";
    let (_, runtime) = told(&[source], &[None]);
    let (kind, _) = &runtime.host().shown[0];
    assert_eq!(kind.field("next"), Some(&ShownValue::Opaque));
    let wolf = ShownValue::Entity(EntityId::new(0, 0));
    assert_eq!(kind.field("wolf"), Some(&wolf));
}
