//! Saving the state of scripts that wait, and going on with it (spec 2.13).

mod common;

use common::{Host, compile, compile_with};
use writ_module::Module;
use writ_runtime::{
    ExecutionLimit, HookKind, HostRequest, HostResponse, LogLevel, RequestId, RestoreError,
    Runtime, RuntimeBuilder, RuntimeHost, SaveError, TaskId, TaskState, TickResult, Value,
};

/// Answers a call with its first number plus one, and keeps what it was asked.
#[derive(Default)]
struct World {
    host: Host,
    waits: bool,
    asked: Vec<String>,
}

impl World {
    fn answer(&mut self, request: &HostRequest) -> HostResponse {
        let answer = self.host.on_request(RequestId(0), request);
        match request {
            HostRequest::ExternCall { args, .. } => match args.first() {
                Some(Value::Int(number)) => HostResponse::Value(Value::Int(number + 1)),
                _ => answer,
            },
            _ => answer,
        }
    }
}

impl RuntimeHost for World {
    fn on_request(&mut self, id: RequestId, request: &HostRequest) -> HostResponse {
        // The numbers of objects are not the same after restoring.
        let shown = match request {
            HostRequest::ExternCall {
                task_id,
                extern_idx,
                display_args,
                ..
            } => format!("{task_id:?} calls {extern_idx} {display_args:?}"),
            HostRequest::EntitySpawn { entity_type, .. } => format!("make {entity_type:?}"),
            other => format!("{other:?}"),
        };
        self.asked.push(format!("{} {shown}", id.0));
        // What is made or destroyed cannot be saved in between.
        let at_once = matches!(
            request,
            HostRequest::InitEntity { .. } | HostRequest::DestroyEntity { .. }
        );
        match self.waits && !at_once {
            true => HostResponse::Suspend,
            false => self.answer(request),
        }
    }

    fn on_log(&mut self, level: LogLevel, message: &str) {
        self.host.on_log(level, message);
    }
}

const TELL: &str = "extern fn tell(number: int);\nextern fn ask(number: int) -> int;\n";

fn program(source: &str) -> Module {
    compile(&[&format!("{TELL}{source}")]).unwrap_or_else(|errors| panic!("{errors:?}"))
}

fn builder(module: &Module, host: World, gc: bool) -> RuntimeBuilder<World> {
    let builder = RuntimeBuilder::new(module.clone()).with_host(host);
    if gc { builder.with_gc() } else { builder }
}

fn start(module: &Module, gc: bool) -> (Runtime<World>, TaskId) {
    let mut runtime = builder(module, World::default(), gc).build().unwrap();
    runtime.host_mut().waits = true;
    let main = runtime.find_method("main").unwrap();
    let main = runtime.spawn_task(main, vec![]).unwrap();
    (runtime, main)
}

/// The host answers whatever is open, but nothing goes on yet.
fn answer_all(runtime: &mut Runtime<World>) {
    let mut open = runtime.pending_requests();
    open.sort_by_key(|request| request.request_id.0);
    for one in open {
        let answer = runtime.host_mut().answer(&one.request);
        runtime.confirm(one.request_id, answer).unwrap();
    }
}

/// Throw the runtime away and make another one from the bytes.
fn replace(runtime: &mut Runtime<World>, module: &Module, gc: bool, bytes: &[u8]) {
    let host = std::mem::take(runtime.host_mut());
    *runtime = builder(module, host, gc).restore(bytes).unwrap();
}

fn is_done(runtime: &Runtime<World>, task: TaskId) -> bool {
    let state = runtime.task_state(task);
    matches!(state, Some(TaskState::Completed | TaskState::Cancelled))
}

/// What one run did: what the host was asked and told, how `main` ended, and the saved
/// state after every instruction. `None` where it cannot be saved.
#[derive(Debug, PartialEq)]
struct Run {
    asked: Vec<String>,
    said: Vec<String>,
    errors: Vec<String>,
    numbers: Vec<i64>,
    end: String,
    states: Vec<Option<Vec<u8>>>,
}

#[derive(Clone, Copy, PartialEq)]
enum Saving {
    Never,
    Only,
    AndRestoring,
}

/// Run `main` one instruction at a time.
fn play(module: &Module, gc: bool, saving: Saving) -> Run {
    let (mut runtime, main) = start(module, gc);
    let mut states = vec![];
    for step in 0..100_000 {
        answer_all(&mut runtime);
        if saving != Saving::Never {
            let state = runtime.save().ok();
            if let (Some(bytes), Saving::AndRestoring) = (&state, saving) {
                replace(&mut runtime, module, gc, bytes);
                assert!(
                    runtime.save().as_ref() == Ok(bytes),
                    "step {step}: the same state has other bytes"
                );
            }
            states.push(state);
        }
        if is_done(&runtime, main) && step % 7 == 0 {
            // The `on finalize` hooks are last.
            let left = runtime.collect_garbage();
            let idle = matches!(
                runtime.tick(0.0, ExecutionLimit::Instructions(1)),
                writ_runtime::TickResult::AllCompleted | writ_runtime::TickResult::Empty
            );
            if idle && left.finalization_queue_size == 0 && step % 2 == 0 {
                break;
            }
            continue;
        }
        if step % 50 == 0 {
            runtime.collect_garbage();
        }
        runtime.tick(0.0, ExecutionLimit::Instructions(1));
    }
    assert!(is_done(&runtime, main), "main takes too long");
    let end = match (runtime.return_value(main), runtime.crash_info(main)) {
        (Some(Value::Ref(text)), _) => runtime.heap().read_string(text).unwrap().to_string(),
        (value, None) => format!("{value:?}"),
        (_, Some(crash)) => crash.format_stacktrace(),
    };
    let host = runtime.host_mut();
    Run {
        asked: std::mem::take(&mut host.asked),
        said: std::mem::take(&mut host.host.said),
        errors: std::mem::take(&mut host.host.errors),
        numbers: std::mem::take(&mut host.host.numbers),
        end,
        states,
    }
}

/// A program runs the same whether it is saved after every instruction, also restored
/// each time, or neither. Gives the run, and how often it could not be saved.
#[track_caller]
fn runs_the_same(module: &Module, gc: bool) -> (Run, usize) {
    let mut without = play(module, gc, Saving::Never);
    let saved = play(module, gc, Saving::Only);
    let restored = play(module, gc, Saving::AndRestoring);
    assert_eq!(restored.asked, saved.asked);
    assert_eq!(restored.end, saved.end);
    for (step, (one, other)) in restored.states.iter().zip(&saved.states).enumerate() {
        assert!(one == other, "the states differ after step {step}");
    }
    assert!(restored == saved);
    without.states = saved.states.clone();
    assert!(without == saved, "saving has changed something");
    let refused = saved.states.iter().filter(|state| state.is_none()).count();
    (saved, refused)
}

const LONG: &str = include_str!("fixtures/saved_program.writ");

#[test]
fn a_program_goes_on_from_every_instruction() {
    let module = compile(&[LONG]).unwrap_or_else(|errors| panic!("{errors:?}"));
    for gc in [true, false] {
        let (run, refused) = runs_the_same(&module, gc);
        assert_eq!(run.end, "done", "{:?}", run.errors);
        let steps = run.states.len();
        assert!(
            steps > 600 && refused * 4 < steps,
            "{refused} of {steps} states could not be saved"
        );
        // `crashes`, whose end nobody waits for.
        assert_eq!(run.errors.len(), 1, "{:?}", run.errors);
        let finalized = |number: i64| run.numbers.contains(&number);
        assert_eq!(finalized(41) && finalized(42), gc, "{:?}", run.numbers);
    }
}

#[test]
fn a_crash_after_restoring_names_the_lines_and_runs_the_defers() {
    let module = program(
        "fn inner(number: int) -> int {
             defer { tell(number); }
             let list = [1];
             let at = ask(number);
             list[at]
         }
         pub fn main() -> int {
             defer { tell(50); }
             inner(4)
         }",
    );
    let (run, _) = runs_the_same(&module, true);
    assert!(
        run.end.contains("at inner (line 7") && run.end.contains("at main (line 11"),
        "{}",
        run.end
    );
    assert_eq!(run.numbers, [4, 4, 50]);
}

/// Run until the host was asked so often, and answer all but the last one.
fn until_asked(runtime: &mut Runtime<World>, count: usize) {
    loop {
        runtime.tick(0.0, ExecutionLimit::None);
        if runtime.host().asked.len() >= count {
            return;
        }
        answer_all(runtime);
    }
}

const LOOP: &str = "
    global mut started: int = ask(3);
    pub fn main() -> int {
        let mut sum = started;
        let mut number = 0;
        while number < 10_000 { let text = $\"{number}\"; number = ask(number); sum += 1; }
        sum
    }
";

#[test]
fn restoring_asks_the_host_for_nothing() {
    let module = program(LOOP);
    let (mut runtime, main) = start(&module, true);
    assert_eq!(runtime.host().asked.len(), 1, "the start value");
    until_asked(&mut runtime, 3);
    answer_all(&mut runtime);
    let bytes = runtime.save().unwrap();
    let mut restored = builder(&module, World::default(), true)
        .restore(&bytes)
        .unwrap();
    assert_eq!(restored.host().asked, [""; 0]);
    assert_eq!(restored.task_state(main), Some(TaskState::Ready));
    restored.tick(0.0, ExecutionLimit::None);
    assert_eq!(restored.return_value(main), Some(Value::Int(10_003 + 1)));
}

#[test]
fn the_size_does_not_grow_with_the_turns_of_a_loop() {
    let module = program(LOOP);
    for gc in [true, false] {
        let (mut runtime, _) = start(&module, gc);
        until_asked(&mut runtime, 20);
        answer_all(&mut runtime);
        let early = runtime.save().unwrap().len();
        until_asked(&mut runtime, 9_900);
        answer_all(&mut runtime);
        // The text in a register is two digits longer.
        assert_eq!(runtime.save().unwrap().len(), early + 2);
        assert!(early < 1000, "{early} bytes");
    }
}

#[test]
fn only_the_same_modules_can_go_on() {
    let library = compile(&["pub fn three() -> int { 3 }"]).unwrap();
    let source = format!("{TELL} pub fn main() -> int {{ ask(three()) }}");
    let module = compile_with(&[&source], &[&library]).unwrap();
    let with_library =
        |library: &Module| builder(&module, World::default(), true).with_library(library.clone());
    let mut runtime = with_library(&library).build().unwrap();
    let main = runtime.find_method("main").unwrap();
    runtime.spawn_task(main, vec![]).unwrap();
    let bytes = runtime.save().unwrap();
    assert!(with_library(&library).restore(&bytes).is_ok());

    let other_library = compile(&["pub fn three() -> int { 4 }"]).unwrap();
    let error = with_library(&other_library).restore(&bytes).err().unwrap();
    assert!(matches!(error, RestoreError::OtherModule { .. }), "{error}");

    let (mut runtime, _) = start(&program(LOOP), true);
    let bytes = runtime.save().unwrap();
    let restore = |module: &str| builder(&program(module), World::default(), true);
    let error = restore("pub fn main() {}").restore(&bytes).err().unwrap();
    assert!(matches!(error, RestoreError::OtherModule { .. }), "{error}");
    let more = restore(LOOP).with_library(library);
    let error = more.restore(&bytes).err().unwrap();
    assert!(matches!(error, RestoreError::OtherModule { .. }), "{error}");
    let error = builder(&program(LOOP), World::default(), false).restore(&bytes);
    assert!(matches!(error.err(), Some(RestoreError::OtherHeap)));
}

#[test]
fn what_cannot_be_saved_has_an_error_of_its_own() {
    let save = |source: &str, asked: usize| {
        let module = program(source);
        let (mut runtime, main) = start(&module, true);
        until_asked(&mut runtime, asked);
        let open = runtime.save();
        answer_all(&mut runtime);
        (open, runtime.save(), runtime, main)
    };
    let (open, answered, mut runtime, main) = save("pub fn main() -> int { ask(1) }", 1);
    assert_eq!(open, Err(SaveError::RequestOpen(RequestId(1))));
    assert!(answered.is_ok());
    runtime.tick(0.0, ExecutionLimit::None);
    assert_eq!(runtime.return_value(main), Some(Value::Int(2)));

    let (_, answered, ..) = save("pub fn main() { defer { tell(1); } }", 1);
    assert_eq!(answered, Err(SaveError::HandlerRuns));
    for hook in ["create", "destroy"] {
        let source = format!(
            "entity Guard {{ on {hook} {{ tell(1); }} }}
             pub fn main() {{ let one = new Guard {{}}; Entity.destroy(one); }}"
        );
        let (mut runtime, _) = start(&program(&source), true);
        // All other requests are answered until the hook calls.
        let calls = |runtime: &Runtime<World>| {
            let asked = &runtime.host().asked;
            asked.iter().any(|one| one.contains("calls"))
        };
        while !calls(&runtime) {
            runtime.tick(0.0, ExecutionLimit::None);
            if !calls(&runtime) {
                answer_all(&mut runtime);
            }
        }
        answer_all(&mut runtime);
        assert_eq!(runtime.save(), Err(SaveError::EntityChanges), "on {hook}");
        runtime.tick(0.0, ExecutionLimit::None);
    }
}

/// A task that is cancelled while it makes an entity leaves nothing half made behind.
#[test]
fn what_a_cancelled_task_was_making_does_not_matter() {
    for way in ["new Guard {}", "Entity.getOrCreate<Guard>()"] {
        let module = program(&format!(
            "[Singleton] entity Guard {{ count: int = 1 }}
             fn make() {{ let one = {way}; }}
             pub fn main() {{ let task = spawn make(); let one = ask(1); cancel task; tell(one); }}"
        ));
        let mut steps = 0;
        // Cancel it after each of its instructions.
        loop {
            let (mut runtime, main) = start(&module, true);
            runtime.run_task(main, ExecutionLimit::None);
            let make = TaskId::new(main.index + 1, 0);
            for _ in 0..steps {
                runtime.host_mut().waits = false;
                runtime.run_task(make, ExecutionLimit::Instructions(1));
            }
            if is_done(&runtime, make) {
                break;
            }
            answer_all(&mut runtime);
            runtime.host_mut().waits = true;
            runtime.run_task(main, ExecutionLimit::None);
            assert!(is_done(&runtime, make));
            answer_all(&mut runtime);
            assert!(runtime.save().is_ok(), "{way} after {steps} instructions");
            steps += 1;
        }
        assert!(steps > 2, "{steps}");
    }
}

/// The host fires `on interact` in a task of its own, which can be saved like any other.
#[test]
fn an_event_of_an_entity_goes_on() {
    let module = program(
        "entity Guard {
             mut count: int = 1,
             on interact(who: Entity) { self.count += ask(4); tell(self.count); }
         }
         pub fn main() -> Guard { new Guard {} }",
    );
    let (mut runtime, main) = start(&module, true);
    while !is_done(&runtime, main) {
        runtime.tick(0.0, ExecutionLimit::None);
        answer_all(&mut runtime);
    }
    let Some(Value::Entity(guard)) = runtime.return_value(main) else {
        panic!("an entity");
    };
    let task = runtime.fire_event(guard, HookKind::Interact, vec![Value::Entity(guard)]);
    let task = task.unwrap().unwrap();
    while !is_done(&runtime, task) {
        let bytes = runtime.save().unwrap();
        replace(&mut runtime, &module, true, &bytes);
        runtime.tick(0.0, ExecutionLimit::Instructions(1));
        answer_all(&mut runtime);
    }
    assert_eq!(runtime.host().host.numbers, [4, 6]);
}

#[test]
fn a_task_that_spawned_many_generations_can_be_cancelled() {
    let module = program(
        "fn next(left: int) { if left > 0 { spawn next(left - 1); } let one = ask(left); }
         pub fn main() { let first = spawn next(3000); tell(1); cancel first; tell(2); }",
    );
    let (mut runtime, main) = start(&module, true);
    for _ in 0..3100 {
        runtime.tick(0.0, ExecutionLimit::None);
    }
    answer_all(&mut runtime);
    let bytes = runtime.save().unwrap();
    replace(&mut runtime, &module, true, &bytes);
    runtime.host_mut().waits = false;
    while !is_done(&runtime, main) {
        runtime.run_task(main, ExecutionLimit::None);
    }
    let numbers = &runtime.host().host.numbers;
    assert_eq!(numbers.last(), Some(&2));
}

// ── Bytes that somebody has changed ────────────────────────────

/// The checksum of the format, to make bytes that only the other checks can refuse.
fn repair(bytes: &mut [u8]) {
    let (body, sum) = bytes.split_last_chunk_mut::<8>().unwrap();
    let start = 0xcbf2_9ce4_8422_2325_u64;
    let found = body.iter().fold(start, |sum, &byte| {
        (sum ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    *sum = found.to_le_bytes();
}

/// A restored runtime runs for a while. Its tasks may crash, but it may not.
fn use_it(mut runtime: Runtime<World>) {
    for _ in 0..30 {
        runtime.tick(0.0, ExecutionLimit::Instructions(40));
        answer_all(&mut runtime);
        runtime.collect_garbage();
        let _ = runtime.save();
    }
}

#[test]
fn damaged_bytes_are_an_error() {
    let module = program(LOOP);
    let (mut runtime, _) = start(&module, true);
    until_asked(&mut runtime, 3);
    answer_all(&mut runtime);
    let bytes = runtime.save().unwrap();
    let restore = |bytes: &[u8]| builder(&module, World::default(), true).restore(bytes);
    for length in 0..bytes.len() {
        assert!(restore(&bytes[..length]).is_err(), "{length} bytes");
        let mut cut = bytes[..length].to_vec();
        if length >= 8 {
            repair(&mut cut);
            assert!(restore(&cut).is_err(), "{length} bytes that fit");
        }
    }
    for bit in 0..bytes.len() * 8 {
        let mut changed = bytes.clone();
        changed[bit / 8] ^= 1 << (bit % 8);
        assert!(restore(&changed).is_err(), "bit {bit}");
    }
}

/// States from all over the long program, with changes that the checksum does not show.
#[test]
fn changed_bytes_never_break_the_runtime() {
    let module = compile(&[LONG]).unwrap();
    let states = play(&module, true, Saving::Only).states;
    let states: Vec<_> = states.into_iter().flatten().collect();
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let mut random = |below: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % below as u64) as usize
    };
    let mut restored = 0;
    for turn in 0..1500 {
        let mut bytes = states[random(states.len())].clone();
        for _ in 0..1 + random(3) {
            let at = random(bytes.len() - 8);
            bytes[at] = match random(4) {
                0 => bytes[at] ^ (1 << random(8)),
                1 => 255,
                2 => random(12) as u8,
                _ => bytes[random(bytes.len())],
            };
        }
        repair(&mut bytes);
        let host = World {
            waits: turn % 2 == 0,
            ..World::default()
        };
        if let Ok(runtime) = builder(&module, host, true).restore(&bytes) {
            restored += 1;
            use_it(runtime);
        }
    }
    assert!(restored > 200, "only {restored} were accepted");
}

// ── `on serialize` and `on deserialize` ────────────────────────

/// Parks something of the host in a number, and takes it back.
const SOUND: &str = "
    class Sound {
        mut handle: int,
        mut parked: int = 0,
        on serialize { self.parked = self.handle; tell(self.handle); self.handle = 0; }
        on deserialize { self.handle = ask(self.parked); tell(self.handle); self.parked = 0; }
    }
    entity Horn {
        mut sound: Sound,
        mut times: int = 0,
        on serialize { self.times += 10; }
        on deserialize { self.times += 1; }
    }
";

/// Run `main` until it has asked for the first time, and answer.
fn asked_once(source: &str) -> (Module, Runtime<World>, TaskId) {
    let module = program(source);
    let (mut runtime, main) = start(&module, true);
    while !runtime.host().asked.iter().any(|one| one.contains("calls")) {
        answer_all(&mut runtime);
        runtime.tick(0.0, ExecutionLimit::None);
    }
    answer_all(&mut runtime);
    runtime.host_mut().waits = false;
    (module, runtime, main)
}

fn finish(runtime: &mut Runtime<World>, main: TaskId) -> Option<Value> {
    runtime.run_task(main, ExecutionLimit::None);
    runtime.return_value(main)
}

#[test]
fn the_hooks_around_saving_run_on_what_is_saved() {
    let (module, mut runtime, main) = asked_once(&format!(
        "{SOUND}
         pub fn main() -> int {{
             let first = ask(gone());
             let one = new Sound {{ handle: 30 }};
             let same = one;
             let horn = new Horn {{ sound: one }};
             let other = new Horn {{ sound: new Sound {{ handle: 40 }} }};
             wait();
             same.handle * 1000 + other.sound.handle * 10 + horn.times + other.times
         }}
         fn gone() -> int {{ let sound = new Sound {{ handle: 1 }}; sound.handle }}
         fn wait() {{ let now = ask(5); }}"
    ));
    while runtime.host().host.numbers != [1, 5] {
        runtime.run_task(main, ExecutionLimit::Instructions(1));
    }
    let before = runtime.host().asked.len();
    runtime.host_mut().host.numbers.clear();
    let bytes = runtime.save().unwrap();
    let calls = runtime.host().asked.len() - before;
    let numbers = std::mem::take(&mut runtime.host_mut().host.numbers);
    assert_eq!(calls, 2, "{:?}", runtime.host().asked);
    assert_eq!(numbers, [30, 40], "each object once, the oldest first");

    let mut restored = builder(&module, World::default(), true)
        .restore(&bytes)
        .unwrap();
    assert_eq!(restored.host().host.numbers, [30, 31, 40, 41]);
    let value = finish(&mut restored, main);
    assert_eq!(value, Some(Value::Int(31_000 + 410 + 22)));
    // The one that was saved has still what it had.
    assert_eq!(finish(&mut runtime, main), Some(Value::Int(30_400)));
}

#[test]
fn no_hook_runs_if_the_state_cannot_be_saved() {
    let module = program(&format!(
        "{SOUND} pub fn main() {{ let one = new Sound {{ handle: 1 }}; let now = ask(one.handle); }}"
    ));
    let (mut runtime, _) = start(&module, true);
    until_asked(&mut runtime, 1);
    assert!(matches!(runtime.save(), Err(SaveError::RequestOpen(_))));
    assert_eq!(runtime.host().asked.len(), 1);
}

#[test]
fn a_failed_on_serialize_saves_nothing_and_changes_nothing() {
    let source = "
        global mut wrong: int = 1;
        class Sound { number: int, on serialize { wrong = 9; defer { tell(8); } let all = [ask(1)]; tell(all[0]); tell(all[3]); } }
        pub fn main() -> int { let one = new Sound { number: 5 }; let now = ask(0); one.number + wrong }
    ";
    for waits in [false, true] {
        let (_, mut runtime, main) = asked_once(source);
        runtime.host_mut().waits = waits;
        let Err(SaveError::Hook { type_name, reason }) = runtime.save() else {
            panic!("it cannot be saved");
        };
        assert_eq!(type_name, "Sound");
        let expected = if waits {
            "wait"
        } else {
            "on_serialize (line 5"
        };
        assert!(reason.contains(expected), "{reason}");
        let errors = &runtime.host().host.errors;
        assert_eq!(errors.is_empty(), waits, "{errors:?}");
        runtime.host_mut().waits = false;
        assert_eq!(finish(&mut runtime, main), Some(Value::Int(6)));
        assert_eq!(runtime.pending_requests().len(), 0);
    }
}

#[test]
fn a_failed_on_deserialize_is_logged_and_the_object_stays() {
    let source = "
        class Sound { mut number: int, on deserialize { self.number += 1; let all = [ask(1)]; tell(all[2]); } }
        pub fn main() -> int { let one = new Sound { number: 5 }; let now = ask(0); one.number }
    ";
    for waits in [false, true] {
        let (module, mut runtime, main) = asked_once(source);
        let bytes = runtime.save().unwrap();
        let host = World {
            waits,
            ..World::default()
        };
        let mut restored = builder(&module, host, true).restore(&bytes).unwrap();
        let errors = restored.host().host.errors.join("\n");
        assert!(
            errors.contains("on deserialize") && errors.contains("Sound"),
            "{errors}"
        );
        assert!(restored.pending_requests().is_empty());
        restored.host_mut().waits = false;
        assert_eq!(finish(&mut restored, main), Some(Value::Int(6)));
    }
}

#[test]
fn a_hook_that_never_ends_is_stopped() {
    for hook in ["serialize", "deserialize"] {
        let source = format!(
            "class Sound {{ mut number: int, on {hook} {{ defer {{ tell(8); }} self.number += 1; while true {{ }} }} }}
             pub fn main() -> int {{ let one = new Sound {{ number: 5 }}; let now = ask(0); one.number }}"
        );
        let module = program(&source);
        let limited = |host| builder(&module, host, true).with_start_limit(10_000);
        let mut runtime = limited(World::default()).build().unwrap();
        let main = runtime.find_method("main").unwrap();
        let main = runtime.spawn_task(main, vec![]).unwrap();
        runtime.run_task(main, ExecutionLimit::Instructions(3));
        let value = match runtime.save() {
            Ok(bytes) => {
                let mut restored = limited(World::default()).restore(&bytes).unwrap();
                let errors = restored.host().host.errors.join("\n");
                assert!(errors.contains("more instructions"), "{errors}");
                finish(&mut restored, main)
            }
            Err(SaveError::Hook { reason, .. }) => {
                assert!(reason.contains("more instructions"), "{reason}");
                finish(&mut runtime, main)
            }
            Err(other) => panic!("{other}"),
        };
        let expected = if hook == "serialize" { 5 } else { 6 };
        assert_eq!(value, Some(Value::Int(expected)), "on {hook}");
    }
}

const MANY: &str = "
    pub fn make() -> string { $\"{1} result\" }
    pub fn fail() -> string { let none: int[] = []; $\"{none[3]}\" }
    pub fn long() -> int { let mut sum = 0; for n in 0..50 { sum += n; } sum }
    fn part() -> int { 7 }
    pub fn parent() -> int { let task = spawn part(); join task }
";

#[test]
fn finished_tasks_that_the_host_has_forgotten_take_no_room() {
    let module = program(MANY);
    for uses_gc in [false, true] {
        let mut runtime = builder(&module, World::default(), uses_gc).build().unwrap();
        let names = ["make", "fail", "parent"];
        let methods = names.map(|name| runtime.find_method(name).unwrap());
        let mut first = None;
        for turn in 0..10_000 {
            let method = methods[turn % 3];
            // Known to be unwanted before it runs, or only when the host has its result.
            let task = runtime.spawn_task(method, vec![]).unwrap();
            if turn % 2 == 0 {
                assert!(runtime.forget_task(task));
                runtime.tick(0.0, ExecutionLimit::None);
            }
            while runtime
                .task_state(task)
                .is_some_and(|state| !matches!(state, TaskState::Completed | TaskState::Cancelled))
            {
                runtime.tick(0.0, ExecutionLimit::None);
            }
            if turn % 2 == 1 {
                let is_there = match turn % 3 {
                    1 => runtime.crash_info(task).is_some(),
                    _ => runtime.return_value(task).is_some(),
                };
                assert!(is_there);
                assert!(runtime.forget_task(task));
            }
            assert_eq!(runtime.task_state(task), None);
            assert!(!runtime.forget_task(task), "it is gone");
            let _ = runtime.call_sync(method, vec![]);
            if turn == 0 {
                first = Some(runtime.save().unwrap().len());
            }
        }
        assert_eq!(runtime.save().unwrap().len(), first.unwrap());
    }
}

#[test]
fn a_task_is_only_forgotten_if_the_host_says_so() {
    let module = program(MANY);
    let build = || builder(&module, World::default(), true).build().unwrap();
    let mut runtime = build();
    let start = |runtime: &mut Runtime<World>, name: &str| {
        let method = runtime.find_method(name).unwrap();
        runtime.spawn_task(method, vec![]).unwrap()
    };
    let kept = start(&mut runtime, "long");
    let lost = start(&mut runtime, "long");
    assert!(runtime.forget_task(lost));
    runtime.tick(0.0, ExecutionLimit::Instructions(10));
    // It runs on, also in another runtime.
    assert_eq!(runtime.task_state(lost), Some(TaskState::Ready));
    let bytes = runtime.save().unwrap();
    let mut restored = builder(&module, World::default(), true)
        .restore(&bytes)
        .unwrap();
    assert_eq!(restored.save().unwrap(), bytes);
    for runtime in [&mut runtime, &mut restored] {
        for _ in 0..1000 {
            runtime.tick(0.0, ExecutionLimit::Instructions(10));
        }
        assert_eq!(runtime.task_state(lost), None);
        assert_eq!(runtime.return_value(kept), Some(Value::Int(1225)));
        assert_eq!(runtime.return_value(kept), Some(Value::Int(1225)));
    }

    // A task of a script is for the script.
    let mut runtime = build();
    let parent = start(&mut runtime, "parent");
    let child = loop {
        runtime.tick(0.0, ExecutionLimit::Instructions(1));
        let found = runtime.all_task_ids().into_iter().find(|id| *id != parent);
        if let Some(child) = found {
            break child;
        }
    };
    assert!(!runtime.forget_task(child));
    while runtime.task_state(parent) != Some(TaskState::Completed) {
        let ran = runtime.tick(0.0, ExecutionLimit::None);
        assert!(!matches!(ran, TickResult::Empty));
    }
    assert_eq!(runtime.return_value(parent), Some(Value::Int(7)));
}
