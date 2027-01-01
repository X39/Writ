//! A task ends the tasks that it spawned (spec 1.21.3, 2.17.8).

mod common;

use common::{Host, compile};
use writ_runtime::{
    ExecutionLimit, GcStats, HostRequest, HostResponse, LogLevel, RequestId, Runtime,
    RuntimeBuilder, RuntimeHost, TaskId, TaskState, Value,
};

/// `slow()` waits for `answer`.
#[derive(Default)]
struct SlowHost {
    host: Host,
    waits: Vec<RequestId>,
}

impl RuntimeHost for SlowHost {
    fn on_request(&mut self, id: RequestId, request: &HostRequest) -> HostResponse {
        if let HostRequest::ExternCall { args, .. } = request
            && args.is_empty()
        {
            self.waits.push(id);
            return HostResponse::Suspend;
        }
        self.host.on_request(id, request)
    }

    fn on_log(&mut self, level: LogLevel, message: &str) {
        self.host.on_log(level, message);
    }

    fn on_gc_complete(&mut self, _: &GcStats) {}
}

struct Program {
    runtime: Runtime<SlowHost>,
    main: TaskId,
}

impl Program {
    fn start(source: &str) -> Self {
        // `worker` runs until it is cancelled.
        let source = format!(
            "extern fn tell(number: int);
             extern fn slow() -> int;
             fn worker(number: int) {{ defer {{ tell(number); }} let one = slow(); tell(0); }}
             {source}"
        );
        let module = compile(&[&source]).expect("the program compiles");
        let builder = RuntimeBuilder::new(module).with_host(SlowHost::default());
        let mut runtime = builder.with_gc().build().unwrap();
        let method = runtime.find_method("main").unwrap();
        let main = runtime.spawn_task(method, vec![]).unwrap();
        let mut program = Self { runtime, main };
        program.settle();
        program
    }

    fn settle(&mut self) {
        for _ in 0..8 {
            self.runtime.tick(0.0, ExecutionLimit::None);
            self.runtime.collect_garbage();
        }
    }

    /// Answer the call of `slow` that waits as the first one, or as the second one, ...
    fn answer(&mut self, at: usize) {
        let id = self.runtime.host_mut().waits.remove(at);
        let answer = HostResponse::Value(Value::Int(4));
        self.runtime.confirm(id, answer).unwrap();
        self.settle();
    }

    fn told(&self) -> &[i64] {
        &self.runtime.host().host.numbers
    }

    fn state(&self) -> TaskState {
        self.runtime.task_state(self.main).unwrap()
    }

    fn value(&self) -> Option<Value> {
        self.runtime.return_value(self.main)
    }
}

#[test]
fn a_return_ends_the_children() {
    let mut program = Program::start(
        "pub fn main() -> int {
             let first = spawn worker(1);
             spawn worker(2);
             let number = slow();
             defer { tell(3); }
             return number + 1;
         }",
    );
    assert_eq!(program.state(), TaskState::Suspended);
    program.answer(0);
    assert_eq!(program.told(), [3, 1, 2]);
    assert_eq!(program.state(), TaskState::Completed);
    assert_eq!(program.value(), Some(Value::Int(5)));
    // They waited for the host, which has nobody to answer any more.
    assert!(program.runtime.pending_requests().is_empty());
}

#[test]
fn a_child_that_never_ran_does_not_start() {
    let program = Program::start("pub fn main() { spawn worker(1); tell(2); }");
    assert_eq!(program.told(), [2]);
    assert!(program.runtime.host().waits.is_empty());
    assert_eq!(program.state(), TaskState::Completed);
}

/// Only the end of the task counts, not the end of the function that spawned.
#[test]
fn a_child_outlives_the_function_that_spawned_it() {
    let mut program = Program::start(
        "fn begin() { spawn worker(1); }
         pub fn main() { begin(); let number = slow(); tell(2); }",
    );
    program.answer(0);
    assert_eq!(program.told(), [2, 1]);
}

#[test]
fn the_children_of_a_child_end_too() {
    let mut program = Program::start(
        "fn child() { defer { tell(2); } spawn worker(1); let one = slow(); tell(0); }
         pub fn main() { spawn child(); let number = slow(); tell(3); }",
    );
    program.answer(0);
    assert_eq!(program.told(), [3, 1, 2]);
    assert_eq!(program.state(), TaskState::Completed);
}

#[test]
fn a_joined_child_is_done() {
    let program = Program::start(
        "fn child() -> int { defer { tell(1); } return 7; }
         pub fn main() -> int { let handle = spawn child(); return join handle; }",
    );
    assert_eq!(program.told(), [1]);
    assert_eq!(program.value(), Some(Value::Int(7)));
}

/// Whoever has the handle, the child belongs to the task that spawned it. It is cancelled
/// with that, and joining it is a crash.
#[test]
fn a_handle_does_not_keep_a_child_alive() {
    let mut program = Program::start(
        "fn child() -> fn() {
             let handle = spawn worker(1);
             let one = slow();
             return fn() { join handle; };
         }
         pub fn main() {
             let wait = join spawn child();
             tell(2);
             wait();
             tell(3);
         }",
    );
    assert!(program.told().is_empty());
    program.answer(0);
    assert_eq!(program.told(), [1, 2]);
    assert_eq!(program.state(), TaskState::Cancelled);
}

/// Only a crash is an error, also one in a handler of a task that ends.
#[test]
fn the_end_of_a_child_is_no_error() {
    let mut program = Program::start(
        "fn broken() { defer { let none: int? = null; none!; } let one = slow(); }
         pub fn main() {
             spawn worker(1);
             let other = spawn worker(2);
             let number = slow();
             cancel other;
             tell(3);
         }",
    );
    program.answer(0);
    assert_eq!(program.told(), [2, 3, 1]);
    let host = &program.runtime.host().host;
    assert!(host.errors.is_empty(), "{:?}", host.errors);
    assert_eq!(host.said.len(), 2, "{:?}", host.said);
    assert!(host.said.iter().all(|line| !line.contains("crash")));

    let program = Program::start(
        "fn broken() { let none: int? = null; none!; }
         pub fn main() { join spawn broken(); }",
    );
    // Without a value to join, the other task crashes too.
    let errors = &program.runtime.host().host.errors;
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(
        errors.iter().all(|error| error.contains("crashed")),
        "{errors:?}"
    );
    assert!(errors[1].contains("joined"), "{errors:?}");
}

/// There is no value, also if the task was cancelled before (spec 2.17.2).
#[test]
fn a_cancelled_task_cannot_be_joined() {
    let program = Program::start(
        "fn child() { let number = slow(); tell(0); }
         pub fn main() {
             defer { tell(2); }
             let handle = spawn child();
             cancel handle;
             tell(1);
             join handle;
             tell(0);
         }",
    );
    assert_eq!(program.told(), [1, 2]);
    assert_eq!(program.state(), TaskState::Cancelled);
}

/// The task is not done before its children are.
#[test]
fn a_task_waits_for_the_handlers_of_its_children() {
    let children = "
        class Thing { number: int }
        fn child() { defer { tell(slow()); } let one = slow(); tell(0); }";
    let mut program = Program::start(&format!(
        "{children}
         fn parent() -> Thing {{ spawn child(); let one = slow(); return new Thing {{ number: 6 }}; }}
         pub fn main() -> int {{ let thing = join spawn parent(); tell(1); return thing.number; }}"
    ));
    program.answer(0);
    assert!(program.told().is_empty());
    assert_eq!(program.state(), TaskState::Suspended);
    // The first call of the child waits no more; the one of its handler does.
    program.answer(1);
    assert_eq!(program.told(), [4, 1]);
    assert_eq!(program.value(), Some(Value::Int(6)));

    // The same with a crash and with a cancellation.
    let mut program = Program::start(&format!(
        "{children}
         pub fn main() {{ defer {{ tell(1); }} spawn child(); let one = slow(); let none: int? = null; none!; }}"
    ));
    program.answer(0);
    assert_eq!(program.told(), [1]);
    assert_eq!(program.state(), TaskState::Suspended);
    program.answer(1);
    assert_eq!(program.told(), [1, 4]);
    assert_eq!(program.state(), TaskState::Cancelled);

    let mut program = Program::start(&format!(
        "{children} pub fn main() {{ spawn child(); let one = slow(); tell(0); }}"
    ));
    let main = program.main;
    program.runtime.cancel_app_tasks(main);
    assert_eq!(program.state(), TaskState::Suspended);
    program.answer(2);
    assert_eq!(program.told(), [4]);
    assert_eq!(program.state(), TaskState::Cancelled);
}

/// A task that waits for its children can still be cancelled.
#[test]
fn a_returning_task_can_be_cancelled() {
    let mut program = Program::start(
        "fn child() { defer { tell(slow()); } let one = slow(); tell(0); }
         pub fn main() -> int { spawn child(); let one = slow(); return 5; }",
    );
    program.answer(0);
    let main = program.main;
    program.runtime.cancel_app_tasks(main);
    assert_eq!(program.state(), TaskState::Suspended);
    program.answer(1);
    assert_eq!(program.told(), [4]);
    assert_eq!(program.state(), TaskState::Cancelled);
    assert_eq!(program.value(), None);
}

#[test]
fn a_handler_can_still_use_the_children() {
    let program = Program::start(
        "fn child() -> int { return 7; }
         pub fn main() {
             let handle = spawn child();
             defer { spawn worker(1); tell(join handle); }
             tell(2);
         }",
    );
    // The worker is a child too. It may have begun or not when the handler is done.
    assert_eq!(program.told()[..2], [2, 7]);
    assert!(
        matches!(program.told()[2..], [] | [1]),
        "{:?}",
        program.told()
    );
    assert_eq!(program.state(), TaskState::Completed);
    assert!(program.runtime.pending_requests().is_empty());
}

/// `->` leaves the dialogue of the task, although the task goes on with the next one.
#[test]
fn a_transition_ends_the_children() {
    let next = "dlg next(number: int) { $ tell(number); $ let one = slow(); $ tell(3); }";
    let mut program = Program::start(&format!(
        "{next}
         pub dlg main {{ $ spawn worker(1); $ let one = slow(); -> next(2) }}"
    ));
    program.answer(0);
    assert_eq!(program.told(), [1, 2]);
    program.answer(1);
    assert_eq!(program.told(), [1, 2, 3]);
    assert_eq!(program.state(), TaskState::Completed);

    // In a dialogue that another function called, the task is not at its end.
    let mut program = Program::start(&format!(
        "{next}
         dlg first {{ $ spawn worker(1); $ let one = slow(); -> next(2) }}
         pub fn main() {{ first(); tell(4); }}"
    ));
    program.answer(0);
    assert_eq!(program.told(), [2]);
    program.answer(1);
    assert_eq!(program.told(), [2, 3, 4, 1]);
}
