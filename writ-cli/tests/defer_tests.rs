//! `defer` (spec 1.21.2, 2.17.7, 3.11): a handler runs when its function ends.

mod common;

use common::{Host, compile, load};
use writ_runtime::host::HostError;
use writ_runtime::{
    ExecutionLimit, GcStats, HostRequest, HostResponse, LogLevel, RequestId, Runtime,
    RuntimeBuilder, RuntimeHost, TaskState, Value,
};

/// What `main` returns, and the numbers that the program told until then.
fn told(source: &str) -> (Option<Value>, Vec<i64>) {
    let (value, runtime) = run_main(source);
    (value, runtime.host().numbers.clone())
}

fn run_main(source: &str) -> (Option<Value>, Runtime<Host>) {
    let source = format!("extern fn tell(number: int);\n{source}");
    let mut runtime = load(&[&source]);
    let main = runtime.find_method("main").unwrap();
    let value = runtime.call_sync(main, vec![]).ok();
    (value, runtime)
}

#[test]
fn a_defer_runs_after_the_return_value_is_known() {
    let (value, numbers) = told(
        "pub fn main() -> int {
             let mut number = 5;
             defer { number = 9; tell(number); }
             tell(1);
             return number;
         }",
    );
    assert_eq!(value, Some(Value::Int(5)));
    assert_eq!(numbers, [1, 9]);
}

#[test]
fn a_returned_struct_is_not_changed_by_a_defer() {
    let (value, numbers) = told(
        "struct Point { mut x: int }
         fn point() -> Point {
             let mut point = new Point { x: 3 };
             defer { point.x = 7; tell(point.x); }
             return point;
         }
         fn last() -> Point {
             let mut point = new Point { x: 4 };
             defer { point.x = 8; }
             point
         }
         pub fn main() -> int { point().x * 10 + last().x }",
    );
    assert_eq!(value, Some(Value::Int(34)));
    assert_eq!(numbers, [7]);
}

#[test]
fn defers_run_in_reverse_order_and_only_those_that_were_reached() {
    let source = "
        fn work(early: bool) {
            defer { tell(1); }
            defer { tell(2); }
            if early { return; }
            defer { tell(3); }
            tell(0);
        }
        pub fn main() { work(true); tell(100); work(false); }
    ";
    assert_eq!(told(source).1, [2, 1, 100, 0, 3, 2, 1]);
}

#[test]
fn an_early_end_by_a_question_mark_runs_the_defers() {
    let source = "
        fn number(missing: bool) -> Option<int> {
            if missing { return null; }
            return Option::Some(4);
        }
        fn work(missing: bool) -> Option<int> {
            defer { tell(1); }
            let found = number(missing)?;
            tell(found);
            return Option::Some(found);
        }
        pub fn main() { let a = work(false); let b = work(true); }
    ";
    assert_eq!(told(source).1, [4, 1, 1]);
}

#[test]
fn a_crash_runs_the_defers_of_all_functions() {
    let (value, mut runtime) = run_main(
        "fn inner() { defer { tell(1); } let list: int[] = []; let missing = list[3]; tell(0); }
         fn middle() { defer { tell(2); } inner(); tell(0); }
         pub fn main() { defer { tell(3); } middle(); tell(0); }",
    );
    assert_eq!(value, None);
    assert_eq!(runtime.host().numbers, [1, 2, 3]);
    assert_eq!(runtime.host_mut().errors.len(), 1);
}

#[test]
fn a_crash_in_a_defer_does_not_stop_the_others() {
    let bad = "
        fn deep() { defer { tell(8); } let list: int[] = []; let missing = list[3]; }
        fn work() -> int {
            defer { tell(1); }
            defer { deep(); tell(0); }
            defer { let list: int[] = []; let missing = list[3]; tell(0); }
            defer { tell(2); }
            return 6;
        }
    ";
    let (value, runtime) = run_main(&format!("{bad} pub fn main() -> int {{ work() }}"));
    assert_eq!(value, Some(Value::Int(6)));
    assert_eq!(runtime.host().numbers, [2, 8, 1]);
    let errors = &runtime.host().errors;
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(errors.iter().all(|error| error.contains("secondary crash")));

    // The crash that began it is the one that is told in the end.
    let main = "fn main() { defer { tell(5); } let six = work(); let none: int? = null; none!; }";
    let source = format!("{bad} pub {main}").replace("return 6;", "let no: int? = null; no!");
    let (value, runtime) = run_main(&source);
    assert_eq!(value, None);
    assert_eq!(runtime.host().numbers, [2, 8, 1, 5]);
    let errors = &runtime.host().errors;
    assert_eq!(errors.len(), 3, "{errors:?}");
    assert!(!errors[2].contains("secondary"), "{errors:?}");
    assert!(!errors[2].contains("out of bounds"), "{errors:?}");
}

#[test]
fn a_defer_in_an_inner_block_waits_for_the_end_of_the_function() {
    let source = "
        pub fn main() {
            if true {
                let number = 7;
                defer { tell(number); }
                tell(1);
            }
            let other = 5;
            tell(other);
        }
    ";
    assert_eq!(told(source).1, [1, 5, 7]);
}

#[test]
fn a_defer_in_a_loop_runs_once_for_each_round() {
    let source = "
        pub fn main() {
            let mut count = 0;
            for round in 0..3 {
                defer { count = count + 1; tell(count); }
                tell(round * 10);
            }
            tell(100);
        }
    ";
    assert_eq!(told(source).1, [0, 10, 20, 100, 1, 2, 3]);
}

/// Every round has a new variable of this name, but the handlers run when all rounds are
/// over.
#[test]
fn a_defer_cannot_use_a_variable_of_the_loop_around_it() {
    let around = |body: &str| {
        let source = format!("extern fn tell(number: int); pub fn main() {{ {body} }}");
        compile(&[&source]).map(|_| ())
    };
    for body in [
        "for round in 0..3 { defer { tell(round); } }",
        "for round in 0..3 { let own = round; defer { tell(own); } }",
        "let mut left = 3; while left > 0 { left = left - 1; let own = left; defer { tell(own); } }",
        "for round in 0..3 { defer { let own = fn() { tell(round); }; own(); } }",
    ] {
        let errors = around(body).expect_err(body);
        assert_eq!(errors.len(), 1, "{body}: {errors:?}");
        assert!(errors[0].contains("round"), "{body}: {errors:?}");
    }
    around("for round in 0..3 { defer { let own = 4; tell(own); } }").unwrap();
    around("for round in 0..3 { defer { for again in 0..2 { tell(again); } } }").unwrap();
    around("for round in 0..3 { let own = fn() { defer { tell(round); } }; own(); }").unwrap();
}

#[test]
fn a_defer_cannot_be_left() {
    let compiles = |body: &str| {
        let source = format!(
            "extern fn tell(number: int);
             fn maybe() -> Option<int> {{ return Option::Some(4); }}
             pub fn option() -> Option<int> {{ {body} return Option::Some(1); }}"
        );
        compile(&[&source]).map(|_| ())
    };
    for body in [
        "defer { return null; }",
        "defer { let number = maybe()?; }",
        "while true { defer { break; } }",
        "while true { defer { continue; } }",
    ] {
        let errors = compiles(body).expect_err(body);
        assert_eq!(errors.len(), 1, "{body}: {errors:?}");
        assert!(errors[0].contains("defer"), "{body}: {errors:?}");
    }
    compiles("defer { while true { break; } }").unwrap();
    compiles("defer { let own = fn() -> int { return 4; }; tell(own()); }").unwrap();
}

/// Answers `slow` only when it is told to, and everything else at once.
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

fn slow(source: &str) -> (Runtime<SlowHost>, writ_runtime::TaskId) {
    let source = format!("extern fn tell(number: int);\nextern fn slow() -> int;\n{source}");
    let module = compile(&[&source]).expect("the program compiles");
    let mut runtime = RuntimeBuilder::new(module)
        .with_host(SlowHost::default())
        .with_gc()
        .build()
        .unwrap();
    let main = runtime.find_method("main").unwrap();
    let task = runtime.spawn_task(main, vec![]).unwrap();
    runtime.tick(0.0, ExecutionLimit::None);
    (runtime, task)
}

/// Answer everything that waits, until nothing does.
fn answer_all(runtime: &mut Runtime<SlowHost>) {
    while let Some(id) = runtime.host_mut().waits.pop() {
        runtime.collect_garbage();
        // The task that waited may be cancelled.
        let _ = runtime.confirm(id, HostResponse::Value(Value::Int(4)));
        runtime.tick(0.0, ExecutionLimit::None);
    }
}

#[test]
fn a_defer_can_wait_for_the_host() {
    let (mut runtime, task) = slow(
        "class Thing { number: int }
         fn work() -> Thing {
             defer { tell(1); }
             defer { tell(slow()); tell(slow() + 1); }
             return new Thing { number: 6 };
         }
         pub fn main() { tell(work().number); }",
    );
    assert_eq!(runtime.task_state(task), Some(TaskState::Suspended));
    assert!(runtime.host().host.numbers.is_empty());
    answer_all(&mut runtime);
    assert_eq!(runtime.host().host.numbers, [4, 5, 1, 6]);
    assert_eq!(runtime.task_state(task), Some(TaskState::Completed));

    let (mut runtime, task) = slow(
        "fn work() { defer { tell(slow()); } let none: int? = null; none!; }
         pub fn main() { defer { tell(9); } work(); tell(0); }",
    );
    assert_eq!(runtime.task_state(task), Some(TaskState::Suspended));
    answer_all(&mut runtime);
    assert_eq!(runtime.host().host.numbers, [4, 9]);
    assert_eq!(runtime.task_state(task), Some(TaskState::Cancelled));
}

#[test]
fn a_cancelled_task_runs_its_defers() {
    let (mut runtime, task) = slow(
        "fn wait() { defer { tell(1); } let number = slow(); tell(0); }
         fn child() { defer { tell(2); } wait(); tell(0); }
         pub fn main() {
             let handle = spawn child();
             let first = slow();
             cancel handle;
             tell(3);
         }",
    );
    // The child waits first, or the main function does. Only the latter is answered.
    runtime.tick(0.0, ExecutionLimit::None);
    let first = runtime.host_mut().waits.remove(0);
    runtime
        .confirm(first, HostResponse::Value(Value::Int(4)))
        .unwrap();
    runtime.tick(0.0, ExecutionLimit::None);
    assert_eq!(runtime.host().host.numbers, [1, 2, 3]);
    assert_eq!(runtime.task_state(task), Some(TaskState::Completed));
}

/// A task that is cancelled while it returns does not return any more.
#[test]
fn a_cancelled_task_runs_the_rest_of_its_defers() {
    let (mut runtime, task) = slow(
        "fn work() -> int { defer { tell(1); } defer { let number = slow(); tell(0); } return 6; }
         pub fn main() { defer { tell(2); } tell(work()); }",
    );
    runtime.cancel_app_tasks(task);
    assert_eq!(runtime.host().host.numbers, [1, 2]);
    assert_eq!(runtime.task_state(task), Some(TaskState::Cancelled));

    // The handlers of a cancelled task can wait too.
    let (mut runtime, task) =
        slow("pub fn main() { defer { tell(slow()); } let number = slow(); tell(0); }");
    runtime.cancel_app_tasks(task);
    assert_eq!(runtime.task_state(task), Some(TaskState::Suspended));
    answer_all(&mut runtime);
    assert_eq!(runtime.host().host.numbers, [4]);
    assert_eq!(runtime.task_state(task), Some(TaskState::Cancelled));
}

#[test]
fn a_defer_can_cancel_and_join_tasks() {
    let (runtime, task) = slow(
        "fn child() { defer { tell(1); } let number = slow(); tell(0); }
         fn quick() -> int { return 5; }
         fn work() {
             let handle = spawn child();
             defer { tell(join spawn quick()); cancel handle; tell(2); }
             tell(3);
         }
         pub fn main() { work(); tell(4); }",
    );
    let mut runtime = runtime;
    for _ in 0..4 {
        runtime.tick(0.0, ExecutionLimit::None);
    }
    assert_eq!(runtime.host().host.numbers, [3, 5, 1, 2, 4]);
    assert_eq!(runtime.task_state(task), Some(TaskState::Completed));
}

/// The transition gives up the function, so its handlers run before the next dialogue.
#[test]
fn a_transition_runs_the_defers_first() {
    let source = "
        dlg next(number: int) { $ tell(number); }
        dlg first { $ let mut number = 3; $ defer { number = 9; tell(1); }; $ tell(2); -> next(number) }
        pub fn main() { first(); }
    ";
    assert_eq!(told(source).1, [2, 1, 3]);
}

/// An error is a crash, whether the host gives it at once or later.
#[test]
fn a_late_error_of_the_host_is_a_crash() {
    let refuse = |runtime: &mut Runtime<SlowHost>, id| {
        let error = HostError::Failed("no answer".into());
        runtime.confirm(id, HostResponse::Error(error)).unwrap();
        runtime.tick(0.0, ExecutionLimit::None);
    };
    let (mut runtime, task) = slow(
        "fn work() { defer { tell(1); } let number = slow(); tell(0); }
         pub fn main() {
             let handle = spawn work();
             defer { tell(2); }
             let number = join handle;
             tell(3);
         }",
    );
    runtime.tick(0.0, ExecutionLimit::None);
    let id = runtime.host_mut().waits.remove(0);
    refuse(&mut runtime, id);
    runtime.tick(0.0, ExecutionLimit::None);
    assert_eq!(runtime.host().host.numbers, [1, 2]);
    assert_eq!(runtime.task_state(task), Some(TaskState::Cancelled));
    let errors = &runtime.host().host.errors;
    assert!(
        errors.iter().any(|error| error.contains("no answer")),
        "{errors:?}"
    );

    // A handler that waits fails alone, the others still run.
    let (mut runtime, task) =
        slow("pub fn main() { defer { tell(1); } defer { let a = slow(); tell(0); } tell(2); }");
    let id = runtime.host_mut().waits.remove(0);
    refuse(&mut runtime, id);
    assert_eq!(runtime.host().host.numbers, [2, 1]);
    assert_eq!(runtime.task_state(task), Some(TaskState::Completed));

    // A task that is cancelled before it goes on does not crash any more.
    let (mut runtime, task) =
        slow("pub fn main() { defer { tell(1); } let number = slow(); tell(0); }");
    let id = runtime.host_mut().waits.remove(0);
    let error = HostError::Failed("no answer".into());
    runtime.confirm(id, HostResponse::Error(error)).unwrap();
    runtime.cancel_app_tasks(task);
    runtime.tick(0.0, ExecutionLimit::None);
    assert_eq!(runtime.host().host.numbers, [1]);
    assert!(runtime.host().host.errors.is_empty());
}
