use writ_runtime::{
    ExecutionLimit, HostRequest, HostResponse, LogLevel, RequestId, RuntimeBuilder, RuntimeHost,
    TaskState, Value,
};

#[derive(Default)]
struct Host {
    calls: usize,
}
impl RuntimeHost for Host {
    fn on_request(&mut self, _: RequestId, request: &HostRequest) -> HostResponse {
        match request {
            HostRequest::ExternCall { .. } => {
                self.calls += 1;
                HostResponse::Value(Value::Bool(true))
            }
            _ => panic!("unexpected request"),
        }
    }
    fn on_log(&mut self, _: LogLevel, _: &str) {}
}

#[test]
fn compiled_logical_operators_produce_bools_and_skip_rhs() {
    let source = r#"
        extern fn probe() -> bool;
        pub fn and_true(a: bool, b: bool) -> bool { return a && b; }
        pub fn or_true(a: bool, b: bool) -> bool { return a || b; }
        pub fn skip_and(a: bool) -> bool { return a && probe(); }
        pub fn skip_or(a: bool) -> bool { return a || probe(); }
        pub fn call_and(a: bool) -> bool { return a && probe(); }
    "#;
    let bytes = writ_compiler::compile_source(source).unwrap();
    let module = writ_module::Module::from_bytes(&bytes).unwrap();
    let mut runtime = RuntimeBuilder::new(module)
        .with_host(Host::default())
        .build()
        .unwrap();
    for (name, args, expected, calls) in [
        (
            "and_true",
            vec![Value::Bool(true), Value::Bool(true)],
            true,
            0,
        ),
        (
            "or_true",
            vec![Value::Bool(false), Value::Bool(true)],
            true,
            0,
        ),
        ("skip_and", vec![Value::Bool(false)], false, 0),
        ("skip_or", vec![Value::Bool(true)], true, 0),
        ("call_and", vec![Value::Bool(true)], true, 1),
    ] {
        let method = runtime.find_method(name).unwrap();
        let task = runtime.spawn_task(method, args).unwrap();
        runtime.run_task(task, ExecutionLimit::Instructions(10000));
        assert_eq!(runtime.task_state(task), Some(TaskState::Completed));
        assert!(
            matches!(runtime.return_value(task), Some(Value::Bool(value)) if value == expected)
        );
        assert_eq!(runtime.host().calls, calls);
    }
}
