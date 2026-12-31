//! Identity of references, and components that an entity may not have.

use writ_runtime::{
    GcStats, HostRequest, HostResponse, LogLevel, NullHost, RequestId, RuntimeBuilder, RuntimeHost,
    TickResult, Value,
};

fn module(body: &str) -> writ_module::Module {
    let source = format!(
        r#"
        .module "test" "1.0.0" {{
            .type "Thing" class {{ .field "n" int }}
            .type "Health" component {{ .field "n" int }}
            .method "main" (Entity) -> bool {{
                .reg r0 Entity
                .reg r1 int
                .reg r2 int
                .reg r3 int
                .reg r4 bool
                {body}
                RET r4
            }}
        }}"#
    );
    writ_assembler::assemble(&source).expect("the program assembles")
}

fn same(a: &str, b: &str) -> Value {
    let body = format!(
        "LOAD_INT r3, 1\n NEW r1, token(33554433), 1, r3\n NEW r2, token(33554433), 1, r3\n\
         CMP_EQ_R r4, {a}, {b}"
    );
    let runtime = RuntimeBuilder::new(module(&body)).with_host(NullHost::default());
    let mut runtime = runtime.build().unwrap();
    runtime.call_sync(0, vec![Value::Void]).unwrap()
}

#[test]
fn references_are_the_same_or_not() {
    assert_eq!(same("r1", "r1"), Value::Bool(true));
    assert_eq!(same("r1", "r2"), Value::Bool(false));
}

/// Answers for a component with a number or nothing, at once or later.
struct Host(HostResponse);

impl RuntimeHost for Host {
    fn on_request(&mut self, _: RequestId, request: &HostRequest) -> HostResponse {
        match request {
            HostRequest::GetComponent { optional, .. } => {
                assert!(optional);
                self.0.clone()
            }
            _ => HostResponse::Confirmed,
        }
    }
    fn on_log(&mut self, _: LogLevel, _: &str) {}
    fn on_gc_complete(&mut self, _: &GcStats) {}
}

const ASK: &str = "GET_COMPONENT_OPT r1, r0, token(33554434)\n IS_SOME r4, r1";

#[test]
fn a_component_can_be_missing() {
    for (answer, some) in [(Value::Int(3), true), (Value::Void, false)] {
        let runtime = RuntimeBuilder::new(module(ASK)).with_host(Host(HostResponse::Value(answer)));
        let mut runtime = runtime.build().unwrap();
        let entity = Value::Entity(writ_runtime::EntityId::new(0, 0));
        assert_eq!(
            runtime.call_sync(0, vec![entity]).unwrap(),
            Value::Bool(some)
        );

        let runtime = RuntimeBuilder::new(module(ASK)).with_host(Host(HostResponse::Suspend));
        let mut runtime = runtime.build().unwrap();
        let task = runtime.spawn_task(0, vec![entity]).unwrap();
        let TickResult::TasksSuspended(waiting) =
            runtime.tick(0.0, writ_runtime::ExecutionLimit::None)
        else {
            panic!("the task waits for the host");
        };
        let answer = HostResponse::Value(answer);
        runtime.confirm(waiting[0].request_id, answer).unwrap();
        runtime.tick(0.0, writ_runtime::ExecutionLimit::None);
        assert_eq!(runtime.return_value(task), Some(Value::Bool(some)));
    }
}
