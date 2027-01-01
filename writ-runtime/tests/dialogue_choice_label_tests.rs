use writ_runtime::{
    ExecutionLimit, HostRequest, HostResponse, LogLevel, RequestId, RuntimeBuilder, RuntimeHost,
    TaskState, Value,
};

#[derive(Default)]
struct RecordingHost {
    labels: Vec<(String, String)>,
}
impl RuntimeHost for RecordingHost {
    fn on_request(&mut self, _: RequestId, request: &HostRequest) -> HostResponse {
        let HostRequest::Choice { options, .. } = request else {
            panic!("unexpected request")
        };
        for option in options {
            let (key, text) = option.text("label").unwrap();
            self.labels.push((text.to_owned(), key.to_owned()));
        }
        HostResponse::Value(Value::Int(0))
    }
    fn on_log(&mut self, _: LogLevel, _: &str) {}
}

#[test]
fn compiled_choice_labels_are_decoded_and_existing_key_is_preserved() {
    let source = r#"
        dlg greet() {
            $ choice {
                "Accept" { }
                "Say \"yes\"" { }
                "First\nSecond" { }
            }
        }
    "#;
    let bytes = writ_compiler::compile_source(source).unwrap();
    let module = writ_module::Module::from_bytes(&bytes).unwrap();
    let mut runtime = RuntimeBuilder::new(module)
        .with_host(RecordingHost::default())
        .build()
        .unwrap();
    let entry = runtime.find_method("greet").unwrap();
    let task = runtime.spawn_task(entry, vec![]).unwrap();
    runtime.run_task(task, ExecutionLimit::Instructions(10_000));
    assert_eq!(runtime.task_state(task), Some(TaskState::Completed));
    let labels = &runtime.host().labels;
    assert_eq!(labels.len(), 3);
    assert_eq!(labels[0].0, "Accept");
    assert_eq!(labels[0].1, "747e2f04");
    assert_eq!(labels[1].0, "Say \"yes\"");
    assert_eq!(labels[2].0, "First\nSecond");
}
